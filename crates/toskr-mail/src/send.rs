//! Handing queued mail over, and writing down what happened.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use mail_send::SmtpClientBuilder;
use mail_send::smtp::message::Parameters;
use toskr_store::{QueuedMail, Store, StoreError};

/// The most times sending one message is tried before it is given up.
pub const MAX_ATTEMPTS: u32 = 10;

/// How long to wait for a relay to answer one step.
const TIMEOUT: Duration = Duration::from_secs(60);

/// How long handing one message over may take in all.
const TIME_LIMIT: Duration = Duration::from_secs(180);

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
    time_limit: Duration,
}

impl SmtpRelay {
    /// A relay to send through. `helo` is the name this server gives
    /// itself, usually its own host name.
    pub fn new(relay: Relay, helo: &str) -> Self {
        Self {
            relay,
            credentials: None,
            helo: helo.to_owned(),
            time_limit: TIME_LIMIT,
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

/// The steps of handing a message over, which decide what a refusal
/// means.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Connecting, greeting, TLS, signing in, and naming the sender: all
    /// about this server and how it is set up, not about the message.
    Session,
    /// Naming the recipient.
    Recipient,
    /// Handing over the message itself.
    Message,
}

fn classify(step: Step, err: &mail_send::Error) -> SendError {
    // A reply in the 500s to the recipient or to the message is the relay
    // refusing this mail: asking again gets the same answer. The same
    // reply earlier is about the server, such as a missing password or an
    // address the relay does not serve yet: the mail is kept and tried
    // again, so that a mistake in setting up does not throw the queue
    // away. Anything else, a busy relay, a dropped connection, a timeout,
    // may pass.
    let permanent = step != Step::Session
        && matches!(err, mail_send::Error::UnexpectedReply(reply) if (500..600).contains(&reply.code()));
    SendError {
        permanent,
        reason: err.to_string(),
    }
}

impl SmtpRelay {
    /// How long handing one message over may take in all before it is
    /// given up for now. A relay that accepts a connection and then says
    /// nothing must not hold up the mail behind it.
    pub fn with_time_limit(mut self, limit: Duration) -> Self {
        self.time_limit = limit;
        self
    }

    async fn hand_over<T>(
        client: &mut mail_send::SmtpClient<T>,
        mail: &QueuedMail,
    ) -> Result<(), SendError>
    where
        T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let plain = Parameters::default();
        client
            .mail_from(&mail.sender, &plain)
            .await
            .map_err(|err| classify(Step::Session, &err))?;
        client
            .rcpt_to(&mail.recipient, &plain)
            .await
            .map_err(|err| classify(Step::Recipient, &err))?;
        // The client ends the data with a line end of its own before the
        // closing dot, so the message's last one is left to it: what
        // arrives is then the message as queued, byte for byte.
        let body = mail.message.strip_suffix(b"\r\n").unwrap_or(&mail.message);
        client
            .data(body)
            .await
            .map_err(|err| classify(Step::Message, &err))?;
        Ok(())
    }

    /// Says goodbye to a relay that has taken the message. The message is
    /// the relay's from the moment it said so: how the goodbye goes, or
    /// whether it is answered at all, changes nothing, so it is neither
    /// waited for nor counted against the time limit.
    fn leave<T>(client: mail_send::SmtpClient<T>)
    where
        T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(10), client.quit()).await;
        });
    }

    async fn attempt(&self, mail: &QueuedMail) -> Result<(), SendError> {
        let session = |err: mail_send::Error| classify(Step::Session, &err);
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
                let mut client = builder.connect_plain().await.map_err(session)?;
                Self::hand_over(&mut client, mail).await?;
                Self::leave(client);
            }
            RelaySecurity::StartTls | RelaySecurity::Tls => {
                let mut client = builder.connect().await.map_err(session)?;
                Self::hand_over(&mut client, mail).await?;
                Self::leave(client);
            }
        }
        Ok(())
    }
}

impl Transport for SmtpRelay {
    async fn send(&self, mail: &QueuedMail) -> Result<(), SendError> {
        match tokio::time::timeout(self.time_limit, self.attempt(mail)).await {
            Ok(outcome) => outcome,
            Err(_) => Err(SendError {
                permanent: false,
                reason: format!(
                    "the relay did not finish within {} seconds",
                    self.time_limit.as_secs()
                ),
            }),
        }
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

/// The span a recipient's mail is counted over, in seconds.
const DAY: i64 = 86_400;

/// Up to `limit` queued messages to send at `now`, oldest first. A message
/// whose recipient has already been sent `per_day` in the last 24 hours is
/// not among them: it is given up there and then, and counted as withheld.
///
/// This is asked when mail is about to go out, not when it is made, so that
/// mail held up by a relay that was away does not all go out on top of the
/// day's own. The outcome of every message returned must be recorded before
/// asking again, or it is not counted.
pub fn mail_to_send(
    store: &Store,
    now: i64,
    limit: usize,
    per_day: u32,
) -> Result<Vec<QueuedMail>, StoreError> {
    loop {
        let mut sending: Vec<QueuedMail> = Vec::new();
        let mut withheld = false;
        for mail in store.due_mail(now, limit)? {
            let already = store.mail_sent_since(&mail.recipient, now - DAY)?
                + sending
                    .iter()
                    .filter(|other| other.recipient == mail.recipient)
                    .count() as u64;
            if already < u64::from(per_day) {
                sending.push(mail);
            } else {
                store.mail_withheld(mail.id, now)?;
                withheld = true;
            }
        }
        // What was withheld took up room that mail behind it can have.
        if !withheld {
            return Ok(sending);
        }
    }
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
