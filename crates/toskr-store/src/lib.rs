//! Ratatoskr's store: accounts, waves and their wavelets, in one SQLite file.
//!
//! As in Wave, a wave is a container of wavelets, and it is the wavelet that
//! has participants, a change log and snapshots. A wave's main conversation
//! is its `conv+root` wavelet; a further conversation, such as a private
//! reply, is a `conv+<random>` wavelet; and each participant's own data for
//! the wave lives in a `user+<address>` wavelet.
//!
//! The store is the hub the rest of the server is built around, in the way
//! Hula's store agent was. There is no external database to install: SQLite
//! is compiled into the binary and everything lives in a single file.
//!
//! The file carries a schema version from its first release. A store written
//! by a newer version of the server is refused instead of being read wrongly.

use std::fmt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use argon2::Argon2;
use argon2::password_hash::rand_core::{OsRng, RngCore};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

mod contacts;
mod mail;
mod search;

pub use contacts::{Contact, MAX_CONTACT_ADDRESS_BYTES, MAX_CONTACT_NAME_BYTES, MAX_CONTACTS};
pub use mail::{
    MAX_NOTIFICATION_EMAIL_BYTES, MailCounts, NotificationSetting, Notified, NotifyMode, QueuedMail,
};
pub use search::{MAX_QUERY_BYTES, MAX_SEARCH_HITS, SEARCH_INDEX_VERSION, SearchHit};

/// The schema version this build reads and writes.
pub const SCHEMA_VERSION: u32 = 13;

/// The longest name a local account can have, in bytes. This is also the
/// limit on the part of an email address before the `@`.
pub const MAX_ACCOUNT_NAME_BYTES: usize = 64;

/// The id of the wavelet holding a wave's main conversation.
pub const ROOT_WAVELET: &str = "conv+root";

/// What the id of a conversation wavelet starts with.
pub const CONVERSATION_PREFIX: &str = "conv+";

/// What the id of a participant's own wavelet starts with. The rest of the
/// id is the participant's address.
pub const USER_DATA_PREFIX: &str = "user+";

/// The longest wave id the server generates, in bytes. Short enough to fit
/// the room and identifier limits of the protocols a wave may later be
/// shared over.
pub const MAX_WAVE_ID_BYTES: usize = 120;

/// The longest domain a server can be given, so that its wave ids fit.
const MAX_DOMAIN_BYTES: usize = 96;

/// Random bytes in a wave id, written as hexadecimal.
const WAVE_ID_RANDOM_BYTES: usize = 10;

const SCHEMA_V1: &str = "
BEGIN;
CREATE TABLE account (
    address       TEXT PRIMARY KEY,
    display_name  TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    created_at    INTEGER NOT NULL
) STRICT;
CREATE TABLE wave (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    creator    TEXT NOT NULL REFERENCES account (address),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
PRAGMA user_version = 1;
COMMIT;
";

/// Participants, the append-only change log and snapshots of each wave.
///
/// A participant need not have an account: an email-only participant is just
/// an address. The triggers make the change log append-only at the database
/// level, so no code path can rewrite a wave's history.
const SCHEMA_V2: &str = "
BEGIN;
CREATE TABLE wave_participant (
    wave_id  TEXT NOT NULL REFERENCES wave (id),
    address  TEXT NOT NULL,
    added_at INTEGER NOT NULL,
    PRIMARY KEY (wave_id, address)
) STRICT;
CREATE TABLE wave_change (
    wave_id     TEXT NOT NULL REFERENCES wave (id),
    seq         INTEGER NOT NULL,
    bytes       BLOB NOT NULL,
    author      TEXT,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY (wave_id, seq)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER wave_change_no_update BEFORE UPDATE ON wave_change
BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
CREATE TRIGGER wave_change_no_delete BEFORE DELETE ON wave_change
BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
CREATE TABLE wave_snapshot (
    wave_id     TEXT NOT NULL REFERENCES wave (id),
    seq         INTEGER NOT NULL,
    bytes       BLOB NOT NULL,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY (wave_id, seq)
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 2;
COMMIT;
";

/// Version 7: the change log says where each entry came from and chains
/// its entries by hash. See [`change_hash`].
///
/// Entries logged before this were all made on this server with the Loro
/// engine, and are recorded as such. Their hashes are computed here, from
/// the times they were recorded with.
fn migrate_to_v7(conn: &Connection, domain: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE wavelet_change_v7 (
             wave_id     TEXT NOT NULL,
             wavelet_id  TEXT NOT NULL,
             seq         INTEGER NOT NULL,
             kind        TEXT NOT NULL,
             author      TEXT,
             origin      TEXT NOT NULL,
             engine      TEXT NOT NULL,
             encoding    INTEGER NOT NULL,
             recorded_at INTEGER NOT NULL,
             bytes       BLOB,
             bytes_hash  BLOB NOT NULL CHECK (length(bytes_hash) = 32),
             hash        BLOB NOT NULL CHECK (length(hash) = 32),
             signature   BLOB,
             PRIMARY KEY (wave_id, wavelet_id, seq),
             FOREIGN KEY (wave_id, wavelet_id) REFERENCES wavelet (wave_id, id)
         ) STRICT, WITHOUT ROWID;",
    )?;
    {
        let mut old = tx.prepare(
            "SELECT wave_id, wavelet_id, seq, bytes, author, recorded_at FROM wavelet_change
             ORDER BY wave_id, wavelet_id, seq",
        )?;
        let mut rows = old.query([])?;
        let mut insert = tx.prepare(
            "INSERT INTO wavelet_change_v7
                 (wave_id, wavelet_id, seq, kind, author, origin, engine, encoding,
                  recorded_at, bytes, bytes_hash, hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        // The wavelet the previous row belonged to, and the chain so far.
        let mut chain: Option<(String, String, Hash)> = None;
        while let Some(row) = rows.next()? {
            let wave: String = row.get(0)?;
            let wavelet: String = row.get(1)?;
            let seq: i64 = row.get(2)?;
            let bytes: Vec<u8> = row.get(3)?;
            let author: Option<String> = row.get(4)?;
            let recorded_at: i64 = row.get(5)?;
            let previous = match &chain {
                Some((w, l, hash)) if *w == wave && *l == wavelet => *hash,
                _ => chain_start(&wave, &wavelet),
            };
            let bytes_hash = content_hash(&bytes);
            let hash = change_hash(
                &previous,
                &Link {
                    seq: seq_from_sql(seq),
                    kind: KIND_UPDATE,
                    author: author.as_deref(),
                    origin: domain,
                    engine: "loro",
                    encoding: 1,
                    recorded_at,
                    bytes_hash: &bytes_hash,
                },
            );
            insert.execute(params![
                wave,
                wavelet,
                seq,
                KIND_UPDATE,
                author,
                domain,
                "loro",
                1,
                recorded_at,
                bytes,
                bytes_hash.as_slice(),
                hash.as_slice(),
            ])?;
            chain = Some((wave, wavelet, hash));
        }
    }
    tx.execute_batch(
        "DROP TABLE wavelet_change;
         ALTER TABLE wavelet_change_v7 RENAME TO wavelet_change;
         CREATE TRIGGER wavelet_change_no_update BEFORE UPDATE ON wavelet_change
         BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
         CREATE TRIGGER wavelet_change_no_delete BEFORE DELETE ON wavelet_change
         BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
         PRAGMA user_version = 7;",
    )?;
    tx.commit()?;
    Ok(())
}

/// Version 8: adding a participant is an entry in the wavelet's log, and the
/// participant list is kept from those entries, each row with the log
/// position that made it.
///
/// Participants added before this have no entries. Each wavelet's log is
/// rewritten with one for each of them, placed by the time they were added:
/// before any change recorded at the same second or later. Who added them
/// was never recorded, so the entries have no author. The rewrite moves the
/// existing entries to later positions and changes every hash; nothing
/// outside a store holds either yet. Snapshots are tied to positions, so
/// they are dropped and are taken again as the wavelets are used.
fn migrate_to_v8(conn: &Connection, domain: &str) -> Result<()> {
    struct Old {
        kind: String,
        author: Option<String>,
        origin: String,
        engine: String,
        encoding: u32,
        recorded_at: i64,
        bytes: Option<Vec<u8>>,
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "ALTER TABLE wavelet_participant RENAME TO wavelet_participant_v4;
         CREATE TABLE wavelet_participant (
             wave_id    TEXT NOT NULL,
             wavelet_id TEXT NOT NULL,
             address    TEXT NOT NULL,
             seq        INTEGER NOT NULL,
             added_at   INTEGER NOT NULL,
             PRIMARY KEY (wave_id, wavelet_id, address),
             FOREIGN KEY (wave_id, wavelet_id) REFERENCES wavelet (wave_id, id)
         ) STRICT, WITHOUT ROWID;
         CREATE INDEX wavelet_participant_by_address
             ON wavelet_participant (address, wave_id);
         DROP TRIGGER wavelet_change_no_update;
         DROP TRIGGER wavelet_change_no_delete;",
    )?;
    let wavelets: Vec<(String, String)> = {
        let mut query = tx.prepare("SELECT wave_id, id FROM wavelet ORDER BY wave_id, id")?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (wave, wavelet) in &wavelets {
        let added: Vec<(String, i64)> = {
            let mut query = tx.prepare(
                "SELECT address, added_at FROM wavelet_participant_v4
                 WHERE wave_id = ?1 AND wavelet_id = ?2 ORDER BY rowid",
            )?;
            let rows =
                query.query_map(params![wave, wavelet], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let old: Vec<Old> = {
            let mut query = tx.prepare(
                "SELECT kind, author, origin, engine, encoding, recorded_at, bytes
                 FROM wavelet_change WHERE wave_id = ?1 AND wavelet_id = ?2 ORDER BY seq",
            )?;
            let rows = query.query_map(params![wave, wavelet], |row| {
                Ok(Old {
                    kind: row.get(0)?,
                    author: row.get(1)?,
                    origin: row.get(2)?,
                    engine: row.get(3)?,
                    encoding: row.get(4)?,
                    recorded_at: row.get(5)?,
                    bytes: row.get(6)?,
                })
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        tx.execute(
            "DELETE FROM wavelet_change WHERE wave_id = ?1 AND wavelet_id = ?2",
            params![wave, wavelet],
        )?;
        let mut added = added.into_iter().peekable();
        for entry in old {
            while let Some((address, at)) = added.next_if(|(_, at)| *at <= entry.recorded_at) {
                append_participant(&tx, domain, wave, wavelet, &address, None, at)?;
            }
            let Some(bytes) = &entry.bytes else {
                return Err(StoreError::Inconsistent(format!(
                    "an entry of {wave} {wavelet} has no content to carry over"
                )));
            };
            append_entry(
                &tx,
                wave,
                wavelet,
                &Entry {
                    kind: &entry.kind,
                    author: entry.author.as_deref(),
                    origin: &entry.origin,
                    engine: &entry.engine,
                    encoding: entry.encoding,
                    recorded_at: entry.recorded_at,
                    bytes,
                },
            )?;
        }
        for (address, at) in added {
            append_participant(&tx, domain, wave, wavelet, &address, None, at)?;
        }
    }
    tx.execute_batch(
        "DELETE FROM wavelet_snapshot;
         DROP TABLE wavelet_participant_v4;
         CREATE TRIGGER wavelet_change_no_update BEFORE UPDATE ON wavelet_change
         BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
         CREATE TRIGGER wavelet_change_no_delete BEFORE DELETE ON wavelet_change
         BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
         PRAGMA user_version = 8;",
    )?;
    tx.commit()?;
    Ok(())
}

/// Version 9: for each item of a wavelet's document, the log position of
/// the last change each author made to it. An item is whatever the document
/// engine's caller names when it logs a change; for a conversation it is a
/// blip. This is kept from the log as it grows and says, without reading
/// any document, whether something changed after a position and who by.
///
/// Changes logged before this version named no items, so nothing is on
/// record for them.
const SCHEMA_V9: &str = "
BEGIN;
CREATE TABLE wavelet_item_change (
    wave_id    TEXT NOT NULL,
    wavelet_id TEXT NOT NULL,
    item       TEXT NOT NULL,
    author     TEXT NOT NULL,
    seq        INTEGER NOT NULL,
    PRIMARY KEY (wave_id, wavelet_id, item, author),
    FOREIGN KEY (wave_id, wavelet_id) REFERENCES wavelet (wave_id, id)
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 9;
COMMIT;
";

/// Version 10: each participant has a role. Everyone already there keeps
/// full access.
const SCHEMA_V10: &str = "
BEGIN;
ALTER TABLE wavelet_participant
    ADD COLUMN role TEXT NOT NULL DEFAULT 'full' CHECK (role IN ('full', 'read-only'));
PRAGMA user_version = 10;
COMMIT;
";

/// Version 11: each account's contacts.
const SCHEMA_V11: &str = "
BEGIN;
CREATE TABLE contact (
    owner    TEXT NOT NULL REFERENCES account (address),
    address  TEXT NOT NULL,
    name     TEXT NOT NULL,
    added_at INTEGER NOT NULL,
    PRIMARY KEY (owner, address)
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 11;
COMMIT;
";

/// Version 12: notification mail. Each account's choice of when to be told
/// and where, what each participant was last told about each wave, and the
/// queue of mail to send.
const SCHEMA_V12: &str = "
BEGIN;
CREATE TABLE notification_setting (
    address        TEXT PRIMARY KEY REFERENCES account (address),
    mode           TEXT NOT NULL
                   CHECK (mode IN ('never', 'immediately', 'hourly', 'daily')),
    email          TEXT,
    mode_set_at    INTEGER NOT NULL,
    last_digest_at INTEGER
) STRICT, WITHOUT ROWID;
CREATE TABLE notified_wave (
    address  TEXT NOT NULL,
    wave_id  TEXT NOT NULL REFERENCES wave (id),
    waiting  INTEGER NOT NULL,
    read_seq INTEGER NOT NULL,
    PRIMARY KEY (address, wave_id)
) STRICT, WITHOUT ROWID;
CREATE TABLE notified_wavelet (
    address    TEXT NOT NULL,
    wave_id    TEXT NOT NULL REFERENCES wave (id),
    wavelet_id TEXT NOT NULL,
    seq        INTEGER NOT NULL,
    PRIMARY KEY (address, wave_id, wavelet_id)
) STRICT, WITHOUT ROWID;
CREATE TABLE outbound_mail (
    id              INTEGER PRIMARY KEY,
    sender          TEXT NOT NULL,
    recipient       TEXT NOT NULL,
    message         BLOB NOT NULL,
    created_at      INTEGER NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    sent_at         INTEGER,
    failed_at       INTEGER,
    last_error      TEXT
) STRICT;
CREATE INDEX outbound_mail_due ON outbound_mail (next_attempt_at)
    WHERE sent_at IS NULL AND failed_at IS NULL;
PRAGMA user_version = 12;
COMMIT;
";

/// Version 13: mail that was given up because its recipient had already
/// been sent as much as the daily limit allows is told apart from mail that
/// could not be sent, and what a recipient has been sent is quick to count.
const SCHEMA_V13: &str = "
BEGIN;
ALTER TABLE outbound_mail ADD COLUMN withheld INTEGER NOT NULL DEFAULT 0;
CREATE INDEX outbound_mail_sent ON outbound_mail (recipient, sent_at)
    WHERE sent_at IS NOT NULL;
PRAGMA user_version = 13;
COMMIT;
";

/// What a participant may do in a wavelet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Read the wavelet, change it, and change who takes part.
    Full,
    /// Read the wavelet only.
    ReadOnly,
}

impl Role {
    /// The role's name, as it is stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::ReadOnly => "read-only",
        }
    }

    /// The role with this name, if there is one.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "full" => Some(Self::Full),
            "read-only" => Some(Self::ReadOnly),
            _ => None,
        }
    }
}

/// A SHA-256 hash.
pub type Hash = [u8; 32];

/// The kind of a log entry that holds an update to the wavelet's document.
pub const KIND_UPDATE: &str = "update";

/// The kind of a log entry that adds a participant to the wavelet. Its
/// author is whoever added them, and its bytes are the participant's
/// address in UTF-8, as [`MEMBERSHIP_ENGINE`] encoding
/// [`MEMBERSHIP_ENCODING`].
pub const KIND_ADD_PARTICIPANT: &str = "add-participant";

/// The kind of a log entry that removes a participant from the wavelet. Its
/// author is whoever removed them, and its bytes are the participant's
/// address in UTF-8.
pub const KIND_REMOVE_PARTICIPANT: &str = "remove-participant";

/// The kind of a log entry that sets a participant's role. Its author is
/// whoever set it, and its bytes are the role's name, a space, and the
/// participant's address, in UTF-8.
pub const KIND_SET_PARTICIPANT_ROLE: &str = "set-participant-role";

/// The engine and encoding version recorded for membership entries, which
/// this server writes itself.
pub const MEMBERSHIP_ENGINE: &str = "toskr";
pub const MEMBERSHIP_ENCODING: u32 = 1;

/// The hash a wavelet's chain starts from, before its first entry: the hash
/// of the wavelet's full name. Two wavelets never share a chain.
///
/// It is SHA-256 over the ASCII text `toskr-wavelet-v1`, then the wave id
/// and the wavelet id, each as a four-byte big-endian length and its bytes.
pub fn chain_start(wave_id: &str, wavelet_id: &str) -> Hash {
    let mut hasher = Sha256::new();
    hasher.update(b"toskr-wavelet-v1");
    hash_text(&mut hasher, wave_id);
    hash_text(&mut hasher, wavelet_id);
    hasher.finalize().into()
}

/// The hash of an update's bytes, which is what a log entry's own hash
/// commits to: SHA-256 over the bytes.
pub fn content_hash(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

/// What a log entry's hash covers, besides the hash of the entry before.
#[derive(Debug, Clone, Copy)]
pub struct Link<'a> {
    pub seq: u64,
    pub kind: &'a str,
    pub author: Option<&'a str>,
    pub origin: &'a str,
    pub engine: &'a str,
    pub encoding: u32,
    pub recorded_at: i64,
    pub bytes_hash: &'a Hash,
}

/// The hash of a log entry, chained from the entry before it.
///
/// It is SHA-256 over, in order: the ASCII text `toskr-change-v1`; the
/// previous entry's hash, or [`chain_start`] for the first; the position as
/// eight bytes; the kind; one byte 0 for no author or 1 followed by the
/// author; the origin domain; the engine; the encoding version as four
/// bytes; the time as eight bytes; and the hash of the update's bytes.
/// Numbers are big-endian and every text is a four-byte length and its
/// bytes.
///
/// The update's bytes enter only through their own hash. An entry's content
/// can therefore be removed later and the chain still verified, as long as
/// that hash is kept. A signature is not covered: it signs the hash.
pub fn change_hash(previous: &Hash, link: &Link<'_>) -> Hash {
    let mut hasher = Sha256::new();
    hasher.update(b"toskr-change-v1");
    hasher.update(previous);
    hasher.update(link.seq.to_be_bytes());
    hash_text(&mut hasher, link.kind);
    match link.author {
        None => hasher.update([0]),
        Some(author) => {
            hasher.update([1]);
            hash_text(&mut hasher, author);
        }
    }
    hash_text(&mut hasher, link.origin);
    hash_text(&mut hasher, link.engine);
    hasher.update(link.encoding.to_be_bytes());
    hasher.update(link.recorded_at.to_be_bytes());
    hasher.update(link.bytes_hash);
    hasher.finalize().into()
}

fn hash_text(hasher: &mut Sha256, text: &str) {
    // Lengths in the store are far below four gigabytes; saturate anyway so
    // that a longer text cannot wrap round to a short length.
    let length = u32::try_from(text.len()).unwrap_or(u32::MAX);
    hasher.update(length.to_be_bytes());
    hasher.update(text.as_bytes());
}

/// Version 6: writer ids. Every change to a wavelet's document is made under
/// a writer id, and this table records which participant each one was issued
/// to, so that what a writer did can be attributed and nobody can submit
/// changes under an id that is not theirs. Documents written before this
/// have writers with no recorded owner.
const SCHEMA_V6: &str = "
BEGIN;
CREATE TABLE wavelet_writer (
    wave_id    TEXT NOT NULL,
    wavelet_id TEXT NOT NULL,
    writer     INTEGER NOT NULL,
    address    TEXT NOT NULL,
    issued_at  INTEGER NOT NULL,
    PRIMARY KEY (wave_id, wavelet_id, writer),
    FOREIGN KEY (wave_id, wavelet_id) REFERENCES wavelet (wave_id, id)
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 6;
COMMIT;
";

/// Version 5: each account records whether it belongs to this server. An
/// account made before this is local if its address is on the server's
/// domain. Names that the rules for new accounts would refuse are left as
/// they are, since an account cannot be renamed.
fn migrate_to_v5(conn: &Connection, domain: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "ALTER TABLE account
         ADD COLUMN is_local INTEGER NOT NULL DEFAULT 1 CHECK (is_local IN (0, 1));",
    )?;
    tx.execute(
        "UPDATE account SET is_local = (substr(address, instr(address, '@') + 1) = ?1)",
        params![domain],
    )?;
    tx.execute_batch("PRAGMA user_version = 5;")?;
    tx.commit()?;
    Ok(())
}

/// The triggers that make the change log append-only, for steps that have to
/// lift them briefly.
const CHANGE_LOG_TRIGGERS: &str = "
CREATE TRIGGER wave_change_no_update BEFORE UPDATE ON wave_change
BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
CREATE TRIGGER wave_change_no_delete BEFORE DELETE ON wave_change
BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
";

/// Version 4: participants, the change log and snapshots belong to a wavelet
/// instead of the wave. Everything a wave had before this moves to its
/// `conv+root` wavelet.
const SCHEMA_V4: &str = "
BEGIN;
CREATE TABLE wavelet (
    wave_id    TEXT NOT NULL REFERENCES wave (id),
    id         TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (wave_id, id)
) STRICT, WITHOUT ROWID;
CREATE TABLE wavelet_participant (
    wave_id    TEXT NOT NULL,
    wavelet_id TEXT NOT NULL,
    address    TEXT NOT NULL,
    added_at   INTEGER NOT NULL,
    PRIMARY KEY (wave_id, wavelet_id, address),
    FOREIGN KEY (wave_id, wavelet_id) REFERENCES wavelet (wave_id, id)
) STRICT;
CREATE TABLE wavelet_change (
    wave_id     TEXT NOT NULL,
    wavelet_id  TEXT NOT NULL,
    seq         INTEGER NOT NULL,
    bytes       BLOB NOT NULL,
    author      TEXT,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY (wave_id, wavelet_id, seq),
    FOREIGN KEY (wave_id, wavelet_id) REFERENCES wavelet (wave_id, id)
) STRICT, WITHOUT ROWID;
CREATE TABLE wavelet_snapshot (
    wave_id     TEXT NOT NULL,
    wavelet_id  TEXT NOT NULL,
    seq         INTEGER NOT NULL,
    bytes       BLOB NOT NULL,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY (wave_id, wavelet_id, seq),
    FOREIGN KEY (wave_id, wavelet_id) REFERENCES wavelet (wave_id, id)
) STRICT, WITHOUT ROWID;
INSERT INTO wavelet (wave_id, id, created_at)
    SELECT id, 'conv+root', created_at FROM wave;
INSERT INTO wavelet_participant (wave_id, wavelet_id, address, added_at)
    SELECT wave_id, 'conv+root', address, added_at FROM wave_participant ORDER BY rowid;
INSERT INTO wavelet_change (wave_id, wavelet_id, seq, bytes, author, recorded_at)
    SELECT wave_id, 'conv+root', seq, bytes, author, recorded_at FROM wave_change;
INSERT INTO wavelet_snapshot (wave_id, wavelet_id, seq, bytes, recorded_at)
    SELECT wave_id, 'conv+root', seq, bytes, recorded_at FROM wave_snapshot;
DROP TABLE wave_participant;
DROP TABLE wave_change;
DROP TABLE wave_snapshot;
CREATE TRIGGER wavelet_change_no_update BEFORE UPDATE ON wavelet_change
BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
CREATE TRIGGER wavelet_change_no_delete BEFORE DELETE ON wavelet_change
BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
PRAGMA user_version = 4;
COMMIT;
";

/// Version 3: the store knows its server's domain, wave ids are scoped to a
/// domain, a wave records its home domain, and a wave's creator no longer has
/// to be a local account. Waves created before this get the server's domain
/// in front of their id and as their home.
fn migrate_to_v3(conn: &Connection, domain: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE server (
             only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
             domain   TEXT NOT NULL
         ) STRICT;
         CREATE TABLE wave_v3 (
             id         TEXT PRIMARY KEY,
             title      TEXT NOT NULL,
             creator    TEXT NOT NULL,
             home       TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             updated_at INTEGER NOT NULL
         ) STRICT;
         DROP TRIGGER wave_change_no_update;
         DROP TRIGGER wave_change_no_delete;",
    )?;
    tx.execute(
        "INSERT INTO server (only_row, domain) VALUES (1, ?1)",
        params![domain],
    )?;
    tx.execute(
        "INSERT INTO wave_v3 (id, title, creator, home, created_at, updated_at)
         SELECT ?1 || '/' || id, title, creator, ?1, created_at, updated_at FROM wave",
        params![domain],
    )?;
    for table in ["wave_participant", "wave_change", "wave_snapshot"] {
        tx.execute(
            &format!("UPDATE {table} SET wave_id = ?1 || '/' || wave_id"),
            params![domain],
        )?;
    }
    tx.execute_batch("DROP TABLE wave; ALTER TABLE wave_v3 RENAME TO wave;")?;
    tx.execute_batch(CHANGE_LOG_TRIGGERS)?;
    tx.execute_batch("PRAGMA user_version = 3;")?;
    tx.commit()?;
    Ok(())
}

/// Why a store operation failed.
#[derive(Debug)]
pub enum StoreError {
    /// SQLite reported an error.
    Sqlite(rusqlite::Error),
    /// The file was written by a newer schema than this build understands.
    NewerSchema { found: u32, supported: u32 },
    /// The address is not of the form `local@domain`.
    InvalidAddress(String),
    /// The server's domain is not a valid host name, or is too long.
    InvalidDomain(String),
    /// The store belongs to a server with another domain.
    DomainMismatch { stored: String, given: String },
    /// A migration left the store inconsistent.
    Inconsistent(String),
    /// A log entry of this kind cannot be written this way.
    InvalidKind(String),
    /// A wavelet's change log does not verify: an entry was altered, removed
    /// or moved. `seq` is the first position where it fails.
    BrokenChain {
        wave: String,
        wavelet: String,
        seq: u64,
        reason: &'static str,
    },
    /// The name of a new account, the part of its address before the `@`,
    /// is not one this server allows.
    InvalidAccountName(String),
    /// A new account's address is not on this server's domain.
    NotThisServer { address: String, domain: String },
    /// An account with this address already exists.
    AccountExists(String),
    /// A wave with this id already exists.
    WaveExists(String),
    /// No wave has this id.
    UnknownWave(String),
    /// The wave has no wavelet with this id.
    UnknownWavelet { wave: String, wavelet: String },
    /// The password could not be hashed, or a stored hash is malformed.
    PasswordHash(String),
    /// There is no account with this address.
    UnknownAccount(String),
    /// A contact's name is too long or holds control characters.
    InvalidContactName(String),
    /// A contact's address is longer than an address can be.
    ContactAddressTooLong(usize),
    /// The account already has as many contacts as it can keep.
    TooManyContacts(usize),
    /// The path is one that SQLite would read as an address, or under which
    /// the search index kept beside the store would be the store's own
    /// file. Nothing was changed.
    StorePathNotPlain(String),
    /// The search index beside the store cannot be used. It holds nothing
    /// that is not in the store, so its file can be deleted.
    SearchIndex { path: String, reason: String },
}

/// Whether SQLite would take the path for an address and open another file
/// than the one it names. The SQLite built in here does so whatever flags
/// it is given.
fn is_address(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().starts_with(b"file:")
}

/// Makes an empty file that only its owner can read or write, if nothing is
/// there yet, following links to where it belongs. An empty file is an empty
/// database to SQLite. If it cannot be made, opening it reports why.
fn create_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut path = path.to_path_buf();
        // As many links as Linux itself follows.
        for _ in 0..40 {
            if path.exists() {
                return;
            }
            // Nothing there, yet perhaps a link to where nothing is.
            let Ok(target) = std::fs::read_link(&path) else {
                break;
            };
            path = path.parent().unwrap_or(Path::new("")).join(target);
        }
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path);
    }
    #[cfg(not(unix))]
    let _ = path;
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(err) => write!(f, "store error: {err}"),
            Self::NewerSchema { found, supported } => write!(
                f,
                "the store has schema version {found}, but this build supports up to {supported}"
            ),
            Self::InvalidAddress(address) => write!(f, "'{address}' is not a valid address"),
            Self::InvalidAccountName(name) => write!(
                f,
                "'{name}' cannot be an account name: use a-z, 0-9 and . _ = - + only, \
                 at most {MAX_ACCOUNT_NAME_BYTES} characters"
            ),
            Self::NotThisServer { address, domain } => {
                write!(f, "{address} is not on this server's domain, {domain}")
            }
            Self::AccountExists(address) => write!(f, "an account for {address} already exists"),
            Self::InvalidDomain(domain) => write!(f, "'{domain}' is not a usable server domain"),
            Self::DomainMismatch { stored, given } => write!(
                f,
                "the store belongs to the server {stored}, but this server is {given}"
            ),
            Self::Inconsistent(what) => write!(f, "the store is inconsistent: {what}"),
            Self::InvalidKind(kind) => {
                write!(
                    f,
                    "a log entry of kind {kind:?} cannot be appended directly"
                )
            }
            Self::BrokenChain {
                wave,
                wavelet,
                seq,
                reason,
            } => write!(
                f,
                "the change log of {wave} {wavelet} does not verify at entry {seq}: {reason}"
            ),
            Self::WaveExists(id) => write!(f, "a wave with id {id} already exists"),
            Self::UnknownWave(id) => write!(f, "there is no wave with id {id}"),
            Self::UnknownWavelet { wave, wavelet } => {
                write!(f, "the wave {wave} has no wavelet {wavelet}")
            }
            Self::PasswordHash(reason) => write!(f, "password hashing failed: {reason}"),
            Self::UnknownAccount(address) => write!(f, "there is no account for {address}"),
            Self::InvalidContactName(name) => write!(
                f,
                "'{name}' cannot be a contact's name: at most {MAX_CONTACT_NAME_BYTES} bytes \
                 and no control characters"
            ),
            Self::ContactAddressTooLong(limit) => {
                write!(f, "a contact's address can be at most {limit} bytes long")
            }
            Self::TooManyContacts(limit) => {
                write!(f, "an account can keep at most {limit} contacts")
            }
            Self::StorePathNotPlain(path) => write!(
                f,
                "{path} is not a plain file path, or names both the store and its search \
                 index: give the store as a plain path, with ./ before a name that starts \
                 with file:"
            ),
            Self::SearchIndex { path, reason } => write!(
                f,
                "the search index at {path} cannot be used ({reason}); it holds nothing that \
                 is not in the store, so it can be deleted and rebuilt"
            ),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(err) => Some(err),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err)
    }
}

/// The result of a store operation.
pub type Result<T> = std::result::Result<T, StoreError>;

/// A person or agent who can sign in. The password hash never leaves the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// Lower-case `local@domain`.
    pub address: String,
    pub display_name: String,
    /// Whether the account belongs to this server. Every account this
    /// server creates does.
    pub local: bool,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
}

