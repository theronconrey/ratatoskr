//! What the store keeps for email notifications: each account's choice of
//! when to be told and where, what each participant was last told about
//! each wave, and the queue of mail waiting to be sent.
//!
//! The rules for when to notify, and the mail itself, are the `toskr-mail`
//! crate's. This module only remembers.

use rusqlite::{OptionalExtension, params};

use crate::{KIND_UPDATE, Result, Store, StoreError, normalize_address, seq_from_sql, seq_to_sql};

/// The longest address notifications can be sent to, in bytes: the longest
/// an email address can be.
pub const MAX_NOTIFICATION_EMAIL_BYTES: usize = 254;

/// When an account wants to be told by email about changes to its waves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyMode {
    /// Not at all. Every account starts here.
    Never,
    /// Soon after each change, once the wave has gone quiet.
    Immediately,
    /// At most once an hour, everything together.
    Hourly,
    /// At most once a day, everything together.
    Daily,
}

impl NotifyMode {
    /// The mode's name as the store and the protocol write it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Immediately => "immediately",
            Self::Hourly => "hourly",
            Self::Daily => "daily",
        }
    }

    /// The mode with this name, if there is one.
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Never, Self::Immediately, Self::Hourly, Self::Daily]
            .into_iter()
            .find(|mode| mode.name() == name)
    }
}

/// One account's choices about notification mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationSetting {
    pub address: String,
    pub mode: NotifyMode,
    /// Where the mail goes. It is not the account's address, which is a
    /// name on this server and not a mailbox. Until one is set nothing is
    /// sent, whatever the mode.
    pub email: Option<String>,
    /// When the mode was last chosen, in seconds since 1970: the hourly
    /// and daily modes count from here until their first mail.
    pub mode_set_at: i64,
    /// When the last hourly or daily mail was made.
    pub last_digest_at: Option<i64>,
}

/// What a participant was last told about a wave.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Notified {
    /// Whether they have had a mail about the wave and are not to have
    /// another until they have been back to it: set when a mail is made
    /// for someone told immediately, cleared by [`Store::visited`].
    pub waiting: bool,
    /// The log position of the participant's own wavelet in the wave, which
    /// holds what they have read, when they were told. If it has moved on
    /// since, they have read something there, which is also having been
    /// back.
    pub read_seq: u64,
    /// For each conversation, the log position of the newest change they
    /// were told about.
    pub positions: Vec<(String, u64)>,
}

/// A message waiting in the queue to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedMail {
    pub id: i64,
    /// The envelope sender.
    pub sender: String,
    /// The envelope recipient.
    pub recipient: String,
    /// The whole message as it goes on the wire, signature included.
    pub message: Vec<u8>,
    /// How many times sending it has been tried.
    pub attempts: u32,
    pub created_at: i64,
}

/// How many messages the queue holds in each state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MailCounts {
    pub waiting: u64,
    pub sent: u64,
    pub failed: u64,
    /// Not sent, because the recipient had been sent as many as they may
    /// be in a day.
    pub withheld: u64,
}

impl Store {
    fn local_account(&self, address: &str) -> Result<String> {
        let address = normalize_address(address)?;
        match self.account(&address)? {
            Some(account) => Ok(account.address),
            None => Err(StoreError::UnknownAccount(address)),
        }
    }

