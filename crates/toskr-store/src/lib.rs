//! Ratatoskr's store: accounts, wave metadata, participants and each wave's
//! change log, in one SQLite file.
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
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use rusqlite::{Connection, OptionalExtension, params};

/// The schema version this build reads and writes.
pub const SCHEMA_VERSION: u32 = 2;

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

/// One step per schema version: `MIGRATIONS[n]` takes a store from version
/// `n` to `n + 1`. Released steps are never edited, only added to.
const MIGRATIONS: [&str; SCHEMA_VERSION as usize] = [SCHEMA_V1, SCHEMA_V2];

/// Why a store operation failed.
#[derive(Debug)]
pub enum StoreError {
    /// SQLite reported an error.
    Sqlite(rusqlite::Error),
    /// The file was written by a newer schema than this build understands.
    NewerSchema { found: u32, supported: u32 },
    /// The address is not of the form `local@domain`.
    InvalidAddress(String),
    /// An account with this address already exists.
    AccountExists(String),
    /// No account has this address.
    UnknownAccount(String),
    /// A wave with this id already exists.
    WaveExists(String),
    /// No wave has this id.
    UnknownWave(String),
    /// The password could not be hashed, or a stored hash is malformed.
    PasswordHash(String),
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
            Self::AccountExists(address) => write!(f, "an account for {address} already exists"),
            Self::UnknownAccount(address) => write!(f, "there is no account for {address}"),
            Self::WaveExists(id) => write!(f, "a wave with id {id} already exists"),
            Self::UnknownWave(id) => write!(f, "there is no wave with id {id}"),
            Self::PasswordHash(reason) => write!(f, "password hashing failed: {reason}"),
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
    /// Seconds since the Unix epoch.
    pub created_at: i64,
    /// Seconds since the Unix epoch.
    pub updated_at: i64,
}

/// One entry of a wave's change log: an opaque update produced by the
/// document engine, with its position in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// Position in the wave's log, starting at 1.
    pub seq: u64,
    pub bytes: Vec<u8>,
}