/// What the store knows about a wave apart from its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveMeta {
    pub id: String,
    pub title: String,
    /// Address of the account that created the wave.
    pub creator: String,
    /// The domain of the server that hosts the wave and decides who may
    /// take part in it.
    pub home: String,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
    /// Seconds since the Unix epoch.
    pub updated_at: i64,
}

/// One entry of a wavelet's change log: an update produced by a document
/// engine, kept byte for byte as it was received, with where it came from
/// and its place in the log's hash chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// Position in the wavelet's log, starting at 1.
    pub seq: u64,
    /// What the entry is. Only [`KIND_UPDATE`] so far.
    pub kind: String,
    /// Address of the participant who made the change.
    pub author: Option<String>,
    /// Domain of the server the change was made on.
    pub origin: String,
    /// The document engine that produced `bytes`, and the version of its
    /// encoding.
    pub engine: String,
    pub encoding: u32,
    /// When this server logged it, in seconds since 1970.
    pub recorded_at: i64,
    /// The update. `None` if the content has been removed from the log.
    pub bytes: Option<Vec<u8>>,
    /// The hash of the update's bytes, kept even without them.
    pub bytes_hash: Hash,
    /// The entry's hash: see [`change_hash`].
    pub hash: Hash,
}

/// One entry of a wavelet's change log without an update's content: see
/// [`Store::log_entries`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub seq: u64,
    pub kind: String,
    pub author: Option<String>,
    /// When this server logged it, in seconds since 1970.
    pub recorded_at: i64,
    pub hash: Hash,
    /// The entry's content, unless it is an update: for a change of who
    /// takes part, the address or the role and address.
    pub subject: Option<Vec<u8>>,
}

/// A snapshot of a wavelet's document as it stood at a log position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub seq: u64,
    pub bytes: Vec<u8>,
}

/// A change to add to a wavelet's log.
#[derive(Debug, Clone, Copy)]
pub struct NewChange<'a> {
    pub kind: &'a str,
    pub author: Option<&'a str>,
    /// Domain of the server the change was made on, or `None` for this one.
    pub origin: Option<&'a str>,
    pub engine: &'a str,
    pub encoding: u32,
    pub bytes: &'a [u8],
    /// The items of the document this change modified, by whatever ids the
    /// caller gives them. See [`Store::item_changes`].
    pub touches: &'a [String],
}

/// The last change one author made to one item of a wavelet's document.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ItemChange {
    pub item: String,
    /// The author's address, or empty for a change logged without one.
    pub author: String,
    /// The log position of the change.
    pub seq: u64,
}

/// A position in a wavelet's change log with the hash of the entry there.
/// Together they name a point in the wavelet's history: whoever holds a
/// head can tell whether a log still leads to it. Position 0 is the empty
/// log, with [`chain_start`] as its hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    pub seq: u64,
    pub hash: Hash,
}

/// The result of checking a wavelet's change log with its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verified {
    pub head: Head,
    /// How many entries have had their content removed.
    pub without_content: u64,
}

/// Checks passwords for one account. It holds the account's password hash,
/// which it does not give out; it has no `Debug`, which would put the hash
/// in logs.
pub struct PasswordCheck {
    hash: String,
}

impl PasswordCheck {
    /// Whether `password` is the account's password. This takes a while and
    /// a good deal of memory: that is what makes guessing expensive.
    pub fn verify(&self, password: &str) -> Result<bool> {
        let parsed = PasswordHash::new(&self.hash)
            .map_err(|err| StoreError::PasswordHash(err.to_string()))?;
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    }
}

/// An open store.
pub struct Store {
    conn: Connection,
    domain: String,
}

impl Store {
    /// Opens the store at `path` for the server whose domain is `domain`,
    /// creating it if it does not exist. A store is bound to the domain it
    /// was first opened with and refuses any other.
    ///
    /// The search index is kept beside it, in the file
    /// [`Store::search_index_path`] names, and is made if it is not there.
    pub fn open(path: impl AsRef<Path>, domain: &str) -> Result<Self> {
        let path = path.as_ref();
        let index = search::index_path(path);
        // Refused before any file is made under a name nobody meant.
        if is_address(path) {
            return Err(StoreError::StorePathNotPlain(path.display().to_string()));
        }
        // The store holds everything written and the password hashes; the
        // index holds the text again. Both are made readable by their
        // owner alone, and SQLite gives its journals the same mode. A file
        // already there keeps the mode whoever runs the server gave it.
        create_private(path);
        create_private(&index);
        Self::prepare(Connection::open(path)?, domain, Some(&index))
    }

