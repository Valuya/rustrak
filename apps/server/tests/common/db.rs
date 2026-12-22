//! Database test utilities
//!
//! Provides helpers for setting up test databases.
//! - Postgres: one long-lived container and one database, shared by every test
//! - SQLite: uses an isolated file database cloned from a migrated template

use rustrak::db::DbPool;

#[cfg(feature = "sqlite")]
use std::sync::Arc;

#[cfg(feature = "sqlite")]
use tempfile::TempDir;

// ── Postgres ─────────────────────────────────────────────────────────────────

#[cfg(feature = "postgres")]
use testcontainers::{
    GenericImage, ImageExt, ReuseDirective,
    core::{IntoContainerPort, WaitFor},
    runners::AsyncRunner,
};

#[cfg(feature = "postgres")]
pub struct TestDb {
    pub pool: DbPool,
}

/// The project's one local Postgres: a fixed name and port, so every test
/// binary, worktree and local server (`.env.example`) reaches the same one.
#[cfg(feature = "postgres")]
const PG_CONTAINER: &str = "rustrak-postgres";
#[cfg(feature = "postgres")]
const PG_PORT: u16 = 25632;

#[cfg(feature = "postgres")]
impl TestDb {
    /// The shared database, migrated, holding whatever earlier and concurrent
    /// tests put there: a test creates its own data and asserts only on that.
    pub async fn new() -> Self {
        // Its tests count, reset and purge whole tables: they need a database
        // each, which SQLite gives them.
        assert_ne!(
            env!("CARGO_CRATE_NAME"),
            "integration_tests",
            "the integration suite runs on SQLite; PostgreSQL has e2e_tests"
        );
        static URL: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();

        let url = URL.get_or_init(start_pg_server).await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(5)
            .connect(url)
            .await
            .expect("Failed to connect to test database");

        TestDb { pool }
    }
}

