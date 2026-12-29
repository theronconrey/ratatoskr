//! The notification message itself: headers, a plain-text body, and a
//! DKIM signature.

use mail_builder::MessageBuilder;
use mail_builder::headers::raw::Raw;
use ring::rand::{SecureRandom, SystemRandom};
use toskr_store::NotifyMode;

use crate::MailError;
use crate::dkim::DkimKey;
use crate::notices::{Notice, WaveNotice};

/// What the agent needs to know to write and sign mail.
#[derive(Debug)]
pub struct MailConfig {
    /// The address mail comes from, in the header and the envelope. Its
    /// domain should be the one the DKIM key signs for, or receivers will
    /// not count the signature as the sender's own.
    pub from: String,
    /// The name shown beside that address.
    pub from_name: String,
    /// The key that signs the mail.
    pub key: DkimKey,
    /// Where people reach this server in a browser, such as
    /// `https://waves.example.org`, for the links in the mail. Without it
    /// the mail has no links.
    pub public_url: Option<String>,
}

impl MailConfig {
    /// A link to a wave in the web client, if the server's address is
    /// known.
    fn link(&self, wave: &str) -> Option<String> {
        let base = self.public_url.as_deref()?.trim_end_matches('/');
        // The client's own form of a link to a wave. Wave ids are letters,
        // digits and a few marks, of which only `+` needs escaping.
        let escaped: String = wave
            .bytes()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    char::from(byte).to_string()
                }
                other => format!("%{other:02X}"),
            })
            .collect();
        Some(format!("{base}/#/w/{escaped}"))
    }
}

/// A writer's name as the mail shows it: on one line, like everything
/// that comes from an account or a wave, so that a name cannot add lines
/// of its own to the mail.
fn who(name: &str) -> String {
    let name = one_line(name);
    if name.is_empty() {
        "Someone".to_owned()
    } else {
        name
    }
}

/// The names of those who wrote, each once, in the order they appear.
fn writers(wave: &WaveNotice) -> String {
    let mut names: Vec<String> = Vec::new();
    for blip in &wave.blips {
        let name = who(&blip.author_name);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    match names.as_slice() {
        [] => "Someone".to_owned(),
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        [first, rest @ ..] => format!("{first} and {} others", rest.len()),
    }
}

/// A header value on one line, with nothing in it that could start
/// another header.
fn one_line(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

fn subject(notice: &Notice) -> String {
    match notice.waves.as_slice() {
        [wave] => {
            let title = one_line(&wave.title);
            let title = if title.is_empty() {
                "A wave".to_owned()
            } else {
                title
            };
            format!("{title}: {} wrote", writers(wave))
        }
        waves => format!("{} of your waves have news", waves.len()),
    }
}

fn body(config: &MailConfig, notice: &Notice) -> String {
    let mut text = String::new();
    for wave in &notice.waves {
        let title = one_line(&wave.title);
        text.push_str(if title.is_empty() { "A wave" } else { &title });
        text.push('\n');
        if let Some(link) = config.link(&wave.wave) {
            text.push_str(&link);
            text.push('\n');
        }
        text.push('\n');
        for blip in &wave.blips {
            let who = who(&blip.author_name);
            if blip.text.is_empty() {
                text.push_str(&format!("  {who} changed a message.\n"));
            } else {
                text.push_str(&format!("  {who}: {}\n", blip.text));
            }
        }
        if wave.changed > wave.blips.len() {
            text.push_str(&format!(
                "  and {} more.\n",
                wave.changed - wave.blips.len()
            ));
        }
        text.push('\n');
    }
    text.push_str("-- \n");
    text.push_str(match notice.mode {
        NotifyMode::Immediately => {
            "You are told about changes to your waves as they happen. There will be no\n\
             more mail about a wave until you have been back to it.\n"
        }
        NotifyMode::Hourly => "You are told about changes to your waves at most once an hour.\n",
        NotifyMode::Daily => "You are told about changes to your waves at most once a day.\n",
        NotifyMode::Never => "",
    });
    text.push_str(&format!(
        "It was sent to {} for {}.\n\
         To change how often, or to stop it, open Notifications in Ratatoskr.\n",
        notice.email, notice.address
    ));
    text
}

/// Writes the mail for a notice and signs it. `now` is its date and the
/// time of signing, in seconds since 1970. Returns the message as it goes
/// on the wire.
pub fn compose(config: &MailConfig, notice: &Notice, now: i64) -> Result<Vec<u8>, MailError> {
    let mut id = [0u8; 12];
    SystemRandom::new()
        .fill(&mut id)
        .map_err(|_| MailError::Compose("no random numbers for the message id".to_owned()))?;
    let id: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
    let domain = config
        .from
        .rsplit_once('@')
        .map_or(config.key.domain(), |(_, domain)| domain);
    let message = MessageBuilder::new()
        .from((one_line(&config.from_name), config.from.clone()))
        .to(notice.email.clone())
        .subject(subject(notice))
        .date(now)
        .message_id(format!("{id}@{domain}"))
        // Says to mail systems that nobody wrote this by hand, so that
        // out-of-office replies and the like are not sent back.
        .header("Auto-Submitted", Raw::new("auto-generated"))
        .text_body(body(config, notice))
        .write_to_vec()
        .map_err(|err| MailError::Compose(err.to_string()))?;
    Ok(config.key.sign(&message, now)?)
}
