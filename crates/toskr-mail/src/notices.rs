//! Who is due a notification, and what it says.
//!
//! A participant is told about a wave when someone else has changed a
//! message in it that they have not read and have not already been told
//! about, and:
//!
//! - they have chosen a mode other than never, and whoever runs the server
//!   has given an address for their mail;
//! - they do not have the wave open;
//! - the wave has been quiet for [`Timing::settle`], so that a mail does not
//!   carry half a sentence, or its oldest news is [`Timing::max_wait`] old;
//! - for **immediately**: they have been back to the wave since they were
//!   last told about it. One mail says the wave has news; there is no
//!   second until they have looked, however much more is written;
//! - for **hourly** and **daily**: an hour or a day has passed since their
//!   last such mail, or since they chose the mode. Everything due goes in
//!   one mail.
//!
//! A change a participant made themselves is never news to them: the
//! store's unread state already leaves it out, and so does this.

use toskr_store::{NotificationSetting, Notified, NotifyMode, Store, USER_DATA_PREFIX};
use toskr_wave::{Wave, Wavelet};

use crate::MailError;

type Result<T> = std::result::Result<T, MailError>;

use crate::message::{MailConfig, compose};

/// The most messages of one wave that a mail quotes. The rest are counted.
pub const MAX_BLIPS_QUOTED: usize = 8;

/// The most characters of a message that a mail quotes.
pub const MAX_QUOTE_CHARS: usize = 240;

/// The delays the rules use, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How long a wave must have been quiet before a mail about it is
    /// made.
    pub settle: i64,
    /// How old the oldest untold change may get before a mail is made
    /// anyway, for a wave that never goes quiet.
    pub max_wait: i64,
    /// The least time between two hourly mails.
    pub hourly: i64,
    /// The least time between two daily mails.
    pub daily: i64,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            settle: 60,
            max_wait: 300,
            hourly: 3600,
            daily: 86_400,
        }
    }
}

/// One changed message, as a mail quotes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlipNotice {
    /// The address of whoever last changed it.
    pub author: String,
    /// The name to show for them.
    pub author_name: String,
    /// The start of its text, or empty if it was deleted or is empty.
    pub text: String,
}

/// What is new in one wave for one participant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveNotice {
    pub wave: String,
    pub title: String,
    /// The changed messages, in reading order, at most
    /// [`MAX_BLIPS_QUOTED`].
    pub blips: Vec<BlipNotice>,
    /// How many messages changed, quoted or not.
    pub changed: usize,
    /// What the participant will have been told once this is sent.
    pub(crate) told: Notified,
}

/// A mail that is due: to whom, and about which waves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The participant.
    pub address: String,
    /// Where their mail goes.
    pub email: String,
    pub mode: NotifyMode,
    pub waves: Vec<WaveNotice>,
}

/// What is new for `address` in one wave and whether it is ready to be
/// told, by every rule but the mode's.
fn wave_news(
    store: &Store,
    address: &str,
    meta: &toskr_store::WaveMeta,
    now: i64,
    timing: &Timing,
) -> Result<Option<(WaveNotice, bool)>> {
    let wave = Wave::open(store, &meta.id)?;
    let unread = wave.unread(address)?;
    if unread.iter().all(|(_, blips)| blips.is_empty()) {
        return Ok(None);
    }
    let told_before = store.notified(address, &meta.id)?;
    let told_at = |wavelet: &str| {
        told_before
            .as_ref()
            .and_then(|told| {
                told.positions
                    .iter()
                    .find(|(id, _)| id == wavelet)
                    .map(|(_, seq)| *seq)
            })
            .unwrap_or(0)
    };
    let mut blips = Vec::new();
    let mut changed = 0;
    let mut positions = Vec::new();
    let mut newest = i64::MIN;
    let mut oldest = i64::MAX;
    for (wavelet_id, unread_blips) in unread {
        if unread_blips.is_empty() {
            continue;
        }
        let wavelet = Wavelet::open(store, &meta.id, &wavelet_id)?;
        let already = told_at(&wavelet_id);
        let mut highest = already;
        for id in unread_blips {
            // The position of the last change by someone else, and who
            // made it.
            let Some(seq) = wavelet.last_modified_by_others(id, address)? else {
                continue;
            };
            if seq <= already {
                // They have been told about this one.
                continue;
            }
            highest = highest.max(seq);
            changed += 1;
            let entry = store
                .log_entries(&meta.id, &wavelet_id, seq - 1, 1)?
                .into_iter()
                .next();
            let (author, at) = entry.map_or((String::new(), now), |entry| {
                (entry.author.unwrap_or_default(), entry.recorded_at)
            });
            newest = newest.max(at);
            oldest = oldest.min(at);
            if blips.len() < MAX_BLIPS_QUOTED {
                let text = wavelet
                    .blip(id)
                    .ok()
                    .filter(|blip| !blip.deleted)
                    .map(|blip| excerpt(&blip.text))
                    .unwrap_or_default();
                let author_name = store
                    .account(&author)
                    .ok()
                    .flatten()
                    .map(|account| account.display_name)
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| author.clone());
                blips.push(BlipNotice {
                    author,
                    author_name,
                    text,
                });
            }
        }
        if highest > already {
            positions.push((wavelet_id, highest));
        }
    }
    if changed == 0 {
        return Ok(None);
    }
    // Quiet for long enough, or waited long enough.
    let ready = now - newest >= timing.settle || now - oldest >= timing.max_wait;
    Ok(Some((
        WaveNotice {
            wave: meta.id.clone(),
            title: meta.title.clone(),
            blips,
            changed,
            told: Notified {
                read_seq: read_position(store, address, &meta.id)?,
                positions,
            },
        },
        ready,
    )))
}