/// Starts the container, or reuses it, and migrates its database. It outlives
/// the test binary; `docker rm -fv rustrak-postgres` starts over.
#[cfg(feature = "postgres")]
async fn start_pg_server() -> String {
    use sqlx::Connection;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    // Two binaries can both find no container: the one that loses the name
    // retries and reuses the winner's.
    let container = loop {
        let started = GenericImage::new("postgres", "19-alpine")
            .with_wait_for(WaitFor::Nothing)
            .with_mapped_port(PG_PORT, 5432.tcp())
            .with_env_var("POSTGRES_USER", "rustrak")
            .with_env_var("POSTGRES_PASSWORD", "rustrak")
            .with_cmd(["-c", "synchronous_commit=off", "-c", "max_connections=1000"])
            .with_container_name(PG_CONTAINER)
            .with_reuse(ReuseDirective::Always)
            .start()
            .await;
        match started {
            Ok(container) => break container,
            Err(e) if std::time::Instant::now() > deadline => {
                panic!("Failed to start PostgreSQL container: {e}")
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(500)).await,
        }
    };
    let host = container.get_host().await.expect("Failed to get host");
    let url = format!("postgres://rustrak:rustrak@{host}:{PG_PORT}/rustrak");

    // A container that just started takes a moment to accept connections.
    let mut connection = loop {
        match sqlx::PgConnection::connect(&url).await {
            Ok(connection) => break connection,
            Err(e) if std::time::Instant::now() > deadline => {
                panic!("Failed to connect to the test database: {e}")
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
        }
    };
    // Concurrent binaries migrate in turn. Polled, not waited for: sqlx's own
    // blocking lock deadlocks with a migration that builds an index concurrently.
    // Closing the connection releases it.
    while !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(25632)")
        .fetch_one(&mut connection)
        .await
        .expect("Failed to take the migration lock")
    {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    // Another branch may have added migrations this one does not have.
    sqlx::migrate!("./migrations/postgres")
        .set_ignore_missing(true)
        .run(&mut connection)
        .await
        .expect("Failed to run migrations");
    connection.close().await.ok();

    url
}

// ── SQLite ────────────────────────────────────────────────────────────────────

#[cfg(feature = "sqlite")]
pub struct TestDb {
    pub pool: DbPool,
    _directory: TempDir,
}

#[cfg(feature = "sqlite")]
impl TestDb {
    pub async fn new() -> Self {
        // Migrate one template once, then copy it for an isolated database.
        // This keeps parallel tests independent without paying migration setup
        // cost for every TestDb::new().
        static TEMPLATE: tokio::sync::OnceCell<Arc<TempDir>> = tokio::sync::OnceCell::const_new();
        let template = TEMPLATE
            .get_or_init(|| async {
                let directory =
                    tempfile::tempdir().expect("Failed to create SQLite template directory");
                let database_path = directory.path().join("template.sqlite");
                let pool = sqlx::sqlite::SqlitePoolOptions::new()
                    .max_connections(1)
                    .connect_with(
                        sqlx::sqlite::SqliteConnectOptions::new()
                            .filename(&database_path)
                            .create_if_missing(true),
                    )
                    .await
                    .expect("Failed to create SQLite template database");
                sqlx::migrate!("./migrations/sqlite")
                    .run(&pool)
                    .await
                    .expect("Failed to run SQLite migrations");
                pool.close().await;
                Arc::new(directory)
            })
            .await
            .clone();

        let directory = tempfile::tempdir().expect("Failed to create SQLite test directory");
        let database_path = directory.path().join("test.sqlite");
        std::fs::copy(template.path().join("template.sqlite"), &database_path)
            .expect("Failed to copy SQLite template database");

        // max_connections(1): SQLite only allows one writer at a time.
        // Using a single connection avoids SQLITE_LOCKED deadlocks when
        // multiple tokio tasks try to write concurrently in tests.
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(&database_path)
                    .create_if_missing(false),
            )
            .await
            .expect("Failed to open copied SQLite database");

        TestDb {
            pool,
            _directory: directory,
        }
    }
}

/// Holds `rule_id` in cooldown for every issue, those that exist and those
/// a digest opens later, so its alerts are recorded and never delivered: no
/// network, and no failed delivery in the process-wide telemetry counters.
pub async fn hold_in_cooldown(pool: &DbPool, rule_id: i32) {
    #[cfg(feature = "sqlite")]
    let statements = [
        format!(
            "INSERT INTO alert_rule_issue_cooldowns (alert_rule_id, issue_id, last_triggered_at) \
             SELECT {rule_id}, id, datetime('now') FROM issues"
        ),
        format!(
            "CREATE TRIGGER hold_in_cooldown_{rule_id} AFTER INSERT ON issues BEGIN \
             INSERT INTO alert_rule_issue_cooldowns (alert_rule_id, issue_id, last_triggered_at) \
             VALUES ({rule_id}, NEW.id, datetime('now')); END"
        ),
    ];
    #[cfg(feature = "postgres")]
    let statements = [
        format!(
            "INSERT INTO alert_rule_issue_cooldowns (alert_rule_id, issue_id, last_triggered_at) \
             SELECT {rule_id}, id, now() FROM issues"
        ),
        format!(
            "CREATE FUNCTION hold_in_cooldown_{rule_id}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
             INSERT INTO alert_rule_issue_cooldowns (alert_rule_id, issue_id, last_triggered_at) \
             VALUES ({rule_id}, NEW.id, now()); RETURN NEW; END $$"
        ),
        format!(
            "CREATE TRIGGER hold_in_cooldown_{rule_id} AFTER INSERT ON issues \
             FOR EACH ROW EXECUTE FUNCTION hold_in_cooldown_{rule_id}()"
        ),
    ];
    for statement in statements {
        // Only an integer is interpolated.
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(pool)
            .await
            .unwrap();
    }
}