    /// Opens a store that lives only in memory, for tests and trials.
    pub fn open_in_memory(domain: &str) -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?, domain, None)
    }

    fn prepare(mut conn: Connection, domain: &str, index: Option<&Path>) -> Result<Self> {
        // Whoever begins a change waits its turn at the start. Begun as a
        // reader and turned writer halfway, it would fail at once if
        // another program, such as `toskr account add`, was writing.
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        let domain = normalize_domain(domain)?;
        let found = read_schema_version(&conn)?;
        // Before anything is changed: bringing an older store up to date
        // writes the domain into it, and a mistyped one must not get that
        // far.
        if let Some(stored) = stored_domain(&conn)?
            && stored != domain
        {
            return Err(StoreError::DomainMismatch {
                stored,
                given: domain,
            });
        }
        if found > SCHEMA_VERSION {
            return Err(StoreError::NewerSchema {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        if found < SCHEMA_VERSION {
            // Some steps rebuild tables, which SQLite allows only while
            // foreign keys are not enforced. They are checked afterwards.
            conn.pragma_update(None, "foreign_keys", false)?;
            // One step per schema version, oldest first. Released steps are
            // never edited, only added to.
            if found < 1 {
                conn.execute_batch(SCHEMA_V1)?;
            }
            if found < 2 {
                conn.execute_batch(SCHEMA_V2)?;
            }
            if found < 3 {
                migrate_to_v3(&conn, &domain)?;
            }
            if found < 4 {
                conn.execute_batch(SCHEMA_V4)?;
            }
            if found < 5 {
                migrate_to_v5(&conn, &domain)?;
            }
            if found < 6 {
                conn.execute_batch(SCHEMA_V6)?;
            }
            if found < 7 {
                migrate_to_v7(&conn, &domain)?;
            }
            if found < 8 {
                migrate_to_v8(&conn, &domain)?;
            }
            if found < 9 {
                conn.execute_batch(SCHEMA_V9)?;
            }
            if found < 10 {
                conn.execute_batch(SCHEMA_V10)?;
            }
            if found < 11 {
                conn.execute_batch(SCHEMA_V11)?;
            }
            if found < 12 {
                conn.execute_batch(SCHEMA_V12)?;
            }
            if found < 13 {
                conn.execute_batch(SCHEMA_V13)?;
            }
            let broken: Option<String> = conn
                .query_row(
                    "SELECT \"table\" FROM pragma_foreign_key_check LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(table) = broken {
                return Err(StoreError::Inconsistent(format!(
                    "rows in {table} refer to something that does not exist"
                )));
            }
        }
        conn.pragma_update(None, "foreign_keys", true)?;
        let stored: String = conn.query_row("SELECT domain FROM server", [], |row| row.get(0))?;
        if stored != domain {
            return Err(StoreError::DomainMismatch {
                stored,
                given: domain,
            });
        }
        search::attach(&conn, index)?;
        Ok(Self { conn, domain })
    }

    /// The domain of the server this store belongs to.
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// The schema version recorded in the file.
    pub fn schema_version(&self) -> Result<u32> {
        read_schema_version(&self.conn)
    }

    /// Creates an account on this server. The address must be on the server's
    /// domain, and its name must be one that is valid both as a Matrix user
    /// id and as an XMPP address, so the account can be reached over either
    /// later. The password is stored only as an Argon2id hash.
    pub fn create_account(
        &self,
        address: &str,
        display_name: &str,
        password: &str,
    ) -> Result<Account> {
        let address = normalize_address(address)?;
        let (name, domain) = address
            .split_once('@')
            .ok_or_else(|| StoreError::InvalidAddress(address.clone()))?;
        if domain != self.domain {
            return Err(StoreError::NotThisServer {
                address: address.clone(),
                domain: self.domain.clone(),
            });
        }
        check_account_name(name)?;
        if self.account(&address)?.is_some() {
            return Err(StoreError::AccountExists(address));
        }
        let account = Account {
            address,
            display_name: display_name.trim().to_owned(),
            local: true,
            created_at: now(),
        };
        self.conn.execute(
            "INSERT INTO account (address, display_name, password_hash, is_local, created_at)
             VALUES (?1, ?2, ?3, 1, ?4)",
            params![
                account.address,
                account.display_name,
                hash_password(password)?,
                account.created_at
            ],
        )?;
        Ok(account)
    }

    /// Looks up an account by address.
    pub fn account(&self, address: &str) -> Result<Option<Account>> {
        let address = normalize_address(address)?;
        let account = self
            .conn
            .query_row(
                "SELECT address, display_name, is_local, created_at FROM account
                 WHERE address = ?1",
                params![address],
                |row| {
                    Ok(Account {
                        address: row.get(0)?,
                        display_name: row.get(1)?,
                        local: row.get(2)?,
                        created_at: row.get(3)?,
                    })
                },
            )
            .optional()?;
        Ok(account)
    }

    /// Whether `password` is the password of the account at `address`.
    /// An unknown address is simply `false`.
    pub fn verify_password(&self, address: &str, password: &str) -> Result<bool> {
        self.password_check(address)?
            .map_or(Ok(false), |check| check.verify(password))
    }

    /// What it takes to check a password for the account at `address`, or
    /// `None` if there is no such account. Fetching it is quick. Using it is
    /// slow on purpose and needs no store, so a server can do that part
    /// away from the thread that owns the store.
    pub fn password_check(&self, address: &str) -> Result<Option<PasswordCheck>> {
        let address = normalize_address(address)?;
        let stored: Option<String> = self
            .conn
            .query_row(
                "SELECT password_hash FROM account WHERE address = ?1",
                params![address],
                |row| row.get(0),
            )
            .optional()?;
        Ok(stored.map(|hash| PasswordCheck { hash }))
    }

    /// Records a new wave hosted by this server, with its `conv+root`
    /// wavelet. The id is generated here, in Wave's form
    /// `<domain>/w+<random>`; callers cannot choose it. The creator is an
    /// address and need not be an account on this server.
    pub fn create_wave(&self, title: &str, creator: &str) -> Result<WaveMeta> {
        let creator = normalize_address(creator)?;
        let created_at = now();
        // A clash between random ids is not expected in the life of a
        // server; a few attempts make it a clean error if it ever happens.
        for _ in 0..4 {
            let wave = WaveMeta {
                id: format!("{}/w+{}", self.domain, random_token()),
                title: title.to_owned(),
                creator: creator.clone(),
                home: self.domain.clone(),
                created_at,
                updated_at: created_at,
            };
            if self.wave(&wave.id)?.is_some() {
                continue;
            }
            let tx = self.conn.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO wave (id, title, creator, home, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    wave.id,
                    wave.title,
                    wave.creator,
                    wave.home,
                    wave.created_at,
                    wave.updated_at
                ],
            )?;
            tx.execute(
                "INSERT INTO wavelet (wave_id, id, created_at) VALUES (?1, ?2, ?3)",
                params![wave.id, ROOT_WAVELET, created_at],
            )?;
            tx.commit()?;
            // The wave is made whatever becomes of the search index, which
            // holds nothing the store does not: a title that could not be
            // indexed is put right when the index is next caught up.
            let _ = search::index_title(&self.conn, &wave.id, &wave.title);
            return Ok(wave);
        }
        Err(StoreError::WaveExists(format!("{}/w+…", self.domain)))
    }

    /// Looks up a wave's metadata by id.
    pub fn wave(&self, id: &str) -> Result<Option<WaveMeta>> {
        let wave = self
            .conn
            .query_row(
                "SELECT id, title, creator, home, created_at, updated_at FROM wave
                 WHERE id = ?1",
                params![id],
                wave_from_row,
            )
            .optional()?;
        Ok(wave)
    }

    /// The waves in which `address` is a participant of some conversation,
    /// most recently changed first.
    pub fn waves_of(&self, address: &str) -> Result<Vec<WaveMeta>> {
        let address = normalize_address(address)?;
        let mut query = self.conn.prepare(
            "SELECT w.id, w.title, w.creator, w.home, w.created_at, w.updated_at
             FROM wave w
             WHERE EXISTS (
                 SELECT 1 FROM wavelet_participant p
                 WHERE p.wave_id = w.id AND p.address = ?1
                   AND p.wavelet_id LIKE 'conv+%'
             )
             ORDER BY w.updated_at DESC, w.id",
        )?;
        let rows = query.query_map(params![address], wave_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<WaveMeta>>>()?)
    }

    /// Changes a wave's title and marks it as updated now.
    pub fn set_wave_title(&self, id: &str, title: &str) -> Result<WaveMeta> {
        let changed = self.conn.execute(
            "UPDATE wave SET title = ?2, updated_at = MAX(updated_at, ?3) WHERE id = ?1",
            params![id, title, now()],
        )?;
        if changed == 0 {
            return Err(StoreError::UnknownWave(id.to_owned()));
        }
        // As in `create_wave`: the title is set whether or not it could be
        // indexed.
        let _ = search::index_title(&self.conn, id, title);
        self.wave(id)?
            .ok_or_else(|| StoreError::UnknownWave(id.to_owned()))
    }

    /// Adds a further conversation wavelet to a wave, for a conversation
    /// with its own participants such as a private reply, and returns its id,
    /// `conv+<random>`.
    pub fn create_conversation_wavelet(&self, wave_id: &str) -> Result<String> {
        self.require_wave(wave_id)?;
        for _ in 0..4 {
            let id = format!("{CONVERSATION_PREFIX}{}", random_token());
            if self.insert_wavelet(wave_id, &id)? {
                return Ok(id);
            }
        }
        Err(StoreError::Inconsistent(format!(
            "could not find an unused wavelet id in {wave_id}"
        )))
    }

    /// The id of the wavelet holding `address`'s own data for a wave,
    /// `user+<address>`, creating it with that address as its only
    /// participant if it does not exist yet.
    pub fn user_data_wavelet(&self, wave_id: &str, address: &str) -> Result<String> {
        let address = normalize_address(address)?;
        self.require_wave(wave_id)?;
        let id = format!("{USER_DATA_PREFIX}{address}");
        let tx = self.conn.unchecked_transaction()?;
        let added = tx.execute(
            "INSERT OR IGNORE INTO wavelet (wave_id, id, created_at) VALUES (?1, ?2, ?3)",
            params![wave_id, id, now()],
        )?;
        if added == 1 {
            // The owner puts themselves on their own wavelet.
            append_participant(
                &tx,
                &self.domain,
                wave_id,
                &id,
                &address,
                Some(&address),
                now(),
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// The ids of a wave's wavelets: `conv+root` first, then the rest in
    /// alphabetical order.
    pub fn wavelets(&self, wave_id: &str) -> Result<Vec<String>> {
        self.require_wave(wave_id)?;
        let mut query = self
            .conn
            .prepare("SELECT id FROM wavelet WHERE wave_id = ?1 ORDER BY id <> 'conv+root', id")?;
        let rows = query.query_map(params![wave_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
    }

    /// How much has ever been logged in a wave: the last position of each of
    /// its logs, added up. Logs only grow, so two equal answers mean that
    /// nothing in the wave has changed in between.
    pub fn wave_position(&self, wave_id: &str) -> Result<u64> {
        let total: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM((SELECT MAX(c.seq) FROM wavelet_change c
                                  WHERE c.wave_id = w.wave_id AND c.wavelet_id = w.id)), 0)
             FROM wavelet w WHERE w.wave_id = ?1",
            params![wave_id],
            |row| row.get(0),
        )?;
        Ok(seq_from_sql(total))
    }

    /// Inserts a wavelet row. Returns whether it was new.
    fn insert_wavelet(&self, wave_id: &str, id: &str) -> Result<bool> {
        let added = self.conn.execute(
            "INSERT OR IGNORE INTO wavelet (wave_id, id, created_at) VALUES (?1, ?2, ?3)",
            params![wave_id, id, now()],
        )?;
        Ok(added == 1)
    }

    /// Adds a participant to a wavelet, on behalf of `by` if someone asked
    /// for it. Returns whether the address was new.
    ///
    /// The addition is an entry in the wavelet's change log, of kind
    /// [`KIND_ADD_PARTICIPANT`], in the same chain as the document's
    /// changes. The participant list is kept from those entries: this is
    /// the only way onto it.
    pub fn add_participant(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        address: &str,
        by: Option<&str>,
    ) -> Result<bool> {
        let address = normalize_address(address)?;
        let by = by.map(normalize_address).transpose()?;
        self.require_wavelet(wave_id, wavelet_id)?;
        let tx = self.conn.unchecked_transaction()?;
        let known: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM wavelet_participant
                 WHERE wave_id = ?1 AND wavelet_id = ?2 AND address = ?3",
                params![wave_id, wavelet_id, address],
                |row| row.get(0),
            )
            .optional()?;
        if known.is_some() {
            return Ok(false);
        }
        append_participant(
            &tx,
            &self.domain,
            wave_id,
            wavelet_id,
            &address,
            by.as_deref(),
            now(),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// A wavelet's participants, in the order they were added.
    pub fn participants(&self, wave_id: &str, wavelet_id: &str) -> Result<Vec<String>> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let mut query = self.conn.prepare(
            "SELECT address FROM wavelet_participant
             WHERE wave_id = ?1 AND wavelet_id = ?2 ORDER BY seq",
        )?;
        let rows = query.query_map(params![wave_id, wavelet_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
    }

    /// A wavelet's participants as they were when its log stood at position
    /// `seq`, in the order they were added, worked out from the log alone.
    pub fn participants_at(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        seq: u64,
    ) -> Result<Vec<String>> {
        self.require_wavelet(wave_id, wavelet_id)?;
        Ok(participants_from_log(&self.conn, wave_id, wavelet_id, seq)?
            .into_iter()
            .map(|member| member.address)
            .collect())
    }

    /// Removes a participant from a wavelet, on behalf of `by` if someone
    /// asked for it. Returns whether the address was a participant. The
    /// removal is an entry in the wavelet's change log, of kind
    /// [`KIND_REMOVE_PARTICIPANT`].
    pub fn remove_participant(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        address: &str,
        by: Option<&str>,
    ) -> Result<bool> {
        let address = normalize_address(address)?;
        let by = by.map(normalize_address).transpose()?;
        self.require_wavelet(wave_id, wavelet_id)?;
        let tx = self.conn.unchecked_transaction()?;
        let removed = tx.execute(
            "DELETE FROM wavelet_participant
             WHERE wave_id = ?1 AND wavelet_id = ?2 AND address = ?3",
            params![wave_id, wavelet_id, address],
        )?;
        if removed == 0 {
            return Ok(false);
        }
        append_entry(
            &tx,
            wave_id,
            wavelet_id,
            &Entry {
                kind: KIND_REMOVE_PARTICIPANT,
                author: by.as_deref(),
                origin: &self.domain,
                engine: MEMBERSHIP_ENGINE,
                encoding: MEMBERSHIP_ENCODING,
                recorded_at: now(),
                bytes: address.as_bytes(),
            },
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Adds a participant to a wavelet with a role, as one step: there is no
    /// moment, and no failure, that leaves them with more than `role`.
    /// Returns whether the address was new; someone already there keeps the
    /// role they have. In the change log it is the adding of a participant
    /// followed, unless the role is full access, by the setting of a role.
    pub fn add_participant_as(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        address: &str,
        role: Role,
        by: Option<&str>,
    ) -> Result<bool> {
        let address = normalize_address(address)?;
        let by = by.map(normalize_address).transpose()?;
        self.require_wavelet(wave_id, wavelet_id)?;
        let tx = self.conn.unchecked_transaction()?;
        let known: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM wavelet_participant
                 WHERE wave_id = ?1 AND wavelet_id = ?2 AND address = ?3",
                params![wave_id, wavelet_id, address],
                |row| row.get(0),
            )
            .optional()?;
        if known.is_some() {
            return Ok(false);
        }
        append_participant(
            &tx,
            &self.domain,
            wave_id,
            wavelet_id,
            &address,
            by.as_deref(),
            now(),
        )?;
        if role != Role::Full {
            tx.execute(
                "UPDATE wavelet_participant SET role = ?4
                 WHERE wave_id = ?1 AND wavelet_id = ?2 AND address = ?3",
                params![wave_id, wavelet_id, address, role.as_str()],
            )?;
            append_entry(
                &tx,
                wave_id,
                wavelet_id,
                &Entry {
                    kind: KIND_SET_PARTICIPANT_ROLE,
                    author: by.as_deref(),
                    origin: &self.domain,
                    engine: MEMBERSHIP_ENGINE,
                    encoding: MEMBERSHIP_ENCODING,
                    recorded_at: now(),
                    bytes: format!("{} {address}", role.as_str()).as_bytes(),
                },
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Sets a participant's role in a wavelet, on behalf of `by` if someone
    /// asked for it. Returns whether anything changed: nothing does if the
    /// address is not a participant or already has the role. The change is
    /// an entry in the wavelet's change log, of kind
    /// [`KIND_SET_PARTICIPANT_ROLE`].
    pub fn set_participant_role(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        address: &str,
        role: Role,
        by: Option<&str>,
    ) -> Result<bool> {
        let address = normalize_address(address)?;
        let by = by.map(normalize_address).transpose()?;
        self.require_wavelet(wave_id, wavelet_id)?;
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE wavelet_participant SET role = ?4
             WHERE wave_id = ?1 AND wavelet_id = ?2 AND address = ?3 AND role <> ?4",
            params![wave_id, wavelet_id, address, role.as_str()],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        append_entry(
            &tx,
            wave_id,
            wavelet_id,
            &Entry {
                kind: KIND_SET_PARTICIPANT_ROLE,
                author: by.as_deref(),
                origin: &self.domain,
                engine: MEMBERSHIP_ENGINE,
                encoding: MEMBERSHIP_ENCODING,
                recorded_at: now(),
                bytes: format!("{} {address}", role.as_str()).as_bytes(),
            },
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// A participant's role in a wavelet, or `None` if the address is not a
    /// participant. A wave or wavelet that does not exist has none.
    pub fn participant_role(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        address: &str,
    ) -> Result<Option<Role>> {
        let address = normalize_address(address)?;
        let role: Option<String> = self
            .conn
            .query_row(
                "SELECT role FROM wavelet_participant
                 WHERE wave_id = ?1 AND wavelet_id = ?2 AND address = ?3",
                params![wave_id, wavelet_id, address],
                |row| row.get(0),
            )
            .optional()?;
        Ok(role.as_deref().and_then(Role::from_name))
    }

    /// A wavelet's participants with their roles, in the order they were
    /// added.
    pub fn participant_roles(
        &self,
        wave_id: &str,
        wavelet_id: &str,
    ) -> Result<Vec<(String, Role)>> {
        self.require_wavelet(wave_id, wavelet_id)?;
        Ok(read_participants(&self.conn, wave_id, wavelet_id)?
            .into_iter()
            .map(|member| (member.address, member.role))
            .collect())
    }

    /// A wavelet's participants with their roles as they were when its log
    /// stood at position `seq`, worked out from the log alone.
    pub fn participant_roles_at(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        seq: u64,
    ) -> Result<Vec<(String, Role)>> {
        self.require_wavelet(wave_id, wavelet_id)?;
        Ok(participants_from_log(&self.conn, wave_id, wavelet_id, seq)?
            .into_iter()
            .map(|member| (member.address, member.role))
            .collect())
    }

    /// Rebuilds a wavelet's participant list from its log, replacing what
    /// was kept. Returns whether the kept list was already right.
    pub fn rebuild_participants(&self, wave_id: &str, wavelet_id: &str) -> Result<bool> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let tx = self.conn.unchecked_transaction()?;
        let from_log = participants_from_log(&tx, wave_id, wavelet_id, u64::MAX >> 1)?;
        if read_participants(&tx, wave_id, wavelet_id)? == from_log {
            return Ok(true);
        }
        tx.execute(
            "DELETE FROM wavelet_participant WHERE wave_id = ?1 AND wavelet_id = ?2",
            params![wave_id, wavelet_id],
        )?;
        for member in &from_log {
            tx.execute(
                "INSERT INTO wavelet_participant
                     (wave_id, wavelet_id, address, seq, added_at, role)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    wave_id,
                    wavelet_id,
                    member.address,
                    seq_to_sql(member.seq),
                    member.added_at,
                    member.role.as_str()
                ],
            )?;
        }
        tx.commit()?;
        Ok(false)
    }

    /// Whether `address` is a participant of the wavelet. A wave or wavelet
    /// that does not exist has no participants.
    pub fn is_participant(&self, wave_id: &str, wavelet_id: &str, address: &str) -> Result<bool> {
        let address = normalize_address(address)?;
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM wavelet_participant
                 WHERE wave_id = ?1 AND wavelet_id = ?2 AND address = ?3",
                params![wave_id, wavelet_id, address],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Issues a new writer id for `address` in a wavelet and records the
    /// owner. The id is random, positive and below 2^63, and is never issued
    /// twice in the same wavelet. Each session that will change the document
    /// needs one of its own: two writers must never share an id.
    pub fn issue_writer(&self, wave_id: &str, wavelet_id: &str, address: &str) -> Result<u64> {
        let address = normalize_address(address)?;
        self.require_wavelet(wave_id, wavelet_id)?;
        for _ in 0..4 {
            let mut bytes = [0_u8; 8];
            OsRng.fill_bytes(&mut bytes);
            let writer = u64::from_le_bytes(bytes) >> 1;
            if writer == 0 {
                continue;
            }
            let added = self.conn.execute(
                "INSERT OR IGNORE INTO wavelet_writer
                     (wave_id, wavelet_id, writer, address, issued_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![wave_id, wavelet_id, seq_to_sql(writer), address, now()],
            )?;
            if added == 1 {
                return Ok(writer);
            }
        }
        Err(StoreError::Inconsistent(format!(
            "could not find an unused writer id in {wave_id} {wavelet_id}"
        )))
    }

    /// The address a writer id was issued to in a wavelet, if it was issued
    /// here at all.
    pub fn writer_owner(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        writer: u64,
    ) -> Result<Option<String>> {
        let Ok(writer) = i64::try_from(writer) else {
            // Ids at or above 2^63 are never issued.
            return Ok(None);
        };
        let owner = self
            .conn
            .query_row(
                "SELECT address FROM wavelet_writer
                 WHERE wave_id = ?1 AND wavelet_id = ?2 AND writer = ?3",
                params![wave_id, wavelet_id, writer],
                |row| row.get(0),
            )
            .optional()?;
        Ok(owner)
    }

    /// Whether `address` is a participant of any conversation in the wave.
    pub fn takes_part(&self, wave_id: &str, address: &str) -> Result<bool> {
        let address = normalize_address(address)?;
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM wavelet_participant
                 WHERE wave_id = ?1 AND address = ?2 AND wavelet_id LIKE 'conv+%' LIMIT 1",
                params![wave_id, address],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Appends one change to a wavelet's log and returns its position. The
    /// bytes are stored exactly as given. The log can only grow: entries are
    /// never changed or removed, and each is chained by hash to the one
    /// before it.
    pub fn append_change(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        change: &NewChange<'_>,
    ) -> Result<u64> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let author = change.author.map(normalize_address).transpose()?;
        let origin = match change.origin {
            Some(origin) => normalize_domain(origin)?,
            None => self.domain.clone(),
        };
        if change.kind != KIND_UPDATE {
            // Other kinds of entry are written by the operations that keep
            // what they mean in step with the log, such as
            // [`Store::add_participant`].
            return Err(StoreError::InvalidKind(change.kind.to_owned()));
        }
        // Reading the head and adding to it must not be split by another
        // writer.
        let tx = self.conn.unchecked_transaction()?;
        let seq = append_entry(
            &tx,
            wave_id,
            wavelet_id,
            &Entry {
                kind: change.kind,
                author: author.as_deref(),
                origin: &origin,
                engine: change.engine,
                encoding: change.encoding,
                recorded_at: now(),
                bytes: change.bytes,
            },
        )?;
        for item in change.touches {
            tx.execute(
                "INSERT INTO wavelet_item_change (wave_id, wavelet_id, item, author, seq)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (wave_id, wavelet_id, item, author)
                 DO UPDATE SET seq = excluded.seq",
                params![
                    wave_id,
                    wavelet_id,
                    item,
                    author.as_deref().unwrap_or(""),
                    seq_to_sql(seq)
                ],
            )?;
        }
        tx.commit()?;
        Ok(seq)
    }

    /// For each item of a wavelet's document and each author who has
    /// changed it, the log position of that author's last change to it, in
    /// order of item and author.
    pub fn item_changes(&self, wave_id: &str, wavelet_id: &str) -> Result<Vec<ItemChange>> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let mut query = self.conn.prepare(
            "SELECT item, author, seq FROM wavelet_item_change
             WHERE wave_id = ?1 AND wavelet_id = ?2 ORDER BY item, author",
        )?;
        let rows = query.query_map(params![wave_id, wavelet_id], |row| {
            Ok(ItemChange {
                item: row.get(0)?,
                author: row.get(1)?,
                seq: seq_from_sql(row.get(2)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<ItemChange>>>()?)
    }

    /// Replaces what is on record about a wavelet's items with `changes`,
    /// for a caller that has worked it out again from the log.
    pub fn replace_item_changes(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        changes: &[ItemChange],
    ) -> Result<()> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM wavelet_item_change WHERE wave_id = ?1 AND wavelet_id = ?2",
            params![wave_id, wavelet_id],
        )?;
        for change in changes {
            tx.execute(
                "INSERT INTO wavelet_item_change (wave_id, wavelet_id, item, author, seq)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    wave_id,
                    wavelet_id,
                    change.item,
                    change.author,
                    seq_to_sql(change.seq)
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The entries of a wavelet's change log after position `seq`, oldest
    /// first. Pass 0 for the whole log.
    pub fn changes_after(&self, wave_id: &str, wavelet_id: &str, seq: u64) -> Result<Vec<Change>> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let mut query = self.conn.prepare(
            "SELECT seq, kind, author, origin, engine, encoding, recorded_at, bytes,
                    bytes_hash, hash
             FROM wavelet_change
             WHERE wave_id = ?1 AND wavelet_id = ?2 AND seq > ?3 ORDER BY seq",
        )?;
        let rows = query.query_map(params![wave_id, wavelet_id, seq_to_sql(seq)], |row| {
            Ok(Change {
                seq: seq_from_sql(row.get(0)?),
                kind: row.get(1)?,
                author: row.get(2)?,
                origin: row.get(3)?,
                engine: row.get(4)?,
                encoding: row.get(5)?,
                recorded_at: row.get(6)?,
                bytes: row.get(7)?,
                bytes_hash: row.get(8)?,
                hash: row.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<Change>>>()?)
    }

    /// The entries of a wavelet's change log after position `after` up to
    /// and including position `through`, oldest first.
    pub fn changes_between(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        after: u64,
        through: u64,
    ) -> Result<Vec<Change>> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let mut query = self.conn.prepare(
            "SELECT seq, kind, author, origin, engine, encoding, recorded_at, bytes,
                    bytes_hash, hash
             FROM wavelet_change
             WHERE wave_id = ?1 AND wavelet_id = ?2 AND seq > ?3 AND seq <= ?4 ORDER BY seq",
        )?;
        let rows = query.query_map(
            params![wave_id, wavelet_id, seq_to_sql(after), seq_to_sql(through)],
            |row| {
                Ok(Change {
                    seq: seq_from_sql(row.get(0)?),
                    kind: row.get(1)?,
                    author: row.get(2)?,
                    origin: row.get(3)?,
                    engine: row.get(4)?,
                    encoding: row.get(5)?,
                    recorded_at: row.get(6)?,
                    bytes: row.get(7)?,
                    bytes_hash: row.get(8)?,
                    hash: row.get(9)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<Change>>>()?)
    }

    /// Up to `limit` entries of a wavelet's change log after position
    /// `after`, oldest first, as a list of what happened: each entry's
    /// place in the chain, kind, author and time. The content of an update
    /// is not read, so listing a long history does not load its documents;
    /// the content of any other kind of entry, which is short, is given.
    pub fn log_entries(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        after: u64,
        limit: usize,
    ) -> Result<Vec<LogEntry>> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let mut query = self.conn.prepare(
            "SELECT seq, kind, author, recorded_at, hash,
                    CASE WHEN kind = ?5 THEN NULL ELSE bytes END
             FROM wavelet_change
             WHERE wave_id = ?1 AND wavelet_id = ?2 AND seq > ?3 ORDER BY seq LIMIT ?4",
        )?;
        let rows = query.query_map(
            params![
                wave_id,
                wavelet_id,
                seq_to_sql(after),
                i64::try_from(limit).unwrap_or(i64::MAX),
                KIND_UPDATE
            ],
            |row| {
                Ok(LogEntry {
                    seq: seq_from_sql(row.get(0)?),
                    kind: row.get(1)?,
                    author: row.get(2)?,
                    recorded_at: row.get(3)?,
                    hash: row.get(4)?,
                    subject: row.get(5)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<LogEntry>>>()?)
    }

    /// The last position of a wavelet's change log and the hash there.
    pub fn head(&self, wave_id: &str, wavelet_id: &str) -> Result<Head> {
        self.require_wavelet(wave_id, wavelet_id)?;
        read_head(&self.conn, wave_id, wavelet_id)
    }

    /// Checks a wavelet's hash chain from its start, using only what each
    /// entry records about itself and the stored hashes, not the updates'
    /// bytes. Returns the head the chain leads to.
    ///
    /// This finds an entry whose recorded kind, author, origin, engine,
    /// encoding, time or content hash was altered, an entry removed from the
    /// middle, and entries reordered. It cannot find entries removed from
    /// the end: that shows only as a head earlier than one somebody
    /// remembers. It does not read the content: see [`Store::verify_log`].
    pub fn verify_chain(&self, wave_id: &str, wavelet_id: &str) -> Result<Head> {
        Ok(self.verify(wave_id, wavelet_id, false)?.head)
    }

    /// Checks a wavelet's hash chain as [`Store::verify_chain`] does, and
    /// also that each entry's content still matches the hash recorded for
    /// it. Entries whose content has been removed are counted, not failed.
    pub fn verify_log(&self, wave_id: &str, wavelet_id: &str) -> Result<Verified> {
        self.verify(wave_id, wavelet_id, true)
    }

    fn verify(&self, wave_id: &str, wavelet_id: &str, content: bool) -> Result<Verified> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let broken = |seq: u64, reason: &'static str| StoreError::BrokenChain {
            wave: wave_id.to_owned(),
            wavelet: wavelet_id.to_owned(),
            seq,
            reason,
        };
        let columns = if content { "bytes" } else { "NULL" };
        let mut query = self.conn.prepare(&format!(
            "SELECT seq, kind, author, origin, engine, encoding, recorded_at,
                    bytes_hash, hash, bytes IS NULL, {columns}
             FROM wavelet_change
             WHERE wave_id = ?1 AND wavelet_id = ?2 ORDER BY seq"
        ))?;
        let mut rows = query.query(params![wave_id, wavelet_id])?;
        let mut head = Head {
            seq: 0,
            hash: chain_start(wave_id, wavelet_id),
        };
        let mut without_content = 0;
        while let Some(row) = rows.next()? {
            let seq = seq_from_sql(row.get(0)?);
            if seq != head.seq + 1 {
                return Err(broken(head.seq + 1, "the entry is missing"));
            }
            let kind: String = row.get(1)?;
            let author: Option<String> = row.get(2)?;
            let origin: String = row.get(3)?;
            let engine: String = row.get(4)?;
            let bytes_hash: Hash = row.get(7)?;
            let stored: Hash = row.get(8)?;
            let expected = change_hash(
                &head.hash,
                &Link {
                    seq,
                    kind: &kind,
                    author: author.as_deref(),
                    origin: &origin,
                    engine: &engine,
                    encoding: row.get(5)?,
                    recorded_at: row.get(6)?,
                    bytes_hash: &bytes_hash,
                },
            );
            if stored != expected {
                return Err(broken(
                    seq,
                    "its hash does not follow from the entry and the one before",
                ));
            }
            if row.get::<_, bool>(9)? {
                without_content += 1;
            } else if content {
                let bytes: Vec<u8> = row.get(10)?;
                if content_hash(&bytes) != bytes_hash {
                    return Err(broken(seq, "its content does not match its content hash"));
                }
            }
            head = Head { seq, hash: stored };
        }
        Ok(Verified {
            head,
            without_content,
        })
    }

    /// Saves a snapshot of a wavelet's document as it stood at log position
    /// `seq`.
    pub fn save_snapshot(
        &self,
        wave_id: &str,
        wavelet_id: &str,
        seq: u64,
        bytes: &[u8],
    ) -> Result<()> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO wavelet_snapshot (wave_id, wavelet_id, seq, bytes, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![wave_id, wavelet_id, seq_to_sql(seq), bytes, now()],
        )?;
        // Only the newest is ever read. The log, not the snapshots, is the
        // history.
        tx.execute(
            "DELETE FROM wavelet_snapshot WHERE wave_id = ?1 AND wavelet_id = ?2 AND seq < ?3",
            params![wave_id, wavelet_id, seq_to_sql(seq)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The newest snapshot of a wavelet, with the log position it was taken
    /// at.
    pub fn latest_snapshot(&self, wave_id: &str, wavelet_id: &str) -> Result<Option<Snapshot>> {
        self.require_wavelet(wave_id, wavelet_id)?;
        let snapshot = self
            .conn
            .query_row(
                "SELECT seq, bytes FROM wavelet_snapshot
                 WHERE wave_id = ?1 AND wavelet_id = ?2 ORDER BY seq DESC LIMIT 1",
                params![wave_id, wavelet_id],
                |row| {
                    Ok(Snapshot {
                        seq: seq_from_sql(row.get(0)?),
                        bytes: row.get(1)?,
                    })
                },
            )
            .optional()?;
        Ok(snapshot)
    }

    fn require_wave(&self, id: &str) -> Result<()> {
        match self.wave(id)? {
            Some(_) => Ok(()),
            None => Err(StoreError::UnknownWave(id.to_owned())),
        }
    }

    fn require_wavelet(&self, wave_id: &str, wavelet_id: &str) -> Result<()> {
        self.require_wave(wave_id)?;
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM wavelet WHERE wave_id = ?1 AND id = ?2",
                params![wave_id, wavelet_id],
                |row| row.get(0),
            )
            .optional()?;
        match found {
            Some(_) => Ok(()),
            None => Err(StoreError::UnknownWavelet {
                wave: wave_id.to_owned(),
                wavelet: wavelet_id.to_owned(),
            }),
        }
    }
}

/// Log positions are small positive integers; SQLite stores them as `i64`.
fn seq_from_sql(seq: i64) -> u64 {
    u64::try_from(seq).unwrap_or(0)
}

fn seq_to_sql(seq: u64) -> i64 {
    i64::try_from(seq).unwrap_or(i64::MAX)
}

fn wave_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WaveMeta> {
    Ok(WaveMeta {
        id: row.get(0)?,
        title: row.get(1)?,
        creator: row.get(2)?,
        home: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

/// Checks the name of a new local account: the part of its address before
/// the `@`.
///
/// The allowed characters are those valid both in the localpart of a Matrix
/// user id (`a-z 0-9 . _ = - / +`) and in the localpart of an XMPP address,
/// which forbids `/` among others. Participant addresses are not held to
/// this: anyone with an email-style address can take part in a wave.
fn check_account_name(name: &str) -> Result<()> {
    let allowed =
        |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._=-+".contains(&byte);
    if name.is_empty() || name.len() > MAX_ACCOUNT_NAME_BYTES || !name.bytes().all(allowed) {
        return Err(StoreError::InvalidAccountName(name.to_owned()));
    }
    Ok(())
}

/// The random part of an id, as lower-case hexadecimal.
fn random_token() -> String {
    use std::fmt::Write;
    let mut bytes = [0_u8; WAVE_ID_RANDOM_BYTES];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().fold(String::new(), |mut token, byte| {
        let _ = write!(token, "{byte:02x}");
        token
    })
}

/// Trims and lower-cases a server domain and checks that it is a host name:
/// dot-separated labels of letters, digits and hyphens. Names in other
/// scripts are given in their ASCII (punycode) form.
fn normalize_domain(domain: &str) -> Result<String> {
    let normalized = domain.trim().to_ascii_lowercase();
    let label_ok = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    };
    if normalized.is_empty()
        || normalized.len() > MAX_DOMAIN_BYTES
        || !normalized.split('.').all(label_ok)
    {
        return Err(StoreError::InvalidDomain(domain.to_owned()));
    }
    Ok(normalized)
}

/// A log entry to write, with everything settled.
struct Entry<'a> {
    kind: &'a str,
    author: Option<&'a str>,
    origin: &'a str,
    engine: &'a str,
    encoding: u32,
    recorded_at: i64,
    bytes: &'a [u8],
}

/// Writes the next entry of a wavelet's log, chained to the one before, and
/// returns its position. The caller holds the transaction.
fn append_entry(
    conn: &Connection,
    wave_id: &str,
    wavelet_id: &str,
    entry: &Entry<'_>,
) -> Result<u64> {
    let bytes_hash = content_hash(entry.bytes);
    let head = read_head(conn, wave_id, wavelet_id)?;
    let seq = head.seq + 1;
    let hash = change_hash(
        &head.hash,
        &Link {
            seq,
            kind: entry.kind,
            author: entry.author,
            origin: entry.origin,
            engine: entry.engine,
            encoding: entry.encoding,
            recorded_at: entry.recorded_at,
            bytes_hash: &bytes_hash,
        },
    );
    conn.execute(
        "INSERT INTO wavelet_change
             (wave_id, wavelet_id, seq, kind, author, origin, engine, encoding,
              recorded_at, bytes, bytes_hash, hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            wave_id,
            wavelet_id,
            seq_to_sql(seq),
            entry.kind,
            entry.author,
            entry.origin,
            entry.engine,
            entry.encoding,
            entry.recorded_at,
            entry.bytes,
            bytes_hash.as_slice(),
            hash.as_slice(),
        ],
    )?;
    // A change to a conversation is activity in the wave. A change to a
    // participant's own data, such as marking something read, is not.
    if wavelet_id.starts_with(CONVERSATION_PREFIX) {
        conn.execute(
            "UPDATE wave SET updated_at = MAX(updated_at, ?2) WHERE id = ?1",
            params![wave_id, entry.recorded_at],
        )?;
    }
    Ok(seq)
}

/// Writes the log entry that adds `address` to a wavelet, and the row of
/// the participant list that follows from it. The caller holds the
/// transaction and has checked that the address is not a participant.
fn append_participant(
    conn: &Connection,
    domain: &str,
    wave_id: &str,
    wavelet_id: &str,
    address: &str,
    by: Option<&str>,
    at: i64,
) -> Result<u64> {
    let seq = append_entry(
        conn,
        wave_id,
        wavelet_id,
        &Entry {
            kind: KIND_ADD_PARTICIPANT,
            author: by,
            origin: domain,
            engine: MEMBERSHIP_ENGINE,
            encoding: MEMBERSHIP_ENCODING,
            recorded_at: at,
            bytes: address.as_bytes(),
        },
    )?;
    conn.execute(
        "INSERT INTO wavelet_participant (wave_id, wavelet_id, address, seq, added_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![wave_id, wavelet_id, address, seq_to_sql(seq), at],
    )?;
    Ok(seq)
}

/// One participant of a wavelet: who, what they may do, and the position
/// and time of the log entry that added them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    address: String,
    seq: u64,
    added_at: i64,
    role: Role,
}

/// The participants a wavelet is recorded as having now, in the order they
/// were added.
fn read_participants(conn: &Connection, wave_id: &str, wavelet_id: &str) -> Result<Vec<Member>> {
    let mut query = conn.prepare(
        "SELECT address, seq, added_at, role FROM wavelet_participant
         WHERE wave_id = ?1 AND wavelet_id = ?2 ORDER BY seq",
    )?;
    let rows = query.query_map(params![wave_id, wavelet_id], |row| {
        let role: String = row.get(3)?;
        Ok(Member {
            address: row.get(0)?,
            seq: seq_from_sql(row.get(1)?),
            added_at: row.get(2)?,
            // The table allows only these two names.
            role: Role::from_name(&role).unwrap_or(Role::ReadOnly),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The participants a wavelet's log gives it up to and including position
/// `upto`, in the order they were added, read from `conn`: every addition,
/// removal and change of role in the log, taken in order.
fn participants_from_log(
    conn: &Connection,
    wave_id: &str,
    wavelet_id: &str,
    upto: u64,
) -> Result<Vec<Member>> {
    let mut query = conn.prepare(
        "SELECT seq, kind, bytes, recorded_at FROM wavelet_change
         WHERE wave_id = ?1 AND wavelet_id = ?2 AND seq <= ?3 AND kind IN (?4, ?5, ?6)
         ORDER BY seq",
    )?;
    let mut rows = query.query(params![
        wave_id,
        wavelet_id,
        seq_to_sql(upto),
        KIND_ADD_PARTICIPANT,
        KIND_REMOVE_PARTICIPANT,
        KIND_SET_PARTICIPANT_ROLE
    ])?;
    let mut participants: Vec<Member> = Vec::new();
    while let Some(row) = rows.next()? {
        let seq = seq_from_sql(row.get(0)?);
        let kind: String = row.get(1)?;
        let bytes: Option<Vec<u8>> = row.get(2)?;
        let gone = || {
            StoreError::Inconsistent(format!(
                "membership entry {seq} of {wave_id} {wavelet_id} cannot be read"
            ))
        };
        let text = String::from_utf8(bytes.ok_or_else(gone)?).map_err(|_| gone())?;
        if kind == KIND_ADD_PARTICIPANT {
            // An address is added once. A second entry for someone who is
            // there changes nothing.
            if !participants.iter().any(|member| member.address == text) {
                participants.push(Member {
                    address: text,
                    seq,
                    added_at: row.get(3)?,
                    role: Role::Full,
                });
            }
        } else if kind == KIND_REMOVE_PARTICIPANT {
            participants.retain(|member| member.address != text);
        } else {
            let (role, address) = text.split_once(' ').ok_or_else(gone)?;
            let role = Role::from_name(role).ok_or_else(gone)?;
            if let Some(member) = participants
                .iter_mut()
                .find(|member| member.address == address)
            {
                member.role = role;
            }
        }
    }
    Ok(participants)
}

/// The last position of a wavelet's log and its hash, as stored.
fn read_head(conn: &Connection, wave_id: &str, wavelet_id: &str) -> Result<Head> {
    let last: Option<(i64, Hash)> = conn
        .query_row(
            "SELECT seq, hash FROM wavelet_change
             WHERE wave_id = ?1 AND wavelet_id = ?2 ORDER BY seq DESC LIMIT 1",
            params![wave_id, wavelet_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(match last {
        Some((seq, hash)) => Head {
            seq: seq_from_sql(seq),
            hash,
        },
        None => Head {
            seq: 0,
            hash: chain_start(wave_id, wavelet_id),
        },
    })
}

/// The domain a store's file records, if it is new enough to record one.
fn stored_domain(conn: &Connection) -> Result<Option<String>> {
    let recorded: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'server'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if recorded.is_none() {
        return Ok(None);
    }
    Ok(conn
        .query_row("SELECT domain FROM server", [], |row| row.get(0))
        .optional()?)
}

fn read_schema_version(conn: &Connection) -> Result<u32> {
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// Trims and lower-cases an address, and checks it has the shape `local@domain`.
fn normalize_address(address: &str) -> Result<String> {
    let normalized = address.trim().to_lowercase();
    let invalid = || StoreError::InvalidAddress(address.to_owned());
    let (local, domain) = normalized.split_once('@').ok_or_else(invalid)?;
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || normalized.chars().any(char::is_whitespace)
    {
        return Err(invalid());
    }
    Ok(normalized)
}

fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|err| StoreError::PasswordHash(err.to_string()))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use std::path::PathBuf;

    const DOMAIN: &str = "example.org";

    /// A store file in the temporary directory, removed when dropped.
    struct TempStore(PathBuf);

    impl TempStore {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let unique = format!(
                "toskr-store-test-{}-{}-{}.sqlite",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_nanos())
            );
            Self(std::env::temp_dir().join(unique))
        }

        fn open(&self) -> Result<Store> {
            Store::open(&self.0, DOMAIN)
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn store_with_account() -> Store {
        let store = Store::open_in_memory(DOMAIN).unwrap();
        store
            .create_account("ada@example.org", "Ada", "correct horse")
            .unwrap();
        store
    }

    #[test]
    fn schema_version_is_recorded_in_a_new_store() {
        let file = TempStore::new();
        assert_eq!(
            file.open().unwrap().schema_version().unwrap(),
            SCHEMA_VERSION
        );
        // Reopening an existing store keeps the version and the tables.
        assert_eq!(
            file.open().unwrap().schema_version().unwrap(),
            SCHEMA_VERSION
        );
    }

    #[test]
    fn newer_schema_version_is_refused() {
        let file = TempStore::new();
        let store = file.open().unwrap();
        store
            .conn
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(store);

        match file.open() {
            Err(StoreError::NewerSchema { found, supported }) => {
                assert_eq!(found, SCHEMA_VERSION + 1);
                assert_eq!(supported, SCHEMA_VERSION);
            }
            Err(other) => panic!("expected NewerSchema, got {other}"),
            Ok(_) => panic!("a store with a newer schema was opened"),
        }
    }

    #[test]
    fn account_round_trip() {
        let store = Store::open_in_memory(DOMAIN).unwrap();
        let created = store
            .create_account("  Ada@Example.ORG ", " Ada Lovelace ", "correct horse")
            .unwrap();
        assert_eq!(created.address, "ada@example.org");
        assert_eq!(created.display_name, "Ada Lovelace");

        let found = store.account("ADA@example.org").unwrap();
        assert_eq!(found, Some(created));
        assert_eq!(store.account("nobody@example.org").unwrap(), None);
    }

    #[test]
    fn account_round_trip_stores_the_password_only_as_a_hash() {
        let store = store_with_account();
        let stored: String = store
            .conn
            .query_row("SELECT password_hash FROM account", [], |row| row.get(0))
            .unwrap();
        assert!(
            stored.starts_with("$argon2id$"),
            "unexpected hash: {stored}"
        );
        assert!(!stored.contains("correct horse"));

        assert!(
            store
                .verify_password("ada@example.org", "correct horse")
                .unwrap()
        );
        assert!(!store.verify_password("ada@example.org", "wrong").unwrap());
        assert!(
            !store
                .verify_password("nobody@example.org", "correct horse")
                .unwrap()
        );
    }

    #[test]
    fn account_round_trip_refuses_duplicates_and_bad_addresses() {
        let store = store_with_account();
        assert!(matches!(
            store.create_account("ADA@example.org", "Other", "x"),
            Err(StoreError::AccountExists(_))
        ));
        for bad in [
            "",
            "ada",
            "@example.org",
            "ada@",
            "a@b@c",
            "a da@example.org",
        ] {
            assert!(
                matches!(
                    store.create_account(bad, "Bad", "x"),
                    Err(StoreError::InvalidAddress(_))
                ),
                "accepted {bad:?}"
            );
        }
    }

    #[test]
    fn wave_metadata_round_trip_survives_reopening() {
        let file = TempStore::new();
        let created = {
            let store = file.open().unwrap();
            store
                .create_account("ada@example.org", "Ada", "correct horse")
                .unwrap();
            let wave = store.create_wave("Trip plan", "Ada@example.org").unwrap();
            assert_eq!(wave.creator, "ada@example.org");
            assert_eq!(wave.home, DOMAIN);
            assert_eq!(wave.created_at, wave.updated_at);
            wave
        };

        let store = file.open().unwrap();
        assert_eq!(store.wave(&created.id).unwrap(), Some(created.clone()));
        assert_eq!(store.wave("example.org/w+none").unwrap(), None);

        let renamed = store
            .set_wave_title(&created.id, "Trip plan, final")
            .unwrap();
        assert_eq!(renamed.title, "Trip plan, final");
        assert!(renamed.updated_at >= created.updated_at);
        assert_eq!(renamed.created_at, created.created_at);
    }

    #[test]
    fn schema_version_one_is_migrated_and_keeps_its_data() {
        let file = TempStore::new();
        {
            let conn = Connection::open(&file.0).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute(
                "INSERT INTO account VALUES ('ada@example.org', 'Ada', 'x', 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO wave VALUES ('w+1', 'Old', 'ada@example.org', 1, 1)",
                [],
            )
            .unwrap();
        }
        let store = file.open().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(store.wave("example.org/w+1").unwrap().unwrap().title, "Old");
        assert!(
            store
                .add_participant("example.org/w+1", ROOT_WAVELET, "ada@example.org", None)
                .unwrap()
        );
    }

    #[test]
    fn schema_version_two_is_migrated_and_keeps_its_data() {
        let file = TempStore::new();
        {
            let conn = Connection::open(&file.0).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(SCHEMA_V2).unwrap();
            conn.execute_batch(
                "INSERT INTO account VALUES ('ada@example.org', 'Ada', 'x', 1);
                 INSERT INTO wave VALUES ('w+1', 'Old', 'ada@example.org', 1, 2);
                 INSERT INTO wave_participant VALUES ('w+1', 'ada@example.org', 1);
                 INSERT INTO wave_participant VALUES ('w+1', 'bob@elsewhere.example', 2);
                 INSERT INTO wave_change VALUES ('w+1', 1, x'6f6e65', 'ada@example.org', 1);
                 INSERT INTO wave_change VALUES ('w+1', 2, x'74776f', NULL, 2);
                 INSERT INTO wave_snapshot VALUES ('w+1', 1, x'736e6170', 1);",
            )
            .unwrap();
        }
        let store = file.open().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(store.domain(), DOMAIN);

        // The old id now carries the server's domain, and everything that
        // belonged to the wave is found under it.
        assert_eq!(store.wave("w+1").unwrap(), None);
        let id = "example.org/w+1";
        let wave = store.wave(id).unwrap().unwrap();
        assert_eq!((wave.title.as_str(), wave.home.as_str()), ("Old", DOMAIN));
        assert_eq!((wave.created_at, wave.updated_at), (1, 2));
        assert_eq!(
            store.participants(id, ROOT_WAVELET).unwrap(),
            ["ada@example.org", "bob@elsewhere.example"]
        );
        // The log now also holds the adding of each participant, placed by
        // when it happened: Ada, the first change, Bob, the second change.
        let changes = store.changes_after(id, ROOT_WAVELET, 0).unwrap();
        assert_eq!(
            changes
                .iter()
                .map(|change| (change.kind.as_str(), change.bytes.as_deref().unwrap()))
                .collect::<Vec<_>>(),
            [
                (KIND_ADD_PARTICIPANT, b"ada@example.org".as_slice()),
                (KIND_UPDATE, b"one"),
                (KIND_ADD_PARTICIPANT, b"bob@elsewhere.example"),
                (KIND_UPDATE, b"two"),
            ]
        );
        store.verify_log(id, ROOT_WAVELET).unwrap();
        // Positions moved, so the old snapshot was dropped.
        assert_eq!(store.latest_snapshot(id, ROOT_WAVELET).unwrap(), None);

        // The log is still append-only and still grows from where it was.
        assert!(
            store
                .conn
                .execute("DELETE FROM wavelet_change", [])
                .is_err()
        );
        assert_eq!(
            store
                .append_change(id, ROOT_WAVELET, &update(b"three", None))
                .unwrap(),
            5
        );
        drop(store);
        assert_eq!(
            file.open().unwrap().schema_version().unwrap(),
            SCHEMA_VERSION
        );
    }

    #[test]
    fn a_mistyped_domain_changes_nothing_in_an_older_store() {
        // A store as schema version 3 left it, which is when the domain
        // was first recorded.
        let file = TempStore::new();
        {
            let conn = Connection::open(&file.0).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(SCHEMA_V2).unwrap();
            migrate_to_v3(&conn, "example.org").unwrap();
            assert_eq!(read_schema_version(&conn).unwrap(), 3);
        }
        let before = std::fs::read(&file.0).unwrap();
        match Store::open(&file.0, "exmaple.org") {
            Err(StoreError::DomainMismatch { stored, given }) => {
                assert_eq!(
                    (stored.as_str(), given.as_str()),
                    ("example.org", "exmaple.org")
                );
            }
            Err(other) => panic!("expected DomainMismatch, got {other}"),
            Ok(_) => panic!("a store was opened under another server's domain"),
        }
        // Nothing was brought up to date under the wrong name.
        assert_eq!(std::fs::read(&file.0).unwrap(), before);
        // Under the right one it is.
        let store = Store::open(&file.0, "example.org").unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    }

    #[test]
    fn server_domain_is_recorded_once_and_another_is_refused() {
        let file = TempStore::new();
        assert_eq!(
            Store::open(&file.0, " Example.ORG ").unwrap().domain(),
            "example.org"
        );
        // The same domain opens the store again, however it is written.
        assert_eq!(
            Store::open(&file.0, "EXAMPLE.org").unwrap().domain(),
            "example.org"
        );
        match Store::open(&file.0, "other.example") {
            Err(StoreError::DomainMismatch { stored, given }) => {
                assert_eq!(stored, "example.org");
                assert_eq!(given, "other.example");
            }
            Err(other) => panic!("expected DomainMismatch, got {other}"),
            Ok(_) => panic!("a store was opened under another server's domain"),
        }
    }

    #[test]
    fn server_domain_must_be_a_host_name() {
        for bad in [
            "",
            " ",
            "exa mple.org",
            "example..org",
            ".example.org",
            "-example.org",
            "example-.org",
            "exämple.org",
            "example.org/path",
            "user@example.org",
        ] {
            assert!(
                matches!(
                    Store::open_in_memory(bad),
                    Err(StoreError::InvalidDomain(_))
                ),
                "accepted {bad:?}"
            );
        }
        let longest = format!("{}.example", "a".repeat(63));
        assert!(Store::open_in_memory(&longest).is_ok());
        let too_long = ["a".repeat(60), "b".repeat(60)].join(".");
        assert!(matches!(
            Store::open_in_memory(&too_long),
            Err(StoreError::InvalidDomain(_))
        ));
        assert!(Store::open_in_memory("localhost").is_ok());
    }

    #[test]
    fn wave_id_is_generated_in_waves_form() {
        let store = store_with_account();
        let first = store.create_wave("One", "ada@example.org").unwrap();
        let second = store.create_wave("Two", "ada@example.org").unwrap();
        assert_ne!(first.id, second.id);
        for wave in [&first, &second] {
            let random = wave
                .id
                .strip_prefix("example.org/w+")
                .unwrap_or_else(|| panic!("unexpected id {}", wave.id));
            assert_eq!(random.len(), 20);
            assert!(random.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }

        // The creator need not have an account here.
        let remote = store.create_wave("Three", "zed@elsewhere.example").unwrap();
        assert_eq!(remote.creator, "zed@elsewhere.example");
        assert!(matches!(
            store.create_wave("Four", "not an address"),
            Err(StoreError::InvalidAddress(_))
        ));
    }

    #[test]
    fn wave_id_fits_the_limit_under_the_longest_domain() {
        let labels = ["a".repeat(63), "b".repeat(32)];
        let domain = labels.join(".");
        assert_eq!(domain.len(), MAX_DOMAIN_BYTES);
        let store = Store::open_in_memory(&domain).unwrap();
        let wave = store.create_wave("Long", "ada@example.org").unwrap();
        assert!(
            wave.id.len() <= MAX_WAVE_ID_BYTES,
            "{} bytes",
            wave.id.len()
        );
        assert_eq!(wave.home, domain);
    }

    #[test]
    fn waves_of_lists_only_a_participants_waves() {
        let store = store_with_account();
        let one = store.create_wave("One", "ada@example.org").unwrap();
        let two = store.create_wave("Two", "ada@example.org").unwrap();
        store
            .add_participant(&one.id, ROOT_WAVELET, "ada@example.org", None)
            .unwrap();
        store
            .add_participant(&two.id, ROOT_WAVELET, "bob@example.org", None)
            .unwrap();
        store
            .add_participant(&two.id, ROOT_WAVELET, "ada@example.org", None)
            .unwrap();

        let mut mine: Vec<String> = store
            .waves_of("Ada@example.org")
            .unwrap()
            .into_iter()
            .map(|wave| wave.id)
            .collect();
        mine.sort();
        let mut both = vec![one.id.clone(), two.id.clone()];
        both.sort();
        assert_eq!(mine, both);
        let bobs = store.waves_of("bob@example.org").unwrap();
        assert_eq!(bobs.len(), 1);
        assert_eq!(bobs[0].id, two.id);
        assert!(store.waves_of("eve@example.org").unwrap().is_empty());
    }

    /// An update to log, made on this server by a made-up engine.
    fn update<'a>(bytes: &'a [u8], author: Option<&'a str>) -> NewChange<'a> {
        NewChange {
            kind: KIND_UPDATE,
            author,
            origin: None,
            engine: "test",
            encoding: 3,
            bytes,
            touches: &[],
        }
    }

    fn store_with_wave() -> (Store, String) {
        let store = store_with_account();
        let wave = store.create_wave("Trip plan", "ada@example.org").unwrap();
        (store, wave.id)
    }

    #[test]
    fn participants_are_listed_in_the_order_added() {
        let (store, w) = store_with_wave();
        assert!(
            store
                .add_participant(&w, ROOT_WAVELET, "Zed@Example.org", None)
                .unwrap()
        );
        assert!(
            store
                .add_participant(&w, ROOT_WAVELET, "ada@example.org", None)
                .unwrap()
        );
        assert!(
            !store
                .add_participant(&w, ROOT_WAVELET, "zed@example.org", None)
                .unwrap()
        );
        assert_eq!(
            store.participants(&w, ROOT_WAVELET).unwrap(),
            ["zed@example.org", "ada@example.org"]
        );
        assert!(
            store
                .is_participant(&w, ROOT_WAVELET, "ZED@example.org")
                .unwrap()
        );
        assert!(
            !store
                .is_participant(&w, ROOT_WAVELET, "eve@example.org")
                .unwrap()
        );
        assert!(matches!(
            store.add_participant("example.org/w+none", ROOT_WAVELET, "ada@example.org", None),
            Err(StoreError::UnknownWave(_))
        ));
    }

    #[test]
    fn change_log_is_ordered_and_append_only() {
        let (store, w) = store_with_wave();
        assert_eq!(
            store
                .append_change(&w, ROOT_WAVELET, &update(b"one", None))
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .append_change(&w, ROOT_WAVELET, &update(b"two", Some("Ada@example.org")))
                .unwrap(),
            2
        );
        let all = store.changes_after(&w, ROOT_WAVELET, 0).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0].seq, all[0].bytes.as_deref().unwrap()),
            (1, b"one".as_slice())
        );
        assert_eq!(
            store.changes_after(&w, ROOT_WAVELET, 1).unwrap(),
            [all[1].clone()]
        );
        assert!(store.changes_after(&w, ROOT_WAVELET, 2).unwrap().is_empty());

        // The database itself refuses to rewrite history.
        assert!(
            store
                .conn
                .execute("UPDATE wavelet_change SET bytes = x'00'", [])
                .is_err()
        );
        assert!(
            store
                .conn
                .execute("DELETE FROM wavelet_change", [])
                .is_err()
        );
        assert_eq!(store.changes_after(&w, ROOT_WAVELET, 0).unwrap(), all);
        assert!(matches!(
            store.append_change("example.org/w+none", ROOT_WAVELET, &update(b"x", None)),
            Err(StoreError::UnknownWave(_))
        ));
    }

    #[test]
    fn snapshot_latest_is_returned() {
        let (store, w) = store_with_wave();
        assert_eq!(store.latest_snapshot(&w, ROOT_WAVELET).unwrap(), None);
        store.save_snapshot(&w, ROOT_WAVELET, 2, b"at two").unwrap();
        store
            .save_snapshot(&w, ROOT_WAVELET, 5, b"at five")
            .unwrap();
        let latest = store.latest_snapshot(&w, ROOT_WAVELET).unwrap().unwrap();
        assert_eq!(
            (latest.seq, latest.bytes.as_slice()),
            (5, b"at five".as_slice())
        );
    }

    #[test]
    fn wave_metadata_round_trip_refuses_unknown_waves() {
        let store = store_with_account();
        assert!(matches!(
            store.set_wave_title("example.org/w+none", "Missing"),
            Err(StoreError::UnknownWave(_))
        ));
    }

    #[test]
    fn wavelet_ids_follow_waves_forms() {
        let (store, w) = store_with_wave();
        // A new wave has its main conversation and nothing else.
        assert_eq!(store.wavelets(&w).unwrap(), [ROOT_WAVELET]);

        let first = store.create_conversation_wavelet(&w).unwrap();
        let second = store.create_conversation_wavelet(&w).unwrap();
        assert_ne!(first, second);
        for id in [&first, &second] {
            let random = id
                .strip_prefix("conv+")
                .unwrap_or_else(|| panic!("unexpected id {id}"));
            assert_eq!(random.len(), 20);
            assert!(random.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }

        // A participant's own wavelet is named after them, is made once, and
        // has them as its only participant.
        let own = store.user_data_wavelet(&w, " Ada@Example.org ").unwrap();
        assert_eq!(own, "user+ada@example.org");
        assert_eq!(store.user_data_wavelet(&w, "ada@example.org").unwrap(), own);
        assert_eq!(store.participants(&w, &own).unwrap(), ["ada@example.org"]);

        let mut expected = vec![first, second, own];
        expected.sort();
        expected.insert(0, ROOT_WAVELET.to_owned());
        assert_eq!(store.wavelets(&w).unwrap(), expected);

        assert!(matches!(
            store.create_conversation_wavelet("example.org/w+none"),
            Err(StoreError::UnknownWave(_))
        ));
        assert!(matches!(
            store.user_data_wavelet(&w, "not an address"),
            Err(StoreError::InvalidAddress(_))
        ));
    }

    #[test]
    fn wavelet_tables_keep_each_wavelets_data_apart() {
        let (store, w) = store_with_wave();
        let private = store.create_conversation_wavelet(&w).unwrap();

        // Participants.
        store
            .add_participant(&w, ROOT_WAVELET, "ada@example.org", None)
            .unwrap();
        store
            .add_participant(&w, ROOT_WAVELET, "bob@example.org", None)
            .unwrap();
        store
            .add_participant(&w, &private, "ada@example.org", None)
            .unwrap();
        assert_eq!(
            store.participants(&w, ROOT_WAVELET).unwrap(),
            ["ada@example.org", "bob@example.org"]
        );
        assert_eq!(
            store.participants(&w, &private).unwrap(),
            ["ada@example.org"]
        );
        assert!(
            store
                .is_participant(&w, ROOT_WAVELET, "bob@example.org")
                .unwrap()
        );
        assert!(
            !store
                .is_participant(&w, &private, "bob@example.org")
                .unwrap()
        );

        // Change logs: each wavelet counts its own positions, which start
        // with the adding of its participants.
        assert_eq!(
            store
                .append_change(&w, ROOT_WAVELET, &update(b"root one", None))
                .unwrap(),
            3
        );
        assert_eq!(
            store
                .append_change(&w, ROOT_WAVELET, &update(b"root two", None))
                .unwrap(),
            4
        );
        assert_eq!(
            store
                .append_change(&w, &private, &update(b"private one", None))
                .unwrap(),
            2
        );
        let root_log = store.changes_after(&w, ROOT_WAVELET, 0).unwrap();
        let private_log = store.changes_after(&w, &private, 0).unwrap();
        assert_eq!(root_log.len(), 4);
        assert_eq!(private_log.len(), 2);
        assert_eq!(
            private_log[1].bytes.as_deref(),
            Some(b"private one".as_slice())
        );

        // Snapshots.
        store
            .save_snapshot(&w, &private, 1, b"private snap")
            .unwrap();
        assert_eq!(store.latest_snapshot(&w, ROOT_WAVELET).unwrap(), None);
        assert_eq!(
            store.latest_snapshot(&w, &private).unwrap().unwrap().bytes,
            b"private snap"
        );

        // A wavelet that does not exist is an error to write to and has no
        // participants.
        assert!(matches!(
            store.append_change(&w, "conv+none", &update(b"x", None)),
            Err(StoreError::UnknownWavelet { .. })
        ));
        assert!(matches!(
            store.participants(&w, "conv+none"),
            Err(StoreError::UnknownWavelet { .. })
        ));
        assert!(
            !store
                .is_participant(&w, "conv+none", "ada@example.org")
                .unwrap()
        );

        // The wave is listed for those in any of its conversations.
        assert_eq!(store.waves_of("bob@example.org").unwrap().len(), 1);
        assert!(store.takes_part(&w, "Bob@example.org").unwrap());
        assert!(!store.takes_part(&w, "eve@example.org").unwrap());
        assert!(
            !store
                .takes_part("example.org/w+none", "bob@example.org")
                .unwrap()
        );
    }

    #[test]
    fn wavelet_tables_do_not_count_own_data_as_wave_activity() {
        let (store, w) = store_with_wave();
        let own = store.user_data_wavelet(&w, "ada@example.org").unwrap();
        store
            .conn
            .execute("UPDATE wave SET updated_at = 0", [])
            .unwrap();

        store
            .append_change(&w, &own, &update(b"read state", None))
            .unwrap();
        assert_eq!(store.wave(&w).unwrap().unwrap().updated_at, 0);
        // Having only a wavelet of one's own does not put a wave in one's list.
        assert!(store.waves_of("ada@example.org").unwrap().is_empty());
        assert!(!store.takes_part(&w, "ada@example.org").unwrap());

        store
            .append_change(&w, ROOT_WAVELET, &update(b"a blip", None))
            .unwrap();
        assert!(store.wave(&w).unwrap().unwrap().updated_at > 0);
    }

    #[test]
    fn wavelet_migration_moves_a_waves_data_to_its_root_wavelet() {
        let file = TempStore::new();
        {
            // A version-three store with two waves.
            let conn = Connection::open(&file.0).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(SCHEMA_V2).unwrap();
            migrate_to_v3(&conn, DOMAIN).unwrap();
            conn.execute_batch(
                "INSERT INTO wave VALUES ('example.org/w+aa', 'One', 'ada@example.org', 'example.org', 1, 2);
                 INSERT INTO wave VALUES ('example.org/w+bb', 'Two', 'bob@example.org', 'example.org', 3, 4);
                 INSERT INTO wave_participant VALUES ('example.org/w+aa', 'zed@example.org', 1);
                 INSERT INTO wave_participant VALUES ('example.org/w+aa', 'ada@example.org', 1);
                 INSERT INTO wave_participant VALUES ('example.org/w+bb', 'bob@example.org', 3);
                 INSERT INTO wave_change VALUES ('example.org/w+aa', 1, x'6f6e65', 'ada@example.org', 1);
                 INSERT INTO wave_change VALUES ('example.org/w+aa', 2, x'74776f', NULL, 2);
                 INSERT INTO wave_change VALUES ('example.org/w+bb', 1, x'62', 'bob@example.org', 3);
                 INSERT INTO wave_snapshot VALUES ('example.org/w+aa', 1, x'736e6170', 1);",
            )
            .unwrap();
        }
        let store = file.open().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);

        let (one, two) = ("example.org/w+aa", "example.org/w+bb");
        assert_eq!(store.wavelets(one).unwrap(), [ROOT_WAVELET]);
        assert_eq!(store.wavelets(two).unwrap(), [ROOT_WAVELET]);
        // Participants keep the order they were added in.
        assert_eq!(
            store.participants(one, ROOT_WAVELET).unwrap(),
            ["zed@example.org", "ada@example.org"]
        );
        assert_eq!(
            store.participants(two, ROOT_WAVELET).unwrap(),
            ["bob@example.org"]
        );
        // The changes follow the adding of the two participants.
        let log = store.changes_after(one, ROOT_WAVELET, 0).unwrap();
        assert_eq!(
            log.iter()
                .filter(|change| change.kind == KIND_UPDATE)
                .map(|change| (change.seq, change.bytes.as_deref().unwrap()))
                .collect::<Vec<_>>(),
            [(3, b"one".as_slice()), (4, b"two".as_slice())]
        );
        assert_eq!(store.changes_after(two, ROOT_WAVELET, 0).unwrap().len(), 2);
        // Positions moved, so the old snapshot was dropped.
        assert_eq!(store.latest_snapshot(one, ROOT_WAVELET).unwrap(), None);
        assert_eq!(store.latest_snapshot(two, ROOT_WAVELET).unwrap(), None);

        // The old tables are gone, the log grows from where it was and is
        // still append-only.
        let old_tables: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE name IN ('wave_participant', 'wave_change', 'wave_snapshot')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_tables, 0);
        assert_eq!(
            store
                .append_change(one, ROOT_WAVELET, &update(b"three", None))
                .unwrap(),
            5
        );
        assert!(
            store
                .conn
                .execute("DELETE FROM wavelet_change", [])
                .is_err()
        );
        assert!(
            store
                .conn
                .execute("UPDATE wavelet_change SET seq = 9", [])
                .is_err()
        );
        assert_eq!(store.waves_of("zed@example.org").unwrap().len(), 1);
    }

    #[test]
    fn account_name_rules_fit_matrix_and_xmpp() {
        let store = Store::open_in_memory(DOMAIN).unwrap();
        // Accepted: lower-case letters, digits and . _ = - +
        for name in [
            "ada",
            "a",
            "ada.lovelace",
            "ada_lovelace",
            "ada-l",
            "ada+waves",
            "a=b",
            "42",
            "x".repeat(MAX_ACCOUNT_NAME_BYTES).as_str(),
        ] {
            let address = format!("{name}@{DOMAIN}");
            assert!(
                store.create_account(&address, "Someone", "pw").is_ok(),
                "refused {name:?}"
            );
        }
        // Upper case is folded to lower case, as everywhere else.
        assert_eq!(
            store
                .create_account("Grace@Example.ORG", "Grace", "pw")
                .unwrap()
                .address,
            "grace@example.org"
        );

        // Refused: characters outside the set. The slash is valid in Matrix
        // but not in XMPP; the rest are valid in neither or only in email.
        for name in [
            "ada/admin",
            "o'brien",
            "ada&bob",
            "ada:1",
            "a<b",
            "a>b",
            "a\"b",
            "ada!",
            "ada#1",
            "ada%20",
            "ada~",
            "ada,b",
            "(ada)",
            "üser",
            "ada\u{200b}",
            "x".repeat(MAX_ACCOUNT_NAME_BYTES + 1).as_str(),
        ] {
            let address = format!("{name}@{DOMAIN}");
            assert!(
                matches!(
                    store.create_account(&address, "Someone", "pw"),
                    Err(StoreError::InvalidAccountName(_))
                ),
                "accepted {name:?}"
            );
        }
    }

    #[test]
    fn local_account_is_on_this_servers_domain_and_marked_local() {
        let store = Store::open_in_memory(DOMAIN).unwrap();
        let ada = store
            .create_account("ada@example.org", "Ada", "pw")
            .unwrap();
        assert!(ada.local);
        assert!(store.account("ada@example.org").unwrap().unwrap().local);

        // An account cannot be made for an address on another server.
        match store.create_account("zed@elsewhere.example", "Zed", "pw") {
            Err(StoreError::NotThisServer { address, domain }) => {
                assert_eq!(address, "zed@elsewhere.example");
                assert_eq!(domain, DOMAIN);
            }
            other => panic!("expected NotThisServer, got {:?}", other.map(|a| a.address)),
        }
        assert_eq!(store.account("zed@elsewhere.example").unwrap(), None);
    }

    #[test]
    fn local_account_flag_is_set_when_an_older_store_migrates() {
        let file = TempStore::new();
        {
            let conn = Connection::open(&file.0).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(SCHEMA_V2).unwrap();
            migrate_to_v3(&conn, DOMAIN).unwrap();
            conn.execute_batch(SCHEMA_V4).unwrap();
            conn.execute_batch(
                "INSERT INTO account VALUES ('ada@example.org', 'Ada', 'x', 1);
                 INSERT INTO account VALUES ('zed@elsewhere.example', 'Zed', 'x', 1);
                 INSERT INTO account VALUES ('o''brien@example.org', 'Pat', 'x', 1);",
            )
            .unwrap();
        }
        let store = file.open().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert!(store.account("ada@example.org").unwrap().unwrap().local);
        assert!(
            !store
                .account("zed@elsewhere.example")
                .unwrap()
                .unwrap()
                .local
        );
        // An older account whose name would now be refused is kept as it is.
        let kept = store.account("o'brien@example.org").unwrap().unwrap();
        assert!(kept.local);
        assert_eq!(kept.display_name, "Pat");
    }

    #[test]
    fn participant_address_need_not_be_a_valid_account_name() {
        let (store, w) = store_with_wave();
        // Valid as email, not as an account name here: these people can
        // still take part in a wave.
        for address in [
            "o'brien@elsewhere.example",
            "first/last@elsewhere.example",
            "sales&support@elsewhere.example",
            "üser@elsewhere.example",
            "Mixed.Case+tag@Elsewhere.Example",
        ] {
            assert!(
                store
                    .add_participant(&w, ROOT_WAVELET, address, None)
                    .unwrap(),
                "refused {address:?}"
            );
            assert!(store.is_participant(&w, ROOT_WAVELET, address).unwrap());
            assert!(store.takes_part(&w, address).unwrap());
        }
        assert_eq!(store.participants(&w, ROOT_WAVELET).unwrap().len(), 5);
        assert!(
            store
                .participants(&w, ROOT_WAVELET)
                .unwrap()
                .contains(&"mixed.case+tag@elsewhere.example".to_owned())
        );
        // Each gets a wavelet of their own under their address as given.
        assert_eq!(
            store
                .user_data_wavelet(&w, "o'brien@elsewhere.example")
                .unwrap(),
            "user+o'brien@elsewhere.example"
        );
        // What is not an address at all is still refused.
        assert!(matches!(
            store.add_participant(&w, ROOT_WAVELET, "not an address", None),
            Err(StoreError::InvalidAddress(_))
        ));
    }

    #[test]
    fn writer_ids_are_issued_once_and_remember_their_owner() {
        let (store, w) = store_with_wave();
        let private = store.create_conversation_wavelet(&w).unwrap();
        let ada = store
            .issue_writer(&w, ROOT_WAVELET, " Ada@Example.org ")
            .unwrap();
        let ada_again = store
            .issue_writer(&w, ROOT_WAVELET, "ada@example.org")
            .unwrap();
        let bob = store
            .issue_writer(&w, ROOT_WAVELET, "bob@example.org")
            .unwrap();
        // A new id every time, even for the same person, and always in range.
        assert_ne!(ada, ada_again);
        assert_ne!(ada, bob);
        for writer in [ada, ada_again, bob] {
            assert!(writer > 0 && writer < 1 << 63, "{writer}");
        }

        let owner = |wavelet: &str, writer| store.writer_owner(&w, wavelet, writer).unwrap();
        assert_eq!(owner(ROOT_WAVELET, ada).as_deref(), Some("ada@example.org"));
        assert_eq!(
            owner(ROOT_WAVELET, ada_again).as_deref(),
            Some("ada@example.org")
        );
        assert_eq!(owner(ROOT_WAVELET, bob).as_deref(), Some("bob@example.org"));
        // An id belongs to the wavelet it was issued in, and an id never
        // issued has no owner.
        assert_eq!(owner(&private, ada), None);
        assert_eq!(owner(ROOT_WAVELET, ada ^ 1), None);
        assert_eq!(owner(ROOT_WAVELET, u64::MAX), None);

        assert!(matches!(
            store.issue_writer(&w, "conv+none", "ada@example.org"),
            Err(StoreError::UnknownWavelet { .. })
        ));
    }

    #[test]
    fn change_origin_is_recorded_with_engine_and_encoding() {
        let (store, w) = store_with_wave();
        let before = now();
        store
            .append_change(&w, ROOT_WAVELET, &update(b"one", Some(" Ada@Example.org ")))
            .unwrap();
        store
            .append_change(
                &w,
                ROOT_WAVELET,
                &NewChange {
                    kind: KIND_UPDATE,
                    author: Some("zed@elsewhere.example"),
                    origin: Some("Elsewhere.Example"),
                    engine: "loro",
                    encoding: 1,
                    bytes: b"two",
                    touches: &[],
                },
            )
            .unwrap();
        store
            .append_change(&w, ROOT_WAVELET, &update(b"three", None))
            .unwrap();

        let log = store.changes_after(&w, ROOT_WAVELET, 0).unwrap();
        let facts: Vec<_> = log
            .iter()
            .map(|change| {
                (
                    change.seq,
                    change.kind.as_str(),
                    change.author.as_deref(),
                    change.origin.as_str(),
                    change.engine.as_str(),
                    change.encoding,
                    change.bytes.as_deref().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            facts,
            [
                (
                    1,
                    "update",
                    Some("ada@example.org"),
                    DOMAIN,
                    "test",
                    3,
                    b"one".as_slice()
                ),
                (
                    2,
                    "update",
                    Some("zed@elsewhere.example"),
                    "elsewhere.example",
                    "loro",
                    1,
                    b"two".as_slice()
                ),
                (3, "update", None, DOMAIN, "test", 3, b"three".as_slice()),
            ]
        );
        for change in &log {
            assert!((before..=now()).contains(&change.recorded_at));
            assert_eq!(
                change.bytes_hash,
                content_hash(change.bytes.as_deref().unwrap())
            );
        }
        // A place is kept for the origin's signature, empty for now.
        let signatures: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM wavelet_change WHERE signature IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(signatures, 3);
        // An origin that is not a domain is refused.
        assert!(matches!(
            store.append_change(
                &w,
                ROOT_WAVELET,
                &NewChange {
                    origin: Some("not a domain"),
                    ..update(b"four", None)
                }
            ),
            Err(StoreError::InvalidDomain(_))
        ));
    }

    #[test]
    fn change_origin_survives_migration_from_an_older_store() {
        let file = TempStore::new();
        {
            let conn = Connection::open(&file.0).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(SCHEMA_V2).unwrap();
            migrate_to_v3(&conn, DOMAIN).unwrap();
            conn.execute_batch(SCHEMA_V4).unwrap();
            migrate_to_v5(&conn, DOMAIN).unwrap();
            conn.execute_batch(SCHEMA_V6).unwrap();
            conn.execute_batch(
                "INSERT INTO wave (id, title, creator, home, created_at, updated_at)
                     VALUES ('example.org/w+old', 'Old', 'ada@example.org', 'example.org', 5, 5);
                 INSERT INTO wavelet VALUES ('example.org/w+old', 'conv+root', 5);
                 INSERT INTO wavelet VALUES ('example.org/w+old', 'conv+side', 6);
                 INSERT INTO wavelet_change VALUES
                     ('example.org/w+old', 'conv+root', 1, x'01', 'ada@example.org', 10),
                     ('example.org/w+old', 'conv+root', 2, x'0202', NULL, 20),
                     ('example.org/w+old', 'conv+side', 1, x'03', 'bob@example.org', 30);",
            )
            .unwrap();
        }
        let store = file.open().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let w = "example.org/w+old";

        let root = store.changes_after(w, ROOT_WAVELET, 0).unwrap();
        let side = store.changes_after(w, "conv+side", 0).unwrap();
        let facts = |change: &Change| {
            (
                change.seq,
                change.kind.clone(),
                change.author.clone(),
                change.origin.clone(),
                change.engine.clone(),
                change.encoding,
                change.recorded_at,
                change.bytes.clone().unwrap(),
            )
        };
        let expect = |seq, author: Option<&str>, at, bytes: &[u8]| {
            (
                seq,
                "update".to_owned(),
                author.map(str::to_owned),
                DOMAIN.to_owned(),
                "loro".to_owned(),
                1,
                at,
                bytes.to_vec(),
            )
        };
        assert_eq!(
            root.iter().map(facts).collect::<Vec<_>>(),
            [
                expect(1, Some("ada@example.org"), 10, &[1]),
                expect(2, None, 20, &[2, 2])
            ]
        );
        assert_eq!(
            side.iter().map(facts).collect::<Vec<_>>(),
            [expect(1, Some("bob@example.org"), 30, &[3])]
        );

        // Each wavelet's old entries are chained from its own start.
        let verified = store.verify_log(w, ROOT_WAVELET).unwrap();
        assert_eq!(
            verified.head,
            Head {
                seq: 2,
                hash: root[1].hash
            }
        );
        assert_eq!(verified.without_content, 0);
        assert_eq!(store.verify_log(w, "conv+side").unwrap().head.seq, 1);
        assert_ne!(root[0].hash, side[0].hash);

        // The log is still append-only, and still takes new entries.
        assert!(
            store
                .conn
                .execute("UPDATE wavelet_change SET author = 'eve@example.org'", [])
                .is_err()
        );
        assert!(
            store
                .conn
                .execute("DELETE FROM wavelet_change", [])
                .is_err()
        );
        store
            .append_change(w, ROOT_WAVELET, &update(b"new", Some("ada@example.org")))
            .unwrap();
        assert_eq!(store.verify_log(w, ROOT_WAVELET).unwrap().head.seq, 3);
    }

    /// Changes the log behind the store's back, as someone with the file
    /// could: lifts the triggers that keep it append-only, runs `sql`, and
    /// puts them back.
    fn tamper(store: &Store, sql: &str) {
        store
            .conn
            .execute_batch(&format!(
                "DROP TRIGGER wavelet_change_no_update;
                 DROP TRIGGER wavelet_change_no_delete;
                 {sql};
                 CREATE TRIGGER wavelet_change_no_update BEFORE UPDATE ON wavelet_change
                 BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
                 CREATE TRIGGER wavelet_change_no_delete BEFORE DELETE ON wavelet_change
                 BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;"
            ))
            .unwrap();
    }

    /// A wave whose main conversation has three log entries, and its head.
    fn chain_of_three() -> (Store, String, Head) {
        let (store, w) = store_with_wave();
        for (bytes, author) in [
            (b"one".as_slice(), Some("ada@example.org")),
            (b"two", Some("bob@example.org")),
            (b"three", None),
        ] {
            store
                .append_change(&w, ROOT_WAVELET, &update(bytes, author))
                .unwrap();
        }
        let head = store.head(&w, ROOT_WAVELET).unwrap();
        (store, w, head)
    }

    /// The first position at which the chain fails to verify.
    fn broken_at(store: &Store, wave: &str) -> Option<u64> {
        match store.verify_chain(wave, ROOT_WAVELET) {
            Ok(_) => None,
            Err(StoreError::BrokenChain { seq, .. }) => Some(seq),
            Err(other) => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn hash_chain_starts_from_the_wavelet_id_and_covers_each_entry() {
        let (store, w, head) = chain_of_three();
        let other = store.create_conversation_wavelet(&w).unwrap();

        // An empty log's head is the hash of the wavelet's full name, worked
        // out here by hand to pin the format down.
        let mut hasher = Sha256::new();
        hasher.update(b"toskr-wavelet-v1");
        hasher.update(u32::try_from(w.len()).unwrap().to_be_bytes());
        hasher.update(w.as_bytes());
        hasher.update(u32::try_from(other.len()).unwrap().to_be_bytes());
        hasher.update(other.as_bytes());
        let start: Hash = hasher.finalize().into();
        assert_eq!(
            store.head(&w, &other).unwrap(),
            Head {
                seq: 0,
                hash: start
            }
        );
        assert_eq!(
            store.verify_chain(&w, &other).unwrap(),
            Head {
                seq: 0,
                hash: start
            }
        );
        assert_ne!(start, chain_start(&w, ROOT_WAVELET));

        // Each entry's hash follows from the one before and the entry's own
        // facts. The second entry's, by hand.
        let log = store.changes_after(&w, ROOT_WAVELET, 0).unwrap();
        let second = &log[1];
        let mut hasher = Sha256::new();
        hasher.update(b"toskr-change-v1");
        hasher.update(log[0].hash);
        hasher.update(2_u64.to_be_bytes());
        hasher.update(6_u32.to_be_bytes());
        hasher.update(b"update");
        hasher.update([1]);
        hasher.update(15_u32.to_be_bytes());
        hasher.update(b"bob@example.org");
        hasher.update(11_u32.to_be_bytes());
        hasher.update(b"example.org");
        hasher.update(4_u32.to_be_bytes());
        hasher.update(b"test");
        hasher.update(3_u32.to_be_bytes());
        hasher.update(second.recorded_at.to_be_bytes());
        hasher.update(Sha256::digest(b"two"));
        let by_hand: Hash = hasher.finalize().into();
        assert_eq!(second.hash, by_hand);

        // The first is chained from the wavelet's start, and the last is
        // the head.
        let mut previous = chain_start(&w, ROOT_WAVELET);
        for change in &log {
            let expected = change_hash(
                &previous,
                &Link {
                    seq: change.seq,
                    kind: &change.kind,
                    author: change.author.as_deref(),
                    origin: &change.origin,
                    engine: &change.engine,
                    encoding: change.encoding,
                    recorded_at: change.recorded_at,
                    bytes_hash: &change.bytes_hash,
                },
            );
            assert_eq!(change.hash, expected, "entry {}", change.seq);
            previous = change.hash;
        }
        assert_eq!(
            head,
            Head {
                seq: 3,
                hash: previous
            }
        );

        // An untouched log verifies, to that head.
        assert_eq!(store.verify_chain(&w, ROOT_WAVELET).unwrap(), head);
        assert_eq!(
            store.verify_log(&w, ROOT_WAVELET).unwrap(),
            Verified {
                head,
                without_content: 0
            }
        );
    }

    #[test]
    fn hash_chain_fails_when_an_entry_is_altered_removed_or_reordered() {
        // Anything the hash covers, altered in the second entry.
        for alteration in [
            "kind = 'other'",
            "author = 'ada@example.org'",
            "author = NULL",
            "origin = 'elsewhere.example'",
            "engine = 'other'",
            "encoding = 4",
            "recorded_at = recorded_at + 1",
            "bytes_hash = zeroblob(32)",
            "hash = zeroblob(32)",
        ] {
            let (store, w, _) = chain_of_three();
            tamper(
                &store,
                &format!("UPDATE wavelet_change SET {alteration} WHERE seq = 2"),
            );
            assert_eq!(broken_at(&store, &w), Some(2), "{alteration}");
            assert!(store.verify_log(&w, ROOT_WAVELET).is_err(), "{alteration}");
        }

        // The content altered: the chain of hashes still holds, since it
        // does not read content, and the check with content fails.
        let (store, w, head) = chain_of_three();
        tamper(
            &store,
            "UPDATE wavelet_change SET bytes = x'00' WHERE seq = 2",
        );
        assert_eq!(store.verify_chain(&w, ROOT_WAVELET).unwrap(), head);
        assert!(matches!(
            store.verify_log(&w, ROOT_WAVELET),
            Err(StoreError::BrokenChain { seq: 2, .. })
        ));
        // Altered together with its content hash, the chain fails too.
        tamper(
            &store,
            "UPDATE wavelet_change SET bytes_hash = (SELECT bytes_hash FROM wavelet_change WHERE seq = 1), bytes = CAST('one' AS BLOB) WHERE seq = 2",
        );
        assert_eq!(broken_at(&store, &w), Some(2));

        // An entry removed from the middle, leaving a gap.
        let (store, w, _) = chain_of_three();
        tamper(&store, "DELETE FROM wavelet_change WHERE seq = 2");
        assert_eq!(broken_at(&store, &w), Some(2));
        // Removed, and the gap closed up.
        tamper(&store, "UPDATE wavelet_change SET seq = 2 WHERE seq = 3");
        assert_eq!(broken_at(&store, &w), Some(2));

        // The first entry removed and the rest moved up.
        let (store, w, _) = chain_of_three();
        tamper(
            &store,
            "DELETE FROM wavelet_change WHERE seq = 1; UPDATE wavelet_change SET seq = seq - 1",
        );
        assert_eq!(broken_at(&store, &w), Some(1));

        // Two entries swapped.
        let (store, w, _) = chain_of_three();
        tamper(
            &store,
            "UPDATE wavelet_change SET seq = 9 WHERE seq = 2;
             UPDATE wavelet_change SET seq = 2 WHERE seq = 3;
             UPDATE wavelet_change SET seq = 3 WHERE seq = 9",
        );
        assert_eq!(broken_at(&store, &w), Some(2));

        // An entry moved to another wavelet's log.
        let (store, w, _) = chain_of_three();
        let other = store.create_conversation_wavelet(&w).unwrap();
        tamper(
            &store,
            &format!("UPDATE wavelet_change SET wavelet_id = '{other}' WHERE seq = 1"),
        );
        assert!(matches!(
            store.verify_chain(&w, &other),
            Err(StoreError::BrokenChain { seq: 1, .. })
        ));

        // The last entry removed. What is left is a true, shorter history,
        // so it verifies; it no longer leads to the head someone holds.
        let (store, w, head) = chain_of_three();
        tamper(&store, "DELETE FROM wavelet_change WHERE seq = 3");
        let shorter = store.verify_chain(&w, ROOT_WAVELET).unwrap();
        assert_eq!(shorter.seq, 2);
        assert_ne!(shorter, head);
        // And a different third entry does not lead to it either.
        store
            .append_change(&w, ROOT_WAVELET, &update(b"three, rewritten", None))
            .unwrap();
        let rewritten = store.verify_chain(&w, ROOT_WAVELET).unwrap();
        assert_eq!(rewritten.seq, 3);
        assert_ne!(rewritten.hash, head.hash);
    }

    #[test]
    fn chain_verifies_without_content_from_the_stored_hashes_alone() {
        let (store, w, head) = chain_of_three();
        // Every entry's content is taken out of the log.
        tamper(&store, "UPDATE wavelet_change SET bytes = NULL");
        assert_eq!(store.verify_chain(&w, ROOT_WAVELET).unwrap(), head);
        assert_eq!(
            store.verify_log(&w, ROOT_WAVELET).unwrap(),
            Verified {
                head,
                without_content: 3
            }
        );
        let log = store.changes_after(&w, ROOT_WAVELET, 0).unwrap();
        assert!(log.iter().all(|change| change.bytes.is_none()));
        assert_eq!(log[1].bytes_hash, content_hash(b"two"));

        // The log goes on from there, and what is recorded about an entry
        // without content is still protected.
        store
            .append_change(&w, ROOT_WAVELET, &update(b"four", None))
            .unwrap();
        let verified = store.verify_log(&w, ROOT_WAVELET).unwrap();
        assert_eq!((verified.head.seq, verified.without_content), (4, 3));
        tamper(
            &store,
            "UPDATE wavelet_change SET author = 'eve@example.org' WHERE seq = 2",
        );
        assert_eq!(broken_at(&store, &w), Some(2));
    }

    /// A log's entries as kind, author and bytes read as text.
    fn entries(
        store: &Store,
        wave: &str,
        wavelet: &str,
    ) -> Vec<(u64, String, Option<String>, String)> {
        store
            .changes_after(wave, wavelet, 0)
            .unwrap()
            .into_iter()
            .map(|change| {
                (
                    change.seq,
                    change.kind,
                    change.author,
                    String::from_utf8(change.bytes.unwrap()).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn membership_entries_are_typed_ordered_and_chained_with_document_entries() {
        let store = store_with_account();
        let w = store.create_wave("Plan", "ada@example.org").unwrap().id;
        let (ada, bob) = ("ada@example.org", "bob@example.org");
        assert_eq!(store.participants(&w, ROOT_WAVELET).unwrap(), [""; 0]);

        assert!(
            store
                .add_participant(&w, ROOT_WAVELET, " Ada@Example.org ", Some(ada))
                .unwrap()
        );
        store
            .append_change(&w, ROOT_WAVELET, &update(b"one", Some(ada)))
            .unwrap();
        assert!(
            store
                .add_participant(&w, ROOT_WAVELET, bob, Some("ADA@example.org"))
                .unwrap()
        );
        store
            .append_change(&w, ROOT_WAVELET, &update(b"two", Some(bob)))
            .unwrap();
        // Adding someone who is already there changes nothing.
        assert!(
            !store
                .add_participant(&w, ROOT_WAVELET, "BOB@example.org", Some(bob))
                .unwrap()
        );
        assert!(
            store
                .add_participant(&w, ROOT_WAVELET, "zed@elsewhere.example", None)
                .unwrap()
        );

        let some = |address: &str| Some(address.to_owned());
        assert_eq!(
            entries(&store, &w, ROOT_WAVELET),
            [
                (
                    1,
                    KIND_ADD_PARTICIPANT.to_owned(),
                    some(ada),
                    ada.to_owned()
                ),
                (2, KIND_UPDATE.to_owned(), some(ada), "one".to_owned()),
                (
                    3,
                    KIND_ADD_PARTICIPANT.to_owned(),
                    some(ada),
                    bob.to_owned()
                ),
                (4, KIND_UPDATE.to_owned(), some(bob), "two".to_owned()),
                (
                    5,
                    KIND_ADD_PARTICIPANT.to_owned(),
                    None,
                    "zed@elsewhere.example".to_owned()
                ),
            ]
        );
        let log = store.changes_after(&w, ROOT_WAVELET, 0).unwrap();
        for change in log
            .iter()
            .filter(|change| change.kind == KIND_ADD_PARTICIPANT)
        {
            assert_eq!(
                (
                    change.engine.as_str(),
                    change.encoding,
                    change.origin.as_str()
                ),
                (MEMBERSHIP_ENGINE, MEMBERSHIP_ENCODING, DOMAIN)
            );
        }
        // One chain runs through both kinds of entry.
        let verified = store.verify_log(&w, ROOT_WAVELET).unwrap();
        assert_eq!(
            verified.head,
            Head {
                seq: 5,
                hash: log[4].hash
            }
        );
        let mut previous = chain_start(&w, ROOT_WAVELET);
        for change in &log {
            let expected = change_hash(
                &previous,
                &Link {
                    seq: change.seq,
                    kind: &change.kind,
                    author: change.author.as_deref(),
                    origin: &change.origin,
                    engine: &change.engine,
                    encoding: change.encoding,
                    recorded_at: change.recorded_at,
                    bytes_hash: &change.bytes_hash,
                },
            );
            assert_eq!(change.hash, expected, "entry {}", change.seq);
            previous = change.hash;
        }

        // The list that is kept is the list the log gives, and the log
        // gives the list at every earlier position too.
        let all = [ada, bob, "zed@elsewhere.example"];
        assert_eq!(store.participants(&w, ROOT_WAVELET).unwrap(), all);
        for (seq, expected) in [
            (0, &all[..0]),
            (1, &all[..1]),
            (2, &all[..1]),
            (3, &all[..2]),
            (4, &all[..2]),
            (5, &all[..]),
            (9, &all[..]),
        ] {
            assert_eq!(
                store.participants_at(&w, ROOT_WAVELET, seq).unwrap(),
                expected,
                "at {seq}"
            );
        }
        assert!(store.rebuild_participants(&w, ROOT_WAVELET).unwrap());
        assert!(store.is_participant(&w, ROOT_WAVELET, bob).unwrap());
        assert_eq!(store.waves_of("zed@elsewhere.example").unwrap().len(), 1);

        // A participant's own wavelet starts with them adding themselves.
        let own = store.user_data_wavelet(&w, bob).unwrap();
        assert_eq!(store.user_data_wavelet(&w, bob).unwrap(), own);
        assert_eq!(
            entries(&store, &w, &own),
            [(
                1,
                KIND_ADD_PARTICIPANT.to_owned(),
                some(bob),
                bob.to_owned()
            )]
        );
        assert_eq!(store.participants(&w, &own).unwrap(), [bob]);
    }

    #[test]
    fn membership_entries_are_append_only_and_the_only_way_onto_the_list() {
        let store = store_with_account();
        let w = store.create_wave("Plan", "ada@example.org").unwrap().id;
        let (ada, bob) = ("ada@example.org", "bob@example.org");
        store
            .add_participant(&w, ROOT_WAVELET, ada, Some(ada))
            .unwrap();
        store
            .add_participant(&w, ROOT_WAVELET, bob, Some(ada))
            .unwrap();
        let head = store.head(&w, ROOT_WAVELET).unwrap();

        // A membership entry cannot be written as if it were an update, and
        // an entry cannot be changed or removed.
        for kind in [KIND_ADD_PARTICIPANT, "remove-participant", ""] {
            assert!(matches!(
                store.append_change(
                    &w,
                    ROOT_WAVELET,
                    &NewChange {
                        kind,
                        ..update(b"eve@example.org", Some(ada))
                    }
                ),
                Err(StoreError::InvalidKind(_))
            ));
        }
        for sql in [
            "UPDATE wavelet_change SET bytes = CAST('eve@example.org' AS BLOB) WHERE seq = 2",
            "UPDATE wavelet_change SET kind = 'update' WHERE seq = 2",
            "DELETE FROM wavelet_change WHERE seq = 2",
        ] {
            assert!(store.conn.execute(sql, []).is_err(), "{sql}");
        }
        assert_eq!(store.head(&w, ROOT_WAVELET).unwrap(), head);
        assert_eq!(store.participants(&w, ROOT_WAVELET).unwrap(), [ada, bob]);

        // The kept list is only a copy. If it is lost or altered, the log
        // puts it back.
        store
            .conn
            .execute_batch(
                "DELETE FROM wavelet_participant WHERE address = 'bob@example.org';
                 INSERT INTO wavelet_participant
                     SELECT wave_id, id, 'eve@example.org', 9, 9, 'full' FROM wavelet;",
            )
            .unwrap();
        assert_eq!(
            store.participants(&w, ROOT_WAVELET).unwrap(),
            [ada, "eve@example.org"]
        );
        assert!(!store.rebuild_participants(&w, ROOT_WAVELET).unwrap());
        assert_eq!(store.participants(&w, ROOT_WAVELET).unwrap(), [ada, bob]);
        assert!(
            !store
                .is_participant(&w, ROOT_WAVELET, "eve@example.org")
                .unwrap()
        );
        assert!(store.rebuild_participants(&w, ROOT_WAVELET).unwrap());

        // Someone with the file who rewrites a membership entry breaks the
        // chain like any other.
        tamper(
            &store,
            "UPDATE wavelet_change SET bytes = CAST('eve@example.org' AS BLOB) WHERE seq = 2",
        );
        assert_eq!(store.verify_chain(&w, ROOT_WAVELET).unwrap(), head);
        assert!(matches!(
            store.verify_log(&w, ROOT_WAVELET),
            Err(StoreError::BrokenChain { seq: 2, .. })
        ));
        tamper(
            &store,
            "UPDATE wavelet_change SET kind = 'update' WHERE seq = 2",
        );
        assert_eq!(broken_at(&store, &w), Some(2));
    }

    #[test]
    fn membership_entries_are_written_for_the_participants_of_an_older_store() {
        let file = TempStore::new();
        let w = "example.org/w+old";
        {
            let conn = Connection::open(&file.0).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(SCHEMA_V2).unwrap();
            migrate_to_v3(&conn, DOMAIN).unwrap();
            conn.execute_batch(SCHEMA_V4).unwrap();
            migrate_to_v5(&conn, DOMAIN).unwrap();
            conn.execute_batch(SCHEMA_V6).unwrap();
            migrate_to_v7(&conn, DOMAIN).unwrap();
            conn.execute_batch(
                "INSERT INTO wave (id, title, creator, home, created_at, updated_at)
                     VALUES ('example.org/w+old', 'Old', 'ada@example.org', 'example.org', 5, 5);
                 INSERT INTO wavelet VALUES ('example.org/w+old', 'conv+root', 5);
                 INSERT INTO wavelet VALUES ('example.org/w+old', 'conv+empty', 6);
                 INSERT INTO wavelet_participant VALUES
                     ('example.org/w+old', 'conv+root', 'ada@example.org', 10),
                     ('example.org/w+old', 'conv+root', 'bob@example.org', 25),
                     ('example.org/w+old', 'conv+root', 'zed@example.org', 40),
                     ('example.org/w+old', 'conv+empty', 'bob@example.org', 7);
                 INSERT INTO wavelet_snapshot VALUES
                     ('example.org/w+old', 'conv+root', 2, x'00', 26);",
            )
            .unwrap();
            for (at, bytes, author) in [
                (20, b"one".as_slice(), Some("ada@example.org")),
                (25, b"two", Some("bob@example.org")),
                (30, b"three", None),
            ] {
                append_entry(
                    &conn,
                    w,
                    ROOT_WAVELET,
                    &Entry {
                        kind: KIND_UPDATE,
                        author,
                        origin: DOMAIN,
                        engine: "loro",
                        encoding: 1,
                        recorded_at: at,
                        bytes,
                    },
                )
                .unwrap();
            }
        }
        let store = file.open().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);

        // Each participant is added just before the first change made at
        // or after the time they were added, by nobody on record.
        let some = |address: &str| Some(address.to_owned());
        let add = KIND_ADD_PARTICIPANT.to_owned();
        let change = KIND_UPDATE.to_owned();
        assert_eq!(
            entries(&store, w, ROOT_WAVELET),
            [
                (1, add.clone(), None, "ada@example.org".to_owned()),
                (2, change.clone(), some("ada@example.org"), "one".to_owned()),
                (3, add.clone(), None, "bob@example.org".to_owned()),
                (4, change.clone(), some("bob@example.org"), "two".to_owned()),
                (5, change, None, "three".to_owned()),
                (6, add.clone(), None, "zed@example.org".to_owned()),
            ]
        );
        assert_eq!(
            entries(&store, w, "conv+empty"),
            [(1, add, None, "bob@example.org".to_owned())]
        );
        let times: Vec<i64> = store
            .changes_after(w, ROOT_WAVELET, 0)
            .unwrap()
            .iter()
            .map(|change| change.recorded_at)
            .collect();
        assert_eq!(times, [10, 20, 25, 25, 30, 40]);

        // The rewritten logs verify, and the lists come out as they were.
        assert_eq!(store.verify_log(w, ROOT_WAVELET).unwrap().head.seq, 6);
        assert_eq!(store.verify_log(w, "conv+empty").unwrap().head.seq, 1);
        let all = ["ada@example.org", "bob@example.org", "zed@example.org"];
        assert_eq!(store.participants(w, ROOT_WAVELET).unwrap(), all);
        assert_eq!(store.participants_at(w, ROOT_WAVELET, 2).unwrap(), all[..1]);
        assert_eq!(store.participants_at(w, ROOT_WAVELET, 5).unwrap(), all[..2]);
        assert!(store.rebuild_participants(w, ROOT_WAVELET).unwrap());
        assert!(store.rebuild_participants(w, "conv+empty").unwrap());
        assert_eq!(store.waves_of("zed@example.org").unwrap().len(), 1);
        // Snapshots were tied to the old positions.
        assert_eq!(store.latest_snapshot(w, ROOT_WAVELET).unwrap(), None);

        // The store carries on: still append-only, and new entries follow.
        assert!(
            store
                .conn
                .execute("DELETE FROM wavelet_change", [])
                .is_err()
        );
        assert!(
            store
                .add_participant(w, ROOT_WAVELET, "eve@example.org", Some("ada@example.org"))
                .unwrap()
        );
        assert_eq!(store.head(w, ROOT_WAVELET).unwrap().seq, 7);
    }

    #[test]
    fn item_changes_keep_each_authors_last_position_per_item() {
        let (store, w) = store_with_wave();
        let (ada, bob) = ("ada@example.org", "bob@example.org");
        let touching = |bytes: &'static [u8], author: Option<&'static str>, items: &[&str]| {
            let touches: Vec<String> = items.iter().map(|item| (*item).to_owned()).collect();
            store
                .append_change(
                    &w,
                    ROOT_WAVELET,
                    &NewChange {
                        touches: &touches,
                        ..update(bytes, author)
                    },
                )
                .unwrap()
        };
        assert_eq!(store.item_changes(&w, ROOT_WAVELET).unwrap(), []);
        assert_eq!(touching(b"1", Some(ada), &["a", "b"]), 1);
        assert_eq!(touching(b"2", Some(bob), &["b"]), 2);
        assert_eq!(touching(b"3", Some(" ADA@example.org "), &["b"]), 3);
        assert_eq!(touching(b"4", None, &["a"]), 4);
        assert_eq!(touching(b"5", Some(bob), &[]), 5);
        let change = |item: &str, author: &str, seq| ItemChange {
            item: item.to_owned(),
            author: author.to_owned(),
            seq,
        };
        let expected = [
            change("a", "", 4),
            change("a", ada, 1),
            change("b", ada, 3),
            change("b", bob, 2),
        ];
        assert_eq!(store.item_changes(&w, ROOT_WAVELET).unwrap(), expected);

        // Each wavelet has its own record, and it can be put back.
        let other = store.create_conversation_wavelet(&w).unwrap();
        assert_eq!(store.item_changes(&w, &other).unwrap(), []);
        store
            .replace_item_changes(&w, ROOT_WAVELET, &expected[2..])
            .unwrap();
        assert_eq!(store.item_changes(&w, ROOT_WAVELET).unwrap(), expected[2..]);
        assert!(matches!(
            store.item_changes(&w, "conv+none"),
            Err(StoreError::UnknownWavelet { .. })
        ));
    }

    #[test]
    fn only_the_newest_snapshot_of_a_wavelet_is_kept() {
        let store = store_with_account();
        let w = store.create_wave("Plan", "ada@example.org").unwrap().id;
        let other = store.create_wave("Other", "ada@example.org").unwrap().id;
        store
            .save_snapshot(&other, ROOT_WAVELET, 1, b"other")
            .unwrap();
        for (seq, bytes) in [(1, &b"one"[..]), (2, b"two"), (3, b"three")] {
            store.save_snapshot(&w, ROOT_WAVELET, seq, bytes).unwrap();
        }
        let kept = |wave: &str| -> Vec<i64> {
            let mut query = store
                .conn
                .prepare("SELECT seq FROM wavelet_snapshot WHERE wave_id = ?1 ORDER BY seq")
                .unwrap();
            query
                .query_map([wave], |row| row.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(kept(&w), [3]);
        // Another wavelet's is its own.
        assert_eq!(kept(&other), [1]);
        let newest = store.latest_snapshot(&w, ROOT_WAVELET).unwrap().unwrap();
        assert_eq!((newest.seq, newest.bytes.as_slice()), (3, &b"three"[..]));
    }

    #[test]
    fn a_participant_is_added_with_a_role_in_one_step() {
        let store = store_with_account();
        let w = store.create_wave("Plan", "ada@example.org").unwrap().id;
        let (ada, zed) = ("ada@example.org", "zed@elsewhere.example");
        let head = store.head(&w, ROOT_WAVELET).unwrap().seq;
        assert!(
            store
                .add_participant_as(&w, ROOT_WAVELET, zed, Role::ReadOnly, Some(ada))
                .unwrap()
        );
        assert_eq!(
            store.participant_role(&w, ROOT_WAVELET, zed).unwrap(),
            Some(Role::ReadOnly)
        );
        // In the log: added, then the role set. Replaying it to either
        // entry gives what the store holds, and at no entry is Zed there
        // with nothing said about a role to follow.
        assert_eq!(store.head(&w, ROOT_WAVELET).unwrap().seq, head + 2);
        assert_eq!(
            store
                .participant_roles_at(&w, ROOT_WAVELET, head + 2)
                .unwrap(),
            store.participant_roles(&w, ROOT_WAVELET).unwrap()
        );
        // Someone already there keeps the role they have, and nothing is
        // logged.
        assert!(
            !store
                .add_participant_as(&w, ROOT_WAVELET, zed, Role::Full, Some(ada))
                .unwrap()
        );
        assert_eq!(
            store.participant_role(&w, ROOT_WAVELET, zed).unwrap(),
            Some(Role::ReadOnly)
        );
        assert_eq!(store.head(&w, ROOT_WAVELET).unwrap().seq, head + 2);
        // With full access it is one entry.
        assert!(
            store
                .add_participant_as(&w, ROOT_WAVELET, "bob@example.org", Role::Full, Some(ada))
                .unwrap()
        );
        assert_eq!(store.head(&w, ROOT_WAVELET).unwrap().seq, head + 3);
        // If the second half cannot be written, the first is not kept.
        store
            .conn
            .execute_batch(
                "CREATE TRIGGER no_roles BEFORE UPDATE OF role ON wavelet_participant
                 BEGIN SELECT RAISE(ABORT, 'no roles today'); END;",
            )
            .unwrap();
        assert!(
            store
                .add_participant_as(
                    &w,
                    ROOT_WAVELET,
                    "eve@example.org",
                    Role::ReadOnly,
                    Some(ada)
                )
                .is_err()
        );
        assert_eq!(
            store
                .participant_role(&w, ROOT_WAVELET, "eve@example.org")
                .unwrap(),
            None
        );
        assert_eq!(store.head(&w, ROOT_WAVELET).unwrap().seq, head + 3);
    }

    #[test]
    fn membership_entries_remove_participants_and_set_roles() {
        let store = store_with_account();
        let w = store.create_wave("Plan", "ada@example.org").unwrap().id;
        let (ada, bob, zed) = (
            "ada@example.org",
            "bob@example.org",
            "zed@elsewhere.example",
        );
        let roles = |seq: Option<u64>| -> Vec<(String, &'static str)> {
            let members = match seq {
                Some(seq) => store.participant_roles_at(&w, ROOT_WAVELET, seq).unwrap(),
                None => store.participant_roles(&w, ROOT_WAVELET).unwrap(),
            };
            members
                .into_iter()
                .map(|(address, role)| (address, role.as_str()))
                .collect()
        };
        let member = |address: &str, role: &'static str| (address.to_owned(), role);

        store
            .add_participant(&w, ROOT_WAVELET, ada, Some(ada))
            .unwrap(); // 1
        store
            .add_participant(&w, ROOT_WAVELET, bob, Some(ada))
            .unwrap(); // 2
        store
            .add_participant(&w, ROOT_WAVELET, zed, Some(bob))
            .unwrap(); // 3
        // Everyone starts with full access. Zed is made read-only.
        assert!(
            store
                .set_participant_role(
                    &w,
                    ROOT_WAVELET,
                    " ZED@elsewhere.example ",
                    Role::ReadOnly,
                    Some(ada)
                )
                .unwrap()
        ); // 4
        assert!(
            !store
                .set_participant_role(&w, ROOT_WAVELET, zed, Role::ReadOnly, Some(ada))
                .unwrap()
        );
        assert_eq!(
            store.participant_role(&w, ROOT_WAVELET, zed).unwrap(),
            Some(Role::ReadOnly)
        );
        assert_eq!(
            store.participant_role(&w, ROOT_WAVELET, bob).unwrap(),
            Some(Role::Full)
        );
        // Bob is removed, by Ada.
        assert!(
            store
                .remove_participant(&w, ROOT_WAVELET, "Bob@example.org", Some(ada))
                .unwrap()
        ); // 5
        assert!(
            !store
                .remove_participant(&w, ROOT_WAVELET, bob, Some(ada))
                .unwrap()
        );
        assert!(!store.is_participant(&w, ROOT_WAVELET, bob).unwrap());
        assert!(!store.takes_part(&w, bob).unwrap());
        assert_eq!(store.waves_of(bob).unwrap().len(), 0);
        assert_eq!(store.participant_role(&w, ROOT_WAVELET, bob).unwrap(), None);
        // Someone who is not there has no role to set.
        assert!(
            !store
                .set_participant_role(&w, ROOT_WAVELET, bob, Role::ReadOnly, Some(ada))
                .unwrap()
        );
        // Zed is given full access again, and Bob comes back, at the end.
        store
            .set_participant_role(&w, ROOT_WAVELET, zed, Role::Full, Some(ada))
            .unwrap(); // 6
        store
            .add_participant(&w, ROOT_WAVELET, bob, Some(zed))
            .unwrap(); // 7

        // Each of those is a typed entry in the one chain.
        let some = |address: &str| Some(address.to_owned());
        assert_eq!(
            entries(&store, &w, ROOT_WAVELET)[3..],
            [
                (
                    4,
                    KIND_SET_PARTICIPANT_ROLE.to_owned(),
                    some(ada),
                    format!("read-only {zed}")
                ),
                (
                    5,
                    KIND_REMOVE_PARTICIPANT.to_owned(),
                    some(ada),
                    bob.to_owned()
                ),
                (
                    6,
                    KIND_SET_PARTICIPANT_ROLE.to_owned(),
                    some(ada),
                    format!("full {zed}")
                ),
                (
                    7,
                    KIND_ADD_PARTICIPANT.to_owned(),
                    some(zed),
                    bob.to_owned()
                ),
            ]
        );
        assert_eq!(store.verify_log(&w, ROOT_WAVELET).unwrap().head.seq, 7);

        // The list and roles at every position come from the log.
        assert_eq!(
            roles(Some(3)),
            [
                member(ada, "full"),
                member(bob, "full"),
                member(zed, "full")
            ]
        );
        assert_eq!(
            roles(Some(4)),
            [
                member(ada, "full"),
                member(bob, "full"),
                member(zed, "read-only")
            ]
        );
        assert_eq!(
            roles(Some(5)),
            [member(ada, "full"), member(zed, "read-only")]
        );
        assert_eq!(roles(Some(6)), [member(ada, "full"), member(zed, "full")]);
        let now = [
            member(ada, "full"),
            member(zed, "full"),
            member(bob, "full"),
        ];
        assert_eq!(roles(Some(7)), now);
        assert_eq!(roles(None), now);
        assert_eq!(
            store.participants(&w, ROOT_WAVELET).unwrap(),
            [ada, zed, bob]
        );
        assert_eq!(
            store.participants_at(&w, ROOT_WAVELET, 5).unwrap(),
            [ada, zed]
        );

        // The kept list is the log's: lose it and it comes back the same.
        assert!(store.rebuild_participants(&w, ROOT_WAVELET).unwrap());
        store
            .conn
            .execute_batch(
                "UPDATE wavelet_participant SET role = 'read-only';
                 DELETE FROM wavelet_participant WHERE address = 'zed@elsewhere.example';",
            )
            .unwrap();
        assert!(!store.rebuild_participants(&w, ROOT_WAVELET).unwrap());
        assert_eq!(roles(None), now);
        // These entries cannot be written as if they were updates.
        for kind in [KIND_REMOVE_PARTICIPANT, KIND_SET_PARTICIPANT_ROLE] {
            assert!(matches!(
                store.append_change(
                    &w,
                    ROOT_WAVELET,
                    &NewChange {
                        kind,
                        ..update(b"ada@example.org", Some(bob))
                    }
                ),
                Err(StoreError::InvalidKind(_))
            ));
        }
    }
}
