//! Moving the fork's own session replays aside (Valuya fork) leaves alone a
//! database that never held them.

use crate::common::TestDb;
use rustrak::db::legacy_replays;

#[actix_web::test]
async fn a_database_without_the_forks_replays_is_left_alone() {
    let db = TestDb::new().await;
    legacy_replays::reconcile(&db.pool)
        .await
        .expect("a database upstream's migrations ran on");

    // What the server finds the first time it starts.
    sqlx::query("DROP TABLE _sqlx_migrations")
        .execute(&db.pool)
        .await
        .unwrap();
    legacy_replays::reconcile(&db.pool)
        .await
        .expect("a database no migration ran on");
}
