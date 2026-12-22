//! Unmerging part of an issue, as Sentry's unmerge: the hashes named leave
//! for a new issue, with their events, counts and environments, and their
//! next events land there.

use super::issue_merge_test::{call, create_project, create_token, ingest, merge};
use actix_web::test;
use chrono::{Duration, Utc};
use rustrak::db::DbPool;
use rustrak::services::IssueService;
use serde_json::{Value, json};
use uuid::Uuid;

/// The grouping hash of the issue's events of type `exception_type`.
async fn hash_of(pool: &DbPool, issue_id: Uuid, exception_type: &str) -> String {
    sqlx::query_scalar::<_, String>(
        "SELECT g.grouping_key_hash FROM groupings g JOIN events e ON e.grouping_id = g.id \
         WHERE g.issue_id = $1 AND e.calculated_type = $2 LIMIT 1",
    )
    .bind(issue_id)
    .bind(exception_type)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn unmerge(
    pool: &DbPool,
    token: &str,
    project_id: i32,
    issue_id: Uuid,
    hashes: &[String],
) -> (u16, Value) {
    call(
        pool,
        token,
        test::TestRequest::post()
            .uri(&format!(
                "/api/projects/{project_id}/issues/{issue_id}/unmerge"
            ))
            .set_json(json!({ "hashes": hashes })),
    )
    .await
}

async fn environment_count(pool: &DbPool, issue_id: Uuid, environment: &str) -> Option<i32> {
    sqlx::query_scalar::<_, i32>(
        "SELECT event_count FROM issue_environments WHERE issue_id = $1 AND environment = $2",
    )
    .bind(issue_id)
    .bind(environment)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn activity(
    pool: &DbPool,
    token: &str,
    project_id: i32,
    issue_id: Uuid,
    kind: &str,
) -> Value {
    let (status, body) = call(
        pool,
        token,
        test::TestRequest::get().uri(&format!(
            "/api/projects/{project_id}/issues/{issue_id}/activity"
        )),
    )
    .await;
    assert_eq!(status, 200);
    let entries = body
        .as_array()
        .or_else(|| body["items"].as_array())
        .expect("activity list")
        .clone();
    let entry = entries
        .into_iter()
        .find(|entry| entry["type"] == kind)
        .unwrap_or_else(|| panic!("a {kind} activity"));
    serde_json::from_str(entry["data"].as_str().unwrap()).unwrap()
}

#[actix_web::test]
async fn unmerge_moves_the_hashes_to_a_new_issue() {
    let db = crate::common::TestDb::new().await;
    let project = create_project(&db.pool, "Unmerge").await;
    let token = create_token(&db.pool).await;
    let start = Utc::now() - Duration::hours(5);
    let kept = ingest(&db.pool, project.id, "TypeError", "demo", start).await;
    ingest(
        &db.pool,
        project.id,
        "TypeError",
        "demo",
        start + Duration::hours(1),
    )
    .await;
    let other = ingest(
        &db.pool,
        project.id,
        "RangeError",
        "prod",
        start + Duration::hours(2),
    )
    .await;
    let (status, _) = merge(&db.pool, &token, project.id, &[kept, other]).await;
    assert_eq!(status, 200);
    let range_hash = hash_of(&db.pool, kept, "RangeError").await;

    let (status, body) = unmerge(
        &db.pool,
        &token,
        project.id,
        kept,
        std::slice::from_ref(&range_hash),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["source"], kept.to_string());
    let destination: Uuid = body["destination"].as_str().unwrap().parse().unwrap();
    assert_ne!(destination, other, "a new issue, not the one merged away");

    let source = IssueService::get_by_id(&db.pool, kept).await.unwrap();
    assert_eq!(source.digested_event_count, 2);
    assert_eq!(
        source.last_seen.timestamp(),
        (start + Duration::hours(1)).timestamp()
    );
    let new = IssueService::get_by_id(&db.pool, destination)
        .await
        .unwrap();
    assert_eq!(new.calculated_type, "RangeError");
    assert_eq!(new.digested_event_count, 1);
    assert_eq!(
        new.first_seen.timestamp(),
        (start + Duration::hours(2)).timestamp()
    );
    assert_eq!(new.status, "unresolved");

    let events = "SELECT COUNT(*) FROM events WHERE issue_id = $1";
    for (issue, expected) in [(kept, 2), (destination, 1)] {
        let count: i64 = sqlx::query_scalar(events)
            .bind(issue)
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(count, expected);
    }
    assert_eq!(
        environment_count(&db.pool, destination, "prod").await,
        Some(1)
    );
    assert_eq!(
        environment_count(&db.pool, kept, "prod").await,
        None,
        "the source saw nothing else there"
    );
    assert_eq!(environment_count(&db.pool, kept, "demo").await, Some(2));

    let left = activity(&db.pool, &token, project.id, kept, "unmerge_source").await;
    assert_eq!(left["id"], destination.to_string());
    assert_eq!(left["fingerprints"], json!([range_hash]));
    let arrived = activity(
        &db.pool,
        &token,
        project.id,
        destination,
        "unmerge_destination",
    )
    .await;
    assert_eq!(arrived["id"], kept.to_string());
    assert_eq!(arrived["count"], 1);

    // The hash is the new issue's now.
    let next = ingest(&db.pool, project.id, "RangeError", "prod", Utc::now()).await;
    assert_eq!(next, destination);
}

#[actix_web::test]
async fn unmerge_refuses_what_it_cannot_split() {
    let db = crate::common::TestDb::new().await;
    let project = create_project(&db.pool, "Refusals").await;
    let token = create_token(&db.pool).await;
    let now = Utc::now();
    let single = ingest(&db.pool, project.id, "TypeError", "demo", now).await;
    let elsewhere = ingest(&db.pool, project.id, "RangeError", "demo", now).await;
    let own = hash_of(&db.pool, single, "TypeError").await;
    let foreign = hash_of(&db.pool, elsewhere, "RangeError").await;

    let (status, _) = unmerge(&db.pool, &token, project.id, single, &[own]).await;
    assert_eq!(status, 400, "every hash of the issue");
    let (status, _) = unmerge(&db.pool, &token, project.id, single, &[foreign]).await;
    assert_eq!(status, 400, "a hash of another issue");
    let (status, _) = unmerge(&db.pool, &token, project.id, single, &[]).await;
    assert_eq!(status, 400, "no hash");
    let (status, _) = unmerge(&db.pool, &token, project.id, Uuid::new_v4(), &[]).await;
    assert_eq!(status, 400, "the body is checked before the issue");
    assert_eq!(
        IssueService::get_by_id(&db.pool, single)
            .await
            .unwrap()
            .digested_event_count,
        1
    );
}

#[actix_web::test]
async fn sentry_endpoint_unmerges_by_hash() {
    let db = crate::common::TestDb::new().await;
    let project = create_project(&db.pool, "Sentryish").await;
    let token = create_token(&db.pool).await;
    let now = Utc::now();
    let kept = ingest(&db.pool, project.id, "TypeError", "demo", now).await;
    ingest(&db.pool, project.id, "TypeError", "demo", now).await;
    let other = ingest(&db.pool, project.id, "RangeError", "demo", now).await;
    let (status, _) = merge(&db.pool, &token, project.id, &[kept, other]).await;
    assert_eq!(status, 200);
    let range_hash = hash_of(&db.pool, kept, "RangeError").await;
    let numeric_id = IssueService::get_by_id(&db.pool, kept)
        .await
        .unwrap()
        .numeric_id;

    let (status, _) = call(
        &db.pool,
        &token,
        test::TestRequest::delete().uri(&format!(
            "/api/0/issues/{numeric_id}/hashes/?id={range_hash}"
        )),
    )
    .await;
    assert_eq!(status, 202);
    assert_eq!(
        IssueService::get_by_id(&db.pool, kept)
            .await
            .unwrap()
            .digested_event_count,
        2
    );
    let moved: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM groupings \
         WHERE project_id = $3 AND grouping_key_hash = $1 AND issue_id <> $2",
    )
    .bind(&range_hash)
    .bind(kept)
    .bind(project.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(moved, 1);
}

/// The issue each of the project's replay errors points at, by the type of
/// its event.
async fn replay_error_issues(pool: &DbPool, project_id: i32) -> Vec<(String, Uuid)> {
    sqlx::query_as::<_, (String, Uuid)>(
        "SELECT e.calculated_type, r.issue_id FROM replay_errors r \
         JOIN events e ON e.id = r.event_id WHERE r.project_id = $1 \
         ORDER BY e.calculated_type",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[actix_web::test]
async fn merge_and_unmerge_carry_the_replays_errors() {
    let db = crate::common::TestDb::new().await;
    let project = create_project(&db.pool, "Replays").await;
    let token = create_token(&db.pool).await;
    let start = Utc::now() - Duration::hours(2);
    let kept = ingest(&db.pool, project.id, "TypeError", "demo", start).await;
    ingest(
        &db.pool,
        project.id,
        "TypeError",
        "demo",
        start + Duration::minutes(1),
    )
    .await;
    let other = ingest(
        &db.pool,
        project.id,
        "RangeError",
        "demo",
        start + Duration::minutes(2),
    )
    .await;
    // Every event was sent while one replay was recording.
    sqlx::query(
        "INSERT INTO replay_errors (event_id, project_id, replay_id, issue_id, is_error) \
         SELECT id, project_id, $1, issue_id, TRUE FROM events WHERE project_id = $2",
    )
    .bind(Uuid::new_v4())
    .bind(project.id)
    .execute(&db.pool)
    .await
    .unwrap();

    let (status, _) = merge(&db.pool, &token, project.id, &[kept, other]).await;
    assert_eq!(status, 200);
    let errors = replay_error_issues(&db.pool, project.id).await;
    assert_eq!(errors.len(), 3);
    assert!(
        errors.iter().all(|(_, issue)| *issue == kept),
        "the merged issue lists the replay of every event: {errors:?}"
    );

    let range_hash = hash_of(&db.pool, kept, "RangeError").await;
    let (status, body) = unmerge(&db.pool, &token, project.id, kept, &[range_hash]).await;
    assert_eq!(status, 200, "{body}");
    let destination: Uuid = body["destination"].as_str().unwrap().parse().unwrap();
    let errors = replay_error_issues(&db.pool, project.id).await;
    assert_eq!(
        errors,
        vec![
            ("RangeError".to_string(), destination),
            ("TypeError".to_string(), kept),
            ("TypeError".to_string(), kept),
        ],
        "each replay error follows its event"
    );
}