    /// An account's choices about notification mail. An account that has
    /// made none is never notified.
    pub fn notification_setting(&self, address: &str) -> Result<NotificationSetting> {
        let address = self.local_account(address)?;
        let found = self
            .conn
            .query_row(
                "SELECT mode, email, mode_set_at, last_digest_at FROM notification_setting
                 WHERE address = ?1",
                params![address],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .optional()?;
        Ok(match found {
            None => NotificationSetting {
                address,
                mode: NotifyMode::Never,
                email: None,
                mode_set_at: 0,
                last_digest_at: None,
            },
            Some((mode, email, mode_set_at, last_digest_at)) => NotificationSetting {
                mode: NotifyMode::from_name(&mode).ok_or_else(|| {
                    StoreError::Inconsistent(format!("{address} has notification mode '{mode}'"))
                })?,
                address,
                email,
                mode_set_at,
                last_digest_at,
            },
        })
    }

    /// Sets when an account is notified. `now` is recorded as the moment of
    /// choosing if the mode changes; choosing the mode already in force
    /// changes nothing, so it cannot be used to put off a mail that is due.
    pub fn set_notification_mode(&self, address: &str, mode: NotifyMode, now: i64) -> Result<()> {
        let address = self.local_account(address)?;
        self.conn.execute(
            "INSERT INTO notification_setting (address, mode, mode_set_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (address) DO UPDATE
             SET mode = excluded.mode, mode_set_at = excluded.mode_set_at, last_digest_at = NULL
             WHERE mode <> excluded.mode",
            params![address, mode.name(), now],
        )?;
        Ok(())
    }

    /// Sets, or with `None` clears, where an account's notification mail
    /// goes. This is for whoever runs the server: an account cannot choose
    /// an address for itself, since it could then have mail sent to anyone.
    pub fn set_notification_email(&self, address: &str, email: Option<&str>) -> Result<()> {
        let address = self.local_account(address)?;
        let email = match email {
            None => None,
            Some(email) => {
                let email = normalize_address(email)?;
                if email.len() > MAX_NOTIFICATION_EMAIL_BYTES
                    || email
                        .chars()
                        .any(|c| c.is_control() || "<>,;:\"()[]\\".contains(c))
                {
                    return Err(StoreError::InvalidAddress(email));
                }
                Some(email)
            }
        };
        self.conn.execute(
            "INSERT INTO notification_setting (address, mode, email, mode_set_at)
             VALUES (?1, 'never', ?2, 0)
             ON CONFLICT (address) DO UPDATE SET email = excluded.email",
            params![address, email],
        )?;
        Ok(())
    }

    /// The choices of every account that could be sent mail: a mode other
    /// than never, and somewhere to send it.
    pub fn notification_settings(&self) -> Result<Vec<NotificationSetting>> {
        let addresses: Vec<String> = {
            let mut query = self.conn.prepare(
                "SELECT address FROM notification_setting
                 WHERE mode <> 'never' AND email IS NOT NULL ORDER BY address",
            )?;
            let rows = query.query_map([], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        addresses
            .iter()
            .map(|address| self.notification_setting(address))
            .collect()
    }

    /// Records when an account's hourly or daily mail was last made.
    pub fn set_last_digest(&self, address: &str, at: i64) -> Result<()> {
        let address = self.local_account(address)?;
        self.conn.execute(
            "UPDATE notification_setting SET last_digest_at = ?2 WHERE address = ?1",
            params![address, at],
        )?;
        Ok(())
    }

    /// What `address` was last told about a wave, if anything.
    pub fn notified(&self, address: &str, wave_id: &str) -> Result<Option<Notified>> {
        let address = normalize_address(address)?;
        let found: Option<(bool, i64)> = self
            .conn
            .query_row(
                "SELECT waiting, read_seq FROM notified_wave WHERE address = ?1 AND wave_id = ?2",
                params![address, wave_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((waiting, read_seq)) = found else {
            return Ok(None);
        };
        let mut query = self.conn.prepare(
            "SELECT wavelet_id, seq FROM notified_wavelet
             WHERE address = ?1 AND wave_id = ?2 ORDER BY wavelet_id",
        )?;
        let rows = query.query_map(params![address, wave_id], |row| {
            Ok((row.get::<_, String>(0)?, seq_from_sql(row.get(1)?)))
        })?;
        Ok(Some(Notified {
            waiting,
            read_seq: seq_from_sql(read_seq),
            positions: rows.collect::<rusqlite::Result<_>>()?,
        }))
    }

    /// Records what `address` has now been told about a wave. A position
    /// is only ever raised.
    pub fn set_notified(&self, address: &str, wave_id: &str, told: &Notified) -> Result<()> {
        let address = normalize_address(address)?;
        self.require_wave(wave_id)?;
        let tx = self.conn.unchecked_transaction()?;
        record_told(&tx, &address, wave_id, told)?;
        tx.commit()?;
        Ok(())
    }

    /// Records that `address` has been back to a wave: they had it open.
    /// Whatever mail they had about it, the next news is theirs to hear.
    pub fn visited(&self, address: &str, wave_id: &str) -> Result<()> {
        let address = normalize_address(address)?;
        self.conn.execute(
            "UPDATE notified_wave SET waiting = 0 WHERE address = ?1 AND wave_id = ?2",
            params![address, wave_id],
        )?;
        Ok(())
    }

    /// When the first change to a wavelet's document after log position
    /// `after` by someone other than `address` was logged, in seconds
    /// since 1970, if there is one.
    pub fn first_change_by_others_after(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        after: u64,
        address: &str,
    ) -> Result<Option<i64>> {
        let address = normalize_address(address)?;
        Ok(self
            .conn
            .query_row(
                "SELECT recorded_at FROM wavelet_change
                 WHERE wave_id = ?1 AND wavelet_id = ?2 AND seq > ?3 AND kind = ?4
                   AND (author IS NULL OR author <> ?5)
                 ORDER BY seq LIMIT 1",
                params![wave_id, wavelet_id, seq_to_sql(after), KIND_UPDATE, address],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Puts a notification in the queue and records, with it or not at
    /// all, what its reader has thereby been told: for each wave in
    /// `told`, and with `digest` that their hourly or daily mail was made
    /// at `now`. A mail is therefore never queued without the record that
    /// stops it being made again, nor the record made without the mail.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_notification(
        &self,
        sender: &str,
        recipient: &str,
        message: &[u8],
        now: i64,
        address: &str,
        told: &[(String, Notified)],
        digest: bool,
    ) -> Result<i64> {
        let address = self.local_account(address)?;
        for (wave, _) in told {
            self.require_wave(wave)?;
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO outbound_mail (sender, recipient, message, created_at, next_attempt_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![sender, recipient, message, now],
        )?;
        let id = tx.last_insert_rowid();
        for (wave, told) in told {
            record_told(&tx, &address, wave, told)?;
        }
        if digest {
            tx.execute(
                "UPDATE notification_setting SET last_digest_at = ?2 WHERE address = ?1",
                params![address, now],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Puts a message in the queue to be sent. Returns its id.
    pub fn enqueue_mail(
        &self,
        sender: &str,
        recipient: &str,
        message: &[u8],
        now: i64,
    ) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO outbound_mail (sender, recipient, message, created_at, next_attempt_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![sender, recipient, message, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Up to `limit` messages that are due to be tried at `now`, oldest
    /// first.
    pub fn due_mail(&self, now: i64, limit: usize) -> Result<Vec<QueuedMail>> {
        let mut query = self.conn.prepare(
            "SELECT id, sender, recipient, message, attempts, created_at FROM outbound_mail
             WHERE sent_at IS NULL AND failed_at IS NULL AND next_attempt_at <= ?1
             ORDER BY next_attempt_at, id LIMIT ?2",
        )?;
        let rows = query.query_map(
            params![now, i64::try_from(limit).unwrap_or(i64::MAX)],
            |row| {
                Ok(QueuedMail {
                    id: row.get(0)?,
                    sender: row.get(1)?,
                    recipient: row.get(2)?,
                    message: row.get(3)?,
                    attempts: row.get(4)?,
                    created_at: row.get(5)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Records that a queued message was handed over. Its content is not
    /// kept: only that it was sent, to whom and when.
    pub fn mail_sent(&self, id: i64, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE outbound_mail
             SET sent_at = ?2, attempts = attempts + 1, message = x'', last_error = NULL
             WHERE id = ?1 AND sent_at IS NULL AND failed_at IS NULL",
            params![id, now],
        )?;
        Ok(())
    }

    /// Records that an attempt to send a queued message failed, and why.
    /// With `retry_at` it is tried again then; without, it is given up and
    /// its content is not kept.
    pub fn mail_failed(&self, id: i64, error: &str, now: i64, retry_at: Option<i64>) -> Result<()> {
        let error: String = error.chars().take(500).collect();
        match retry_at {
            Some(at) => self.conn.execute(
                "UPDATE outbound_mail
                 SET attempts = attempts + 1, last_error = ?2, next_attempt_at = ?3
                 WHERE id = ?1 AND sent_at IS NULL AND failed_at IS NULL",
                params![id, error, at],
            )?,
            None => self.conn.execute(
                "UPDATE outbound_mail
                 SET attempts = attempts + 1, last_error = ?2, failed_at = ?3, message = x''
                 WHERE id = ?1 AND sent_at IS NULL AND failed_at IS NULL",
                params![id, error, now],
            )?,
        };
        Ok(())
    }

    /// How many messages were handed over for `recipient` after `since`.
    pub fn mail_sent_since(&self, recipient: &str, since: i64) -> Result<u64> {
        let sent: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM outbound_mail WHERE recipient = ?1 AND sent_at > ?2",
            params![recipient, since],
            |row| row.get(0),
        )?;
        Ok(u64::try_from(sent).unwrap_or(0))
    }

    /// Records that a queued message is not to be sent, because its
    /// recipient has been sent as many as they may be. Its content is not
    /// kept.
    pub fn mail_withheld(&self, id: i64, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE outbound_mail SET failed_at = ?2, withheld = 1, message = x''
             WHERE id = ?1 AND sent_at IS NULL AND failed_at IS NULL",
            params![id, now],
        )?;
        Ok(())
    }

    /// How many messages the queue holds waiting, sent, given up and
    /// withheld.
    pub fn mail_counts(&self) -> Result<MailCounts> {
        let (waiting, sent, failed, withheld): (i64, i64, i64, i64) = self.conn.query_row(
            "SELECT COALESCE(SUM(sent_at IS NULL AND failed_at IS NULL), 0),
                    COALESCE(SUM(sent_at IS NOT NULL), 0),
                    COALESCE(SUM(failed_at IS NOT NULL AND withheld = 0), 0),
                    COALESCE(SUM(withheld), 0)
             FROM outbound_mail",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let count = |n: i64| u64::try_from(n).unwrap_or(0);
        Ok(MailCounts {
            waiting: count(waiting),
            sent: count(sent),
            failed: count(failed),
            withheld: count(withheld),
        })
    }

    /// The last error recorded for a queued message, if any.
    pub fn mail_error(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT last_error FROM outbound_mail WHERE id = ?1",
                params![id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }
}

fn record_told(
    tx: &rusqlite::Transaction<'_>,
    address: &str,
    wave_id: &str,
    told: &Notified,
) -> Result<()> {
    tx.execute(
        "INSERT INTO notified_wave (address, wave_id, waiting, read_seq) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (address, wave_id)
         DO UPDATE SET waiting = excluded.waiting, read_seq = excluded.read_seq",
        params![address, wave_id, told.waiting, seq_to_sql(told.read_seq)],
    )?;
    for (wavelet, seq) in &told.positions {
        tx.execute(
            "INSERT INTO notified_wavelet (address, wave_id, wavelet_id, seq)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (address, wave_id, wavelet_id)
             DO UPDATE SET seq = max(seq, excluded.seq)",
            params![address, wave_id, wavelet, seq_to_sql(*seq)],
        )?;
    }
    Ok(())
}
