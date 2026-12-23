//! Moving the fork's own session replays aside (Valuya fork) leaves alone a
//! database that never held them. On SQLite it does nothing at all.
#![cfg(feature = "postgres")]

use crate::common::TestDb;
use rustrak::db::legacy_replays;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

#[actix_web::test]
async fn a_migrated_database_without_the_forks_replays_is_left_alone() {
    let db = TestDb::new().await;
    legacy_replays::reconcile(&db.pool).await.unwrap();
}

/// What the server finds the first time it starts. An empty schema stands
/// for the empty database, so other tests keep their tables.
#[actix_web::test]
async fn a_database_no_migration_ran_on_is_left_alone() {
    let db = TestDb::new().await;
    let schema = format!("empty_{}", Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&db.pool)
        .await
        .unwrap();
    let options = db.pool.connect_options().as_ref().clone();
    let empty = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap();

    legacy_replays::reconcile(&empty).await.unwrap();
}
