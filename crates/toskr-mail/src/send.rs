//! Handing queued mail over, and writing down what happened.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use mail_send::SmtpClientBuilder;
use mail_send::smtp::message::{Address, Message};
use toskr_store::{QueuedMail, Store, StoreError};

/// The most times sending one message is tried before it is given up.
pub const MAX_ATTEMPTS: u32 = 10;

/// How long to wait for a relay to answer.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Why a message was not handed over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendError {
    /// Whether trying again could not help: the relay refused the message
    /// itself, as opposed to being busy or out of reach.
    pub permanent: bool,
    pub reason: String,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for SendError {}

/// Something that takes a message on its way.
pub trait Transport {
    /// Hands one queued message over. `Ok` means it has been accepted and
    /// is no longer this server's to deliver.
    fn send(&self, mail: &QueuedMail) -> impl Future<Output = Result<(), SendError>> + Send;
}

/// How the connection to a relay is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaySecurity {
    /// Not at all: for a relay on this machine or a trusted network.
    Plain,
    /// The connection starts plain and must switch to TLS before anything
    /// is said (STARTTLS), as on port 587.
    StartTls,
    /// TLS from the first byte, as on port 465.
    Tls,
}

/// A relay to hand mail to, as whoever runs the server names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relay {
    pub host: String,
    pub port: u16,
    pub security: RelaySecurity,
}

impl Relay {
    /// Reads a relay from `smtp://host:port` (plain), `smtp+starttls://
    /// host:port` or `smtps://host:port`. The port may be left out: 25,
    /// 587 and 465.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (scheme, rest) = text
            .split_once("://")
            .ok_or_else(|| format!("'{text}' is not a relay: write smtp://host:port, smtp+starttls://host:port or smtps://host:port"))?;
        let (security, default_port) = match scheme {
            "smtp" => (RelaySecurity::Plain, 25),
            "smtp+starttls" => (RelaySecurity::StartTls, 587),
            "smtps" => (RelaySecurity::Tls, 465),
            other => {
                return Err(format!(
                    "'{other}' is not a kind of relay: smtp, smtp+starttls or smtps"
                ));
            }
        };
        let rest = rest.trim_end_matches('/');
        // A port follows the last colon, unless that colon is inside the
        // brackets of an IPv6 address.
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) if !port.contains(']') => (
                host,
                port.parse::<u16>()
                    .map_err(|_| format!("'{port}' is not a port"))?,
            ),
            _ => (rest, default_port),
        };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.is_empty() || host.contains(['/', '@', ' ']) {
            return Err(format!("'{text}' names no host"));
        }
        Ok(Self {
            host: host.to_owned(),
            port,
            security,
        })
    }
}

/// Hands mail to a relay over SMTP.
#[derive(Debug, Clone)]
pub struct SmtpRelay {
    relay: Relay,
    credentials: Option<(String, String)>,
    /// The name this server gives itself to the relay.
    helo: String,
}

impl SmtpRelay {
    /// A relay to send through. `helo` is the name this server gives
    /// itself, usually its own host name.
    pub fn new(relay: Relay, helo: &str) -> Self {
        Self {
            relay,
            credentials: None,
            helo: helo.to_owned(),
        }
    }

    /// Signs in to the relay with a user name and password before
    /// sending. Refused over a connection that is not protected, where the
    /// password would cross the network in the clear.
    pub fn with_credentials(mut self, user: &str, password: &str) -> Result<Self, String> {
        if self.relay.security == RelaySecurity::Plain {
            return Err(
                "a relay password is only sent over TLS: use smtp+starttls:// or smtps://"
                    .to_owned(),
            );
        }
        self.credentials = Some((user.to_owned(), password.to_owned()));
        Ok(self)
    }

    /// The relay this sends through.
    pub fn relay(&self) -> &Relay {
        &self.relay
    }
}

fn classify(err: &mail_send::Error) -> SendError {
    // A reply in the 500s is the relay refusing this message or this
    // sender: asking again gets the same answer. Anything else, a busy
    // relay, a dropped connection, a timeout, may pass.
    let permanent = match err {
        mail_send::Error::UnexpectedReply(reply) => (500..600).contains(&reply.code()),
        mail_send::Error::Auth(_) | mail_send::Error::AuthenticationFailed(_) => false,
        _ => false,
    };
    SendError {
        permanent,
        reason: err.to_string(),
    }
}