/// An open store.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Opens the store at `path`, creating it if it does not exist.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::prepare(Connection::open(path)?)
    }

    /// Opens a store that lives only in memory, for tests and trials.
    pub fn open_in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        let found = read_schema_version(&conn)?;
        if found > SCHEMA_VERSION {
            return Err(StoreError::NewerSchema {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        for step in MIGRATIONS.iter().skip(found as usize) {
            conn.execute_batch(step)?;
        }
        Ok(Self { conn })
    }

    /// The schema version recorded in the file.
    pub fn schema_version(&self) -> Result<u32> {
        read_schema_version(&self.conn)
    }

    /// Creates an account. The password is stored only as an Argon2id hash.
    pub fn create_account(
        &self,
        address: &str,
        display_name: &str,
        password: &str,
    ) -> Result<Account> {
        let address = normalize_address(address)?;
        if self.account(&address)?.is_some() {
            return Err(StoreError::AccountExists(address));
        }
        let account = Account {
            address,
            display_name: display_name.trim().to_owned(),
            created_at: now(),
        };
        self.conn.execute(
            "INSERT INTO account (address, display_name, password_hash, created_at)
             VALUES (?1, ?2, ?3, ?4)",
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
                "SELECT address, display_name, created_at FROM account WHERE address = ?1",
                params![address],
                |row| {
                    Ok(Account {
                        address: row.get(0)?,
                        display_name: row.get(1)?,
                        created_at: row.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(account)
    }

    /// Whether `password` is the password of the account at `address`.
    /// An unknown address is simply `false`.
    pub fn verify_password(&self, address: &str, password: &str) -> Result<bool> {
        let address = normalize_address(address)?;
        let stored: Option<String> = self
            .conn
            .query_row(
                "SELECT password_hash FROM account WHERE address = ?1",
                params![address],
                |row| row.get(0),
            )
            .optional()?;
        let Some(stored) = stored else {
            return Ok(false);
        };
        let parsed =
            PasswordHash::new(&stored).map_err(|err| StoreError::PasswordHash(err.to_string()))?;
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    }

    /// Records a new wave created by an existing account.
    pub fn create_wave(&self, id: &str, title: &str, creator: &str) -> Result<WaveMeta> {
        let creator = normalize_address(creator)?;
        if self.account(&creator)?.is_none() {
            return Err(StoreError::UnknownAccount(creator));
        }
        if self.wave(id)?.is_some() {
            return Err(StoreError::WaveExists(id.to_owned()));
        }
        let created_at = now();
        let wave = WaveMeta {
            id: id.to_owned(),
            title: title.to_owned(),
            creator,
            created_at,
            updated_at: created_at,
        };
        self.conn.execute(
            "INSERT INTO wave (id, title, creator, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                wave.id,
                wave.title,
                wave.creator,
                wave.created_at,
                wave.updated_at
            ],
        )?;
        Ok(wave)
    }

    /// Looks up a wave's metadata by id.
    pub fn wave(&self, id: &str) -> Result<Option<WaveMeta>> {
        let wave = self
            .conn
            .query_row(
                "SELECT id, title, creator, created_at, updated_at FROM wave WHERE id = ?1",
                params![id],
                |row| {
                    Ok(WaveMeta {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        creator: row.get(2)?,
                        created_at: row.get(3)?,
                        updated_at: row.get(4)?,
                    })
                },
            )
            .optional()?;
        Ok(wave)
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
        self.wave(id)?
            .ok_or_else(|| StoreError::UnknownWave(id.to_owned()))
    }

    /// Adds a participant to a wave. Returns whether the address was new.
    pub fn add_participant(&self, wave_id: &str, address: &str) -> Result<bool> {
        let address = normalize_address(address)?;
        self.require_wave(wave_id)?;
        let added = self.conn.execute(
            "INSERT OR IGNORE INTO wave_participant (wave_id, address, added_at)
             VALUES (?1, ?2, ?3)",
            params![wave_id, address, now()],
        )?;
        Ok(added == 1)
    }

    /// A wave's participants, in the order they were added.
    pub fn participants(&self, wave_id: &str) -> Result<Vec<String>> {
        self.require_wave(wave_id)?;
        let mut query = self
            .conn
            .prepare("SELECT address FROM wave_participant WHERE wave_id = ?1 ORDER BY rowid")?;
        let rows = query.query_map(params![wave_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
    }

    /// Whether `address` is a participant of the wave.
    pub fn is_participant(&self, wave_id: &str, address: &str) -> Result<bool> {
        let address = normalize_address(address)?;
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM wave_participant WHERE wave_id = ?1 AND address = ?2",
                params![wave_id, address],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Appends one update to a wave's change log and returns its position.
    /// The log can only grow: entries are never changed or removed.
    pub fn append_change(&self, wave_id: &str, bytes: &[u8], author: Option<&str>) -> Result<u64> {
        self.require_wave(wave_id)?;
        let author = author.map(normalize_address).transpose()?;
        let recorded_at = now();
        let seq: i64 = self.conn.query_row(
            "INSERT INTO wave_change (wave_id, seq, bytes, author, recorded_at)
             SELECT ?1, COALESCE(MAX(seq), 0) + 1, ?2, ?3, ?4 FROM wave_change WHERE wave_id = ?1
             RETURNING seq",
            params![wave_id, bytes, author, recorded_at],
            |row| row.get(0),
        )?;
        self.conn.execute(
            "UPDATE wave SET updated_at = MAX(updated_at, ?2) WHERE id = ?1",
            params![wave_id, recorded_at],
        )?;
        Ok(seq_from_sql(seq))
    }

    /// The entries of a wave's change log after position `seq`, oldest first.
    /// Pass 0 for the whole log.
    pub fn changes_after(&self, wave_id: &str, seq: u64) -> Result<Vec<Change>> {
        self.require_wave(wave_id)?;
        let mut query = self.conn.prepare(
            "SELECT seq, bytes FROM wave_change WHERE wave_id = ?1 AND seq > ?2 ORDER BY seq",
        )?;
        let rows = query.query_map(params![wave_id, seq_to_sql(seq)], |row| {
            Ok(Change {
                seq: seq_from_sql(row.get(0)?),
                bytes: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<Change>>>()?)
    }

    /// Saves a snapshot of a wave's document as it stood at log position `seq`.
    pub fn save_snapshot(&self, wave_id: &str, seq: u64, bytes: &[u8]) -> Result<()> {
        self.require_wave(wave_id)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO wave_snapshot (wave_id, seq, bytes, recorded_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![wave_id, seq_to_sql(seq), bytes, now()],
        )?;
        Ok(())
    }

    /// The newest snapshot of a wave, with the log position it was taken at.
    pub fn latest_snapshot(&self, wave_id: &str) -> Result<Option<Change>> {
        self.require_wave(wave_id)?;
        let snapshot = self
            .conn
            .query_row(
                "SELECT seq, bytes FROM wave_snapshot WHERE wave_id = ?1
                 ORDER BY seq DESC LIMIT 1",
                params![wave_id],
                |row| {
                    Ok(Change {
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
}

/// Log positions are small positive integers; SQLite stores them as `i64`.
fn seq_from_sql(seq: i64) -> u64 {
    u64::try_from(seq).unwrap_or(0)
}

fn seq_to_sql(seq: u64) -> i64 {
    i64::try_from(seq).unwrap_or(i64::MAX)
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
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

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
            Store::open(&self.0)
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn store_with_account() -> Store {
        let store = Store::open_in_memory().unwrap();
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
        let store = Store::open_in_memory().unwrap();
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
            let wave = store
                .create_wave("w+1", "Trip plan", "Ada@example.org")
                .unwrap();
            assert_eq!(wave.creator, "ada@example.org");
            assert_eq!(wave.created_at, wave.updated_at);
            wave
        };

        let store = file.open().unwrap();
        assert_eq!(store.wave("w+1").unwrap(), Some(created.clone()));
        assert_eq!(store.wave("w+2").unwrap(), None);

        let renamed = store.set_wave_title("w+1", "Trip plan, final").unwrap();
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
        assert_eq!(store.wave("w+1").unwrap().unwrap().title, "Old");
        assert!(store.add_participant("w+1", "ada@example.org").unwrap());
    }

    fn store_with_wave() -> Store {
        let store = store_with_account();
        store
            .create_wave("w+1", "Trip plan", "ada@example.org")
            .unwrap();
        store
    }

    #[test]
    fn participants_are_listed_in_the_order_added() {
        let store = store_with_wave();
        assert!(store.add_participant("w+1", "Zed@Example.org").unwrap());
        assert!(store.add_participant("w+1", "ada@example.org").unwrap());
        assert!(!store.add_participant("w+1", "zed@example.org").unwrap());
        assert_eq!(
            store.participants("w+1").unwrap(),
            ["zed@example.org", "ada@example.org"]
        );
        assert!(store.is_participant("w+1", "ZED@example.org").unwrap());
        assert!(!store.is_participant("w+1", "eve@example.org").unwrap());
        assert!(matches!(
            store.add_participant("w+9", "ada@example.org"),
            Err(StoreError::UnknownWave(_))
        ));
    }

    #[test]
    fn change_log_is_ordered_and_append_only() {
        let store = store_with_wave();
        assert_eq!(store.append_change("w+1", b"one", None).unwrap(), 1);
        assert_eq!(
            store
                .append_change("w+1", b"two", Some("Ada@example.org"))
                .unwrap(),
            2
        );
        let all = store.changes_after("w+1", 0).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0].seq, all[0].bytes.as_slice()),
            (1, b"one".as_slice())
        );
        assert_eq!(store.changes_after("w+1", 1).unwrap(), [all[1].clone()]);
        assert!(store.changes_after("w+1", 2).unwrap().is_empty());

        // The database itself refuses to rewrite history.
        assert!(
            store
                .conn
                .execute("UPDATE wave_change SET bytes = x'00'", [])
                .is_err()
        );
        assert!(store.conn.execute("DELETE FROM wave_change", []).is_err());
        assert_eq!(store.changes_after("w+1", 0).unwrap(), all);
        assert!(matches!(
            store.append_change("w+9", b"x", None),
            Err(StoreError::UnknownWave(_))
        ));
    }

    #[test]
    fn snapshot_latest_is_returned() {
        let store = store_with_wave();
        assert_eq!(store.latest_snapshot("w+1").unwrap(), None);
        store.save_snapshot("w+1", 2, b"at two").unwrap();
        store.save_snapshot("w+1", 5, b"at five").unwrap();
        let latest = store.latest_snapshot("w+1").unwrap().unwrap();
        assert_eq!(
            (latest.seq, latest.bytes.as_slice()),
            (5, b"at five".as_slice())
        );
    }

    #[test]
    fn wave_metadata_round_trip_refuses_unknown_creators_and_duplicates() {
        let store = store_with_account();
        assert!(matches!(
            store.create_wave("w+1", "Orphan", "nobody@example.org"),
            Err(StoreError::UnknownAccount(_))
        ));
        store
            .create_wave("w+1", "First", "ada@example.org")
            .unwrap();
        assert!(matches!(
            store.create_wave("w+1", "Second", "ada@example.org"),
            Err(StoreError::WaveExists(_))
        ));
        assert!(matches!(
            store.set_wave_title("w+9", "Missing"),
            Err(StoreError::UnknownWave(_))
        ));
    }
}