/// How far the log of a participant's own wavelet in a wave has got, which
/// moves whenever they read something there. 0 before they ever have.
fn read_position(store: &Store, address: &str, wave: &str) -> Result<u64> {
    let own = format!("{USER_DATA_PREFIX}{address}");
    if !store.wavelets(wave)?.contains(&own) {
        return Ok(0);
    }
    Ok(store.head(wave, &own)?.seq)
}

/// The start of a message's text, on one line.
fn excerpt(text: &str) -> String {
    let flat: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    if flat.chars().count() <= MAX_QUOTE_CHARS {
        return flat;
    }
    let mut cut: String = flat.chars().take(MAX_QUOTE_CHARS).collect();
    cut.push('…');
    cut
}

/// The mails that are due at `now`, one for each participant who is owed
/// one. `is_open(address, wave)` says whether that participant has that
/// wave open at this moment. Nothing is changed by asking.
pub fn due_notices(
    store: &Store,
    now: i64,
    timing: &Timing,
    is_open: &dyn Fn(&str, &str) -> bool,
) -> Result<Vec<Notice>> {
    let mut due = Vec::new();
    for setting in store.notification_settings()? {
        if let Some(notice) = due_for(store, &setting, now, timing, is_open)? {
            due.push(notice);
        }
    }
    Ok(due)
}

fn due_for(
    store: &Store,
    setting: &NotificationSetting,
    now: i64,
    timing: &Timing,
    is_open: &dyn Fn(&str, &str) -> bool,
) -> Result<Option<Notice>> {
    let Some(email) = setting.email.clone() else {
        return Ok(None);
    };
    let interval = match setting.mode {
        NotifyMode::Never => return Ok(None),
        NotifyMode::Immediately => None,
        NotifyMode::Hourly => Some(timing.hourly),
        NotifyMode::Daily => Some(timing.daily),
    };
    if let Some(interval) = interval {
        let since = setting.last_digest_at.unwrap_or(setting.mode_set_at);
        if now - since < interval {
            return Ok(None);
        }
    }
    let address = &setting.address;
    let mut waves = Vec::new();
    for meta in store.waves_of(address)? {
        if is_open(address, &meta.id) {
            continue;
        }
        let Some((news, ready)) = wave_news(store, address, &meta, now, timing)? else {
            continue;
        };
        if !ready {
            continue;
        }
        if setting.mode == NotifyMode::Immediately {
            // One mail until they have been back: told before, and their
            // own wavelet has not moved since, means they have not looked.
            let waiting = store
                .notified(address, &meta.id)?
                .is_some_and(|told| told.read_seq == news.told.read_seq);
            if waiting {
                continue;
            }
        }
        waves.push(news);
    }
    if waves.is_empty() {
        return Ok(None);
    }
    Ok(Some(Notice {
        address: address.clone(),
        email,
        mode: setting.mode,
        waves,
    }))
}

/// Makes every mail that is due at `now`: writes it, signs it, puts it in
/// the store's queue, and records what each participant has now been told
/// so that they are not told again. Returns how many were queued.
///
/// A mail that cannot be written or signed is not queued and nothing is
/// recorded for it, so it is tried again the next time; the first such
/// failure is returned after the others have been done.
pub fn notify(
    store: &Store,
    config: &MailConfig,
    now: i64,
    timing: &Timing,
    is_open: &dyn Fn(&str, &str) -> bool,
) -> Result<usize> {
    let mut queued = 0;
    let mut failed = None;
    for notice in due_notices(store, now, timing, is_open)? {
        let message = match compose(config, &notice, now) {
            Ok(message) => message,
            Err(err) => {
                failed = failed.or(Some(err));
                continue;
            }
        };
        store.enqueue_mail(&config.from, &notice.email, &message, now)?;
        for wave in &notice.waves {
            store.set_notified(&notice.address, &wave.wave, &wave.told)?;
        }
        if notice.mode != NotifyMode::Immediately {
            store.set_last_digest(&notice.address, now)?;
        }
        queued += 1;
    }
    match failed {
        Some(err) => Err(err),
        None => Ok(queued),
    }
}
