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
//! - for **immediately**: they have had no mail about the wave, or have
//!   been back to it since: they had it open, or have marked something in
//!   it read. One mail says the wave has news; there is no second until
//!   they have looked, however much more is written;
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

/// The delays the rules use, in seconds, and the most mail they allow.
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
    /// The most mails sent to one recipient in any 24 hours, whichever
    /// accounts they are for. See [`crate::mail_to_send`].
    pub per_day: u32,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            settle: 60,
            max_wait: 300,
            hourly: 3600,
            daily: 86_400,
            per_day: 100,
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

/// What is new for `address` in one wave.
struct News {
    notice: WaveNotice,
    /// Quiet for long enough, or waited long enough, to be told.
    ready: bool,
}

/// What is new for `address` in one wave, by every rule but the mode's.
fn wave_news(
    store: &Store,
    address: &str,
    meta: &toskr_store::WaveMeta,
    now: i64,
    timing: &Timing,
) -> Result<Option<News>> {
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
    // Where they have read to, if they have ever marked anything read.
    let own = format!("{USER_DATA_PREFIX}{address}");
    let reads = if store.wavelets(&meta.id)?.contains(&own) {
        Some(Wavelet::open(store, &meta.id, &own)?)
    } else {
        None
    };
    for (wavelet_id, unread_blips) in unread {
        if unread_blips.is_empty() {
            continue;
        }
        let wavelet = Wavelet::open(store, &meta.id, &wavelet_id)?;
        let already = told_at(&wavelet_id);
        let mut highest = already;
        // The position the news is counted from: where the conversation
        // had got to when they were last told of it, or last marked
        // anything in it read, whichever is later. What is unread from
        // before then was left unread by someone who was there, and what
        // has been begun since is new from its first word.
        let news_after = already.max(
            reads
                .as_ref()
                .map_or(0, |reads| reads.latest_read_position(&wavelet_id)),
        );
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
            if blips.len() < MAX_BLIPS_QUOTED {
                let text = wavelet
                    .blip(id)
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
            // The oldest news is the first change by anyone else since
            // then: a message still being written has been news since its
            // first word, not its latest, and what was there before it
            // was begun does not make it older.
            if let Some(at) =
                store.first_change_by_others_after(&meta.id, &wavelet_id, news_after, address)?
            {
                oldest = oldest.min(at);
            }
            positions.push((wavelet_id, highest));
        }
    }
    if changed == 0 {
        return Ok(None);
    }
    let ready = now.saturating_sub(newest) >= timing.settle
        || now.saturating_sub(oldest.min(newest)) >= timing.max_wait;
    Ok(Some(News {
        notice: WaveNotice {
            wave: meta.id.clone(),
            title: meta.title.clone(),
            blips,
            changed,
            told: Notified {
                waiting: false,
                read_seq: read_position(store, address, &meta.id)?,
                positions,
            },
        },
        ready,
    }))
}

/// How far the log of a participant's own wavelet in a wave has got, which
/// moves whenever they mark something there read. 0 before they ever
/// have.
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
///
/// A wave or an account that cannot be read does not stop the others being
/// looked at; the first such failure is returned in place of the list.
pub fn due_notices(
    store: &Store,
    now: i64,
    timing: &Timing,
    is_open: &dyn Fn(&str, &str) -> bool,
) -> Result<Vec<Notice>> {
    match collect(store, now, timing, is_open)? {
        (_, Some(err)) => Err(err),
        (due, None) => Ok(due),
    }
}

/// The mails that are due, and the first failure met while looking, if
/// any: what could be read is still returned.
fn collect(
    store: &Store,
    now: i64,
    timing: &Timing,
    is_open: &dyn Fn(&str, &str) -> bool,
) -> Result<(Vec<Notice>, Option<MailError>)> {
    let mut due = Vec::new();
    let mut failed = None;
    for setting in store.notification_settings()? {
        match due_for(store, &setting, now, timing, is_open, &mut failed) {
            Ok(Some(notice)) => due.push(notice),
            Ok(None) => {}
            Err(err) => failed = failed.or(Some(err)),
        }
    }
    Ok((due, failed))
}

fn due_for(
    store: &Store,
    setting: &NotificationSetting,
    now: i64,
    timing: &Timing,
    is_open: &dyn Fn(&str, &str) -> bool,
    failed: &mut Option<MailError>,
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
        if now.saturating_sub(since) < interval {
            return Ok(None);
        }
    }
    let address = &setting.address;
    let mut waves = Vec::new();
    for meta in store.waves_of(address)? {
        if is_open(address, &meta.id) {
            continue;
        }
        let news = match wave_news(store, address, &meta, now, timing) {
            Ok(Some(news)) => news,
            Ok(None) => continue,
            Err(err) => {
                // One wave that cannot be read is left out, and said.
                if failed.is_none() {
                    *failed = Some(err);
                }
                continue;
            }
        };
        if !news.ready {
            continue;
        }
        let mut notice = news.notice;
        if setting.mode == NotifyMode::Immediately {
            // One mail until they have been back: they have had one, and
            // since then have neither had the wave open, which clears the
            // mark, nor marked anything in it read, which moves their own
            // wavelet on.
            let waiting = store
                .notified(address, &meta.id)?
                .is_some_and(|told| told.waiting && told.read_seq == notice.told.read_seq);
            if waiting {
                continue;
            }
            notice.told.waiting = true;
        }
        waves.push(notice);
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

/// Makes every mail that is due at `now`: writes it, signs it, and puts it
/// in the store's queue together with the record of what its reader has
/// now been told, so that they are not told again. Returns how many were
/// queued.
///
/// A mail that cannot be written, signed or queued leaves nothing
/// recorded, so it is tried again the next time. The others are still
/// made, and then the first failure is returned.
pub fn notify(
    store: &Store,
    config: &MailConfig,
    now: i64,
    timing: &Timing,
    is_open: &dyn Fn(&str, &str) -> bool,
) -> Result<usize> {
    let (due, mut failed) = collect(store, now, timing, is_open)?;
    let mut queued = 0;
    for notice in due {
        let made = compose(config, &notice, now).and_then(|message| {
            let told: Vec<(String, Notified)> = notice
                .waves
                .iter()
                .map(|wave| (wave.wave.clone(), wave.told.clone()))
                .collect();
            Ok(store.enqueue_notification(
                &config.from,
                &notice.email,
                &message,
                now,
                &notice.address,
                &told,
                notice.mode != NotifyMode::Immediately,
            )?)
        });
        match made {
            Ok(_) => queued += 1,
            Err(err) => failed = failed.or(Some(err)),
        }
    }
    match failed {
        Some(err) => Err(err),
        None => Ok(queued),
    }
}
