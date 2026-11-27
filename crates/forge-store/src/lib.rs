//! SQLite access for lore-forge: opening the database and applying migrations.
//!
//! Domain crates own their queries and run them against the [`Store`]'s pool. This crate
//! owns the schema, the connection settings and a few helpers every crate shares.

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use sqlx::sqlite::SqliteConnectOptions;
use sqlx::sqlite::SqliteJournalMode;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::sqlite::SqliteSynchronous;

pub use sqlx;
pub use sqlx::SqlitePool;

/// The database file inside the data directory.
pub const DATABASE_FILE: &str = "lore-forge.sqlite";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("opening the database: {0}")]
    Open(#[source] sqlx::Error),
    #[error("applying migrations: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("backing up the database: {0}")]
    Backup(#[source] sqlx::Error),
}

/// The lore-forge database.
#[derive(Clone, Debug)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Opens (creating if needed) the database in `data_dir` and applies pending migrations.
    pub async fn open(data_dir: &Path) -> Result<Self, StoreError> {
        let path = data_dir.join(DATABASE_FILE);
        let options = SqliteConnectOptions::from_str("sqlite:")
            .map_err(StoreError::Open)?
            .filename(path)
            .create_if_missing(true);
        Self::open_with(options).await
    }

    async fn open_with(options: SqliteConnectOptions) -> Result<Self, StoreError> {
        let options = options
            // Readers do not block the single writer.
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await
            .map_err(StoreError::Open)?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        tracing::debug!("database ready");
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
}

/// Writes a consistent copy of the database in `data_dir` to `to`, which must not exist,
/// while lore-forge keeps running. The copy is a plain database file that can replace
/// [`DATABASE_FILE`] in a data directory, and is checked before this returns.
///
/// The database is opened read-only and without migrations, so a backup run as another user
/// (root, from a timer) neither changes it nor leaves files the service cannot open.
pub async fn backup_database(data_dir: &Path, to: &Path) -> Result<(), StoreError> {
    let read_only = |path: &Path| {
        SqliteConnectOptions::from_str("sqlite:").map(|options| options.filename(path).read_only(true))
    };
    let source = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(read_only(&data_dir.join(DATABASE_FILE)).map_err(StoreError::Backup)?)
        .await
        .map_err(StoreError::Backup)?;
    let vacuum = sqlx::query("VACUUM INTO ?").bind(to.to_string_lossy().into_owned()).execute(&source).await;
    source.close().await;
    vacuum.map_err(StoreError::Backup)?;
    let copy = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(read_only(to).map_err(StoreError::Backup)?)
        .await
        .map_err(StoreError::Backup)?;
    let check: Result<(String,), _> = sqlx::query_as("PRAGMA integrity_check").fetch_one(&copy).await;
    copy.close().await;
    match check.map_err(StoreError::Backup)? {
        (ok,) if ok == "ok" => Ok(()),
        (problem,) => Err(StoreError::Backup(sqlx::Error::Protocol(format!("the copy fails its integrity check: {problem}")))),
    }
}

/// The current time in Unix seconds, the unit every table uses.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// Whether `error` is a violation of a UNIQUE or PRIMARY KEY constraint.
pub fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.is_unique_violation())
}

/// An instance setting from the `settings` table.
pub async fn setting(pool: &SqlitePool, key: &str) -> Result<Option<String>, sqlx::Error> {
    let row: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|(value,)| value))
}

/// Sets an instance setting.
pub async fn set_setting(pool: &SqlitePool, key: &str, value: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?, ?)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )
    .bind(key)
    .bind(value)
    .execute(pool)
    .await?;
    Ok(())
}

/// Records an entry in the audit log.
pub async fn audit<'e, E>(
    executor: E,
    actor_id: Option<&str>,
    action: &str,
    target: &str,
    detail: &str,
) -> Result<(), sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    sqlx::query(
        "INSERT INTO audit_log (at, actor_id, action, target, detail) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(now())
    .bind(actor_id)
    .bind(action)
    .bind(target)
    .bind(detail)
    .execute(executor)
    .await?;
    Ok(())
}

/// A store in a fresh temporary directory, for tests in this and other crates.
#[cfg(feature = "testing")]
pub mod testing {
    use super::Store;

    pub struct TestStore {
        pub store: Store,
        _dir: tempfile::TempDir,
    }

    impl std::ops::Deref for TestStore {
        type Target = Store;
        fn deref(&self) -> &Store {
            &self.store
        }
    }

    pub async fn store() -> TestStore {
        let dir = tempfile::tempdir().expect("temporary directory");
        let store = Store::open(dir.path()).await.expect("open test store");
        TestStore { store, _dir: dir }
    }

    impl TestStore {
        /// The temporary directory the database lives in.
        pub fn dir(&self) -> &std::path::Path {
            self._dir.path()
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn opens_and_migrates() {
        let store = super::testing::store().await;
        let tables: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .fetch_all(store.pool())
                .await
                .unwrap();
        let names: Vec<_> = tables.into_iter().map(|(name,)| name).collect();
        for expected in ["users", "repos", "grants", "signing_keys", "cli_logins"] {
            assert!(names.iter().any(|name| name == expected), "{expected} missing");
        }
    }

    #[tokio::test]
    async fn backup_is_a_database_that_opens_with_the_same_rows() {
        let store = super::testing::store().await;
        super::set_setting(store.pool(), "signup", "invite").await.unwrap();
        let restored = store.dir().join("restored");
        std::fs::create_dir(&restored).unwrap();
        let copy = restored.join(super::DATABASE_FILE);
        super::backup_database(store.dir(), &copy).await.unwrap();
        assert!(super::backup_database(store.dir(), &copy).await.is_err(), "overwrote a backup");
        let missing = store.dir().join("missing");
        assert!(super::backup_database(&missing, &missing.join("copy")).await.is_err(), "backed up nothing");
        assert!(!missing.exists(), "made a data directory");

        super::set_setting(store.pool(), "signup", "open").await.unwrap();
        let copy = super::Store::open(&restored).await.unwrap();
        assert_eq!(super::setting(copy.pool(), "signup").await.unwrap().as_deref(), Some("invite"));
    }
}