impl Transport for SmtpRelay {
    async fn send(&self, mail: &QueuedMail) -> Result<(), SendError> {
        let message = Message {
            mail_from: Address::from(mail.sender.as_str()),
            rcpt_to: vec![Address::from(mail.recipient.as_str())],
            // The client ends the data with a line end of its own before
            // the closing dot, so the message's last one is left to it:
            // what arrives is then the message as queued, byte for byte.
            body: mail
                .message
                .strip_suffix(b"\r\n")
                .unwrap_or(&mail.message)
                .into(),
        };
        let mut builder = SmtpClientBuilder::new(self.relay.host.as_str(), self.relay.port)
            .map_err(|reason| SendError {
                permanent: false,
                reason,
            })?
            .helo_host(self.helo.clone())
            .timeout(TIMEOUT)
            .implicit_tls(self.relay.security == RelaySecurity::Tls);
        if let Some((user, password)) = &self.credentials {
            builder = builder.credentials((user.as_str(), password.as_str()));
        }
        match self.relay.security {
            RelaySecurity::Plain => {
                let mut client = builder
                    .connect_plain()
                    .await
                    .map_err(|err| classify(&err))?;
                client.send(message).await.map_err(|err| classify(&err))?;
                let _ = client.quit().await;
            }
            RelaySecurity::StartTls | RelaySecurity::Tls => {
                let mut client = builder.connect().await.map_err(|err| classify(&err))?;
                client.send(message).await.map_err(|err| classify(&err))?;
                let _ = client.quit().await;
            }
        }
        Ok(())
    }
}

/// How long to wait before trying a message again after `attempts` tries
/// have failed, or `None` when it has been tried enough. The waits grow:
/// a minute, five, a quarter of an hour, then hours, to about two days in
/// all.
pub fn retry_delay(attempts: u32) -> Option<i64> {
    const WAITS: [i64; 9] = [
        60,
        5 * 60,
        15 * 60,
        3600,
        2 * 3600,
        4 * 3600,
        8 * 3600,
        12 * 3600,
        24 * 3600,
    ];
    if attempts >= MAX_ATTEMPTS {
        return None;
    }
    WAITS.get(attempts.saturating_sub(1) as usize).copied()
}

/// What became of one attempt to send a queued message.
pub type Outcome = Result<(), SendError>;

/// Writes down what became of an attempt to send a queued message: sent;
/// failed and to be tried again after a wait that grows with each failure;
/// or, refused for good or tried enough, given up.
pub fn record_outcome(
    store: &Store,
    mail: &QueuedMail,
    outcome: &Outcome,
    now: i64,
) -> Result<(), StoreError> {
    match outcome {
        Ok(()) => store.mail_sent(mail.id, now),
        Err(err) => {
            let retry_at = if err.permanent {
                None
            } else {
                retry_delay(mail.attempts + 1).map(|wait| now + wait)
            };
            store.mail_failed(mail.id, &err.reason, now, retry_at)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relays_are_read_from_their_urls() {
        let relay = |host: &str, port, security| Relay {
            host: host.to_owned(),
            port,
            security,
        };
        assert_eq!(
            Relay::parse("smtp://localhost"),
            Ok(relay("localhost", 25, RelaySecurity::Plain))
        );
        assert_eq!(
            Relay::parse("smtp://127.0.0.1:2525/"),
            Ok(relay("127.0.0.1", 2525, RelaySecurity::Plain))
        );
        assert_eq!(
            Relay::parse("smtp+starttls://mail.example.org"),
            Ok(relay("mail.example.org", 587, RelaySecurity::StartTls))
        );
        assert_eq!(
            Relay::parse("smtps://mail.example.org:465"),
            Ok(relay("mail.example.org", 465, RelaySecurity::Tls))
        );
        assert_eq!(
            Relay::parse("smtp://[::1]:25"),
            Ok(relay("::1", 25, RelaySecurity::Plain))
        );
        assert_eq!(
            Relay::parse("smtp://[::1]"),
            Ok(relay("::1", 25, RelaySecurity::Plain))
        );
        for bad in [
            "localhost",
            "http://localhost",
            "smtp://",
            "smtp://host:port",
            "smtp://user@host",
            "smtp://host:99999",
        ] {
            assert!(Relay::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_password_is_not_sent_in_the_clear() {
        let plain = SmtpRelay::new(Relay::parse("smtp://localhost").unwrap(), "toskr");
        assert!(plain.with_credentials("user", "secret").is_err());
        let protected = SmtpRelay::new(Relay::parse("smtp+starttls://relay").unwrap(), "toskr");
        assert!(protected.with_credentials("user", "secret").is_ok());
    }

    #[test]
    fn waits_between_tries_grow_and_end() {
        let waits: Vec<i64> = (1..MAX_ATTEMPTS).map(|n| retry_delay(n).unwrap()).collect();
        assert!(waits.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(waits[0], 60);
        assert_eq!(retry_delay(MAX_ATTEMPTS), None);
        assert_eq!(retry_delay(MAX_ATTEMPTS + 5), None);
        // About two days in all.
        let total: i64 = waits.iter().sum();
        assert!((40 * 3600..60 * 3600).contains(&total));
    }
}
