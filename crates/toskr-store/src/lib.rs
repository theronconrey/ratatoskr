//! Ratatoskr's store: accounts and wave metadata in one SQLite file.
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
pub const SCHEMA_VERSION: u32 = 1;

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
        if found < 1 {
            conn.execute_batch(SCHEMA_V1)?;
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
