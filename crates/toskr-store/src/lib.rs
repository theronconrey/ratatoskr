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
use argon2::password_hash::rand_core::{OsRng, RngCore};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use rusqlite::{Connection, OptionalExtension, params};

/// The schema version this build reads and writes.
pub const SCHEMA_VERSION: u32 = 3;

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

/// The triggers that make the change log append-only, for steps that have to
/// lift them briefly.
const CHANGE_LOG_TRIGGERS: &str = "
CREATE TRIGGER wave_change_no_update BEFORE UPDATE ON wave_change
BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
CREATE TRIGGER wave_change_no_delete BEFORE DELETE ON wave_change
BEGIN SELECT RAISE(ABORT, 'the change log is append-only'); END;
";

/// The steps that are plain SQL: `SQL_MIGRATIONS[n]` takes a store from
/// version `n` to `n + 1`. Released steps are never edited, only added to.
/// Later steps need the server's domain and are functions; see
/// [`Store::prepare`].
const SQL_MIGRATIONS: [&str; 2] = [SCHEMA_V1, SCHEMA_V2];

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
    /// An account with this address already exists.
    AccountExists(String),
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
            Self::InvalidDomain(domain) => write!(f, "'{domain}' is not a usable server domain"),
            Self::DomainMismatch { stored, given } => write!(
                f,
                "the store belongs to the server {stored}, but this server is {given}"
            ),
            Self::Inconsistent(what) => write!(f, "the store is inconsistent: {what}"),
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
    /// The domain of the server that hosts the wave and decides who may
    /// take part in it.
    pub home: String,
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
    domain: String,
}

impl Store {
    /// Opens the store at `path` for the server whose domain is `domain`,
    /// creating it if it does not exist. A store is bound to the domain it
    /// was first opened with and refuses any other.
    pub fn open(path: impl AsRef<Path>, domain: &str) -> Result<Self> {
        Self::prepare(Connection::open(path)?, domain)
    }

    /// Opens a store that lives only in memory, for tests and trials.
    pub fn open_in_memory(domain: &str) -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?, domain)
    }

    fn prepare(conn: Connection, domain: &str) -> Result<Self> {
        let domain = normalize_domain(domain)?;
        let found = read_schema_version(&conn)?;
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
            for step in SQL_MIGRATIONS.iter().skip(found as usize) {
                conn.execute_batch(step)?;
            }
            if found < 3 {
                migrate_to_v3(&conn, &domain)?;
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

    /// Records a new wave hosted by this server. The id is generated here,
    /// in Wave's form `<domain>/w+<random>`; callers cannot choose it. The
    /// creator is an address and need not be an account on this server.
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
            self.conn.execute(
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

    /// The waves `address` is a participant of, most recently changed first.
    pub fn waves_of(&self, address: &str) -> Result<Vec<WaveMeta>> {
        let address = normalize_address(address)?;
        let mut query = self.conn.prepare(
            "SELECT w.id, w.title, w.creator, w.home, w.created_at, w.updated_at
             FROM wave w JOIN wave_participant p ON p.wave_id = w.id
             WHERE p.address = ?1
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
                .add_participant("example.org/w+1", "ada@example.org")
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
            store.participants(id).unwrap(),
            ["ada@example.org", "bob@elsewhere.example"]
        );
        let changes = store.changes_after(id, 0).unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[1].bytes, b"two");
        assert_eq!(store.latest_snapshot(id).unwrap().unwrap().bytes, b"snap");

        // The log is still append-only and still grows from where it was.
        assert!(store.conn.execute("DELETE FROM wave_change", []).is_err());
        assert_eq!(store.append_change(id, b"three", None).unwrap(), 3);
        drop(store);
        assert_eq!(
            file.open().unwrap().schema_version().unwrap(),
            SCHEMA_VERSION
        );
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
        store.add_participant(&one.id, "ada@example.org").unwrap();
        store.add_participant(&two.id, "bob@example.org").unwrap();
        store.add_participant(&two.id, "ada@example.org").unwrap();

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

    fn store_with_wave() -> (Store, String) {
        let store = store_with_account();
        let wave = store.create_wave("Trip plan", "ada@example.org").unwrap();
        (store, wave.id)
    }

    #[test]
    fn participants_are_listed_in_the_order_added() {
        let (store, w) = store_with_wave();
        assert!(store.add_participant(&w, "Zed@Example.org").unwrap());
        assert!(store.add_participant(&w, "ada@example.org").unwrap());
        assert!(!store.add_participant(&w, "zed@example.org").unwrap());
        assert_eq!(
            store.participants(&w).unwrap(),
            ["zed@example.org", "ada@example.org"]
        );
        assert!(store.is_participant(&w, "ZED@example.org").unwrap());
        assert!(!store.is_participant(&w, "eve@example.org").unwrap());
        assert!(matches!(
            store.add_participant("example.org/w+none", "ada@example.org"),
            Err(StoreError::UnknownWave(_))
        ));
    }

    #[test]
    fn change_log_is_ordered_and_append_only() {
        let (store, w) = store_with_wave();
        assert_eq!(store.append_change(&w, b"one", None).unwrap(), 1);
        assert_eq!(
            store
                .append_change(&w, b"two", Some("Ada@example.org"))
                .unwrap(),
            2
        );
        let all = store.changes_after(&w, 0).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0].seq, all[0].bytes.as_slice()),
            (1, b"one".as_slice())
        );
        assert_eq!(store.changes_after(&w, 1).unwrap(), [all[1].clone()]);
        assert!(store.changes_after(&w, 2).unwrap().is_empty());

        // The database itself refuses to rewrite history.
        assert!(
            store
                .conn
                .execute("UPDATE wave_change SET bytes = x'00'", [])
                .is_err()
        );
        assert!(store.conn.execute("DELETE FROM wave_change", []).is_err());
        assert_eq!(store.changes_after(&w, 0).unwrap(), all);
        assert!(matches!(
            store.append_change("example.org/w+none", b"x", None),
            Err(StoreError::UnknownWave(_))
        ));
    }

    #[test]
    fn snapshot_latest_is_returned() {
        let (store, w) = store_with_wave();
        assert_eq!(store.latest_snapshot(&w).unwrap(), None);
        store.save_snapshot(&w, 2, b"at two").unwrap();
        store.save_snapshot(&w, 5, b"at five").unwrap();
        let latest = store.latest_snapshot(&w).unwrap().unwrap();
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
}
