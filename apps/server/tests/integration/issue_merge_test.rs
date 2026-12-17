//! Merging issues, as Sentry's Merge (`handle_merge`): the primary takes the
//! others' events, grouping keys, counts and environments, and their next
//! events digest into it.

use crate::common::{TestDb, null_sourcemap_provider, process_error_event};
use actix_web::test;
use chrono::{DateTime, Duration, Utc};
use rustrak::config::RateLimitConfig;
use rustrak::db::DbPool;
use rustrak::ingest::EventMetadata;
use rustrak::models::{CreateAuthToken, CreateProject, Project};
use rustrak::services::{AuthTokenService, EventService, IssueService, ProjectService};
use serde_json::{Value, json};
use uuid::Uuid;

/// Digests an error event of type `exception_type` at `at`, in
/// `environment`. Returns its issue id.
pub(crate) async fn ingest(
    pool: &DbPool,
    project_id: i32,
    exception_type: &str,
    environment: &str,
    at: DateTime<Utc>,
) -> Uuid {
    let directory = tempfile::TempDir::new().unwrap();
    let event_id = Uuid::new_v4();
    let event = json!({
        "event_id": event_id.simple().to_string(),
        "timestamp": at.timestamp() as f64,
        "platform": "javascript",
        "level": "error",
        "environment": environment,
        "release": format!("app@{}", at.timestamp()),
        "exception": {"values": [{"type": exception_type, "value": "boom"}]}
    });
    crate::common::store_event(
        directory.path(),
        project_id,
        &event_id.simple().to_string(),
        &serde_json::to_vec(&event).unwrap(),
    )
    .await
    .unwrap();
    let limits = RateLimitConfig {
        max_events_per_minute: 1000,
        max_events_per_hour: 10000,
        max_events_per_project_per_minute: 1000,
        max_events_per_project_per_hour: 10000,
    };
    process_error_event(
        pool,
        &EventMetadata {
            event_id: event_id.simple().to_string(),
            project_id,
            ingested_at: at,
            remote_addr: None,
            sent_at: None,
        },
        directory.path(),
        &limits,
        null_sourcemap_provider(),
    )
    .await
    .expect("digest");
    EventService::issue_id_for_event(pool, project_id, event_id)
        .await
        .unwrap()
        .expect("event has an issue")
}

pub(crate) async fn create_project(pool: &DbPool, name: &str) -> Project {
    ProjectService::create(
        pool,
        CreateProject {
            name: name.to_string(),
            slug: None,
            platform: None,
        },
    )
    .await
    .unwrap()
}

pub(crate) async fn create_token(pool: &DbPool) -> String {
    AuthTokenService::create(pool, CreateAuthToken::default())
        .await
        .unwrap()
        .token
}

/// Sends `request` with the token and returns its status and JSON body.
pub(crate) async fn call(pool: &DbPool, token: &str, request: test::TestRequest) -> (u16, Value) {
    let app = crate::common::app(pool).await;
    let response = test::call_service(
        &app,
        request
            .insert_header(("Authorization", format!("Bearer {token}")))
            .to_request(),
    )
    .await;
    let status = response.status().as_u16();
    let body = test::read_body(response).await;
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

pub(crate) async fn merge(
    pool: &DbPool,
    token: &str,
    project_id: i32,
    ids: &[Uuid],
) -> (u16, Value) {
    call(
        pool,
        token,
        test::TestRequest::post()
            .uri(&format!("/api/projects/{project_id}/issues/merge"))
            .set_json(json!({ "ids": ids })),
    )
    .await
}

async fn count(pool: &DbPool, sql: &'static str, issue_id: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(sql)
        .bind(issue_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[actix_web::test]
async fn merge_folds_the_issues_into_the_one_with_the_most_events() {
    let db = TestDb::new().await;
    let project = create_project(&db.pool, "Merge").await;
    let token = create_token(&db.pool).await;
    let start = Utc::now() - Duration::hours(5);
    let primary = ingest(
        &db.pool,
        project.id,
        "TypeError",
        "demo",
        start + Duration::hours(1),
    )
    .await;
    ingest(
        &db.pool,
        project.id,
        "TypeError",
        "demo",
        start + Duration::hours(2),
    )
    .await;
    let child = ingest(&db.pool, project.id, "RangeError", "demo", start).await;
    ingest(
        &db.pool,
        project.id,
        "RangeError",
        "prod",
        start + Duration::hours(3),
    )
    .await;
    ingest(
        &db.pool,
        project.id,
        "RangeError",
        "prod",
        start + Duration::hours(3),
    )
    .await;
    let other = ingest(&db.pool, project.id, "SyntaxError", "demo", start).await;
    // Most events wins: the child has three, the primary two, so name them
    // the other way round from here on.
    let (primary, child) = (child, primary);

    let (status, body) = merge(&db.pool, &token, project.id, &[child, primary]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["parent"], primary.to_string());
    assert_eq!(body["children"], json!([child.to_string()]));

    let merged = IssueService::get_by_id(&db.pool, primary).await.unwrap();
    assert_eq!(merged.digested_event_count, 5);
    assert_eq!(merged.stored_event_count, 5);
    assert_eq!(merged.first_seen.timestamp(), start.timestamp());
    assert_eq!(
        merged.last_seen.timestamp(),
        (start + Duration::hours(3)).timestamp()
    );
    assert_eq!(merged.first_release, format!("app@{}", start.timestamp()));
    assert!(IssueService::get_by_id(&db.pool, child).await.is_err());
    assert_eq!(
        IssueService::get_by_id(&db.pool, other)
            .await
            .unwrap()
            .digested_event_count,
        1,
        "an issue not named is left alone"
    );

    let events = "SELECT COUNT(*) FROM events WHERE issue_id = $1";
    assert_eq!(count(&db.pool, events, primary).await, 5);
    let groupings = "SELECT COUNT(*) FROM groupings WHERE issue_id = $1";
    assert_eq!(count(&db.pool, groupings, primary).await, 2);
    let demo = sqlx::query_scalar::<_, i32>(
        "SELECT event_count FROM issue_environments WHERE issue_id = $1 AND environment = 'demo'",
    )
    .bind(primary)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(demo, 3, "both issues' demo events add up");

    // The activity says what went in, since those issues are gone.
    let (status, activity) = call(
        &db.pool,
        &token,
        test::TestRequest::get().uri(&format!(
            "/api/projects/{}/issues/{primary}/activity",
            project.id
        )),
    )
    .await;
    assert_eq!(status, 200);
    let entries = activity
        .as_array()
        .or_else(|| activity["items"].as_array())
        .expect("activity list");
    let merge_entry = entries
        .iter()
        .find(|entry| entry["type"] == "merge")
        .expect("a merge activity");
    let data: Value = serde_json::from_str(merge_entry["data"].as_str().unwrap()).unwrap();
    assert_eq!(data["issues"].as_array().unwrap().len(), 1);
    assert_eq!(data["issues"][0]["id"], child.to_string());
    assert!(
        data["issues"][0]["title"]
            .as_str()
            .unwrap()
            .starts_with("TypeError")
    );

    // The child's grouping key is the primary's now.
    let next = ingest(&db.pool, project.id, "TypeError", "demo", Utc::now()).await;
    assert_eq!(next, primary);
    assert_eq!(
        IssueService::get_by_id(&db.pool, primary)
            .await
            .unwrap()
            .digested_event_count,
        6
    );
}

#[actix_web::test]
async fn merge_needs_two_issues_of_the_project() {
    let db = TestDb::new().await;
    let project = create_project(&db.pool, "Mine").await;
    let elsewhere = create_project(&db.pool, "Theirs").await;
    let token = create_token(&db.pool).await;
    let now = Utc::now();
    let mine = ingest(&db.pool, project.id, "TypeError", "demo", now).await;
    let theirs = ingest(&db.pool, elsewhere.id, "RangeError", "demo", now).await;

    let (status, body) = merge(&db.pool, &token, project.id, &[mine, theirs]).await;
    assert_eq!(status, 400, "{body}");
    let (status, _) = merge(&db.pool, &token, project.id, &[mine, mine]).await;
    assert_eq!(status, 400, "the same issue twice is one issue");
    assert!(IssueService::get_by_id(&db.pool, theirs).await.is_ok());
    assert!(IssueService::get_by_id(&db.pool, mine).await.is_ok());
}

#[actix_web::test]
async fn sentry_endpoint_merges_by_numeric_id() {
    let db = TestDb::new().await;
    let project = create_project(&db.pool, "Sentryish").await;
    let token = create_token(&db.pool).await;
    let now = Utc::now();
    let first = ingest(&db.pool, project.id, "TypeError", "demo", now).await;
    ingest(&db.pool, project.id, "TypeError", "demo", now).await;
    let second = ingest(&db.pool, project.id, "RangeError", "demo", now).await;
    let first_numeric = IssueService::get_by_id(&db.pool, first)
        .await
        .unwrap()
        .numeric_id;
    let second_numeric = IssueService::get_by_id(&db.pool, second)
        .await
        .unwrap()
        .numeric_id;
    let uri = format!(
        "/api/0/projects/org/{}/issues/?id={first_numeric}&id={second_numeric}",
        project.slug
    );

    let (status, _) = call(
        &db.pool,
        &token,
        test::TestRequest::put()
            .uri(&uri)
            .set_json(json!({ "status": "resolved" })),
    )
    .await;
    assert_eq!(status, 400, "only merge is served there");

    let (status, body) = call(
        &db.pool,
        &token,
        test::TestRequest::put()
            .uri(&uri)
            .set_json(json!({ "merge": 1 })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!({"merge": {"parent": first_numeric.to_string(), "children": [second_numeric.to_string()]}})
    );
    assert!(IssueService::get_by_id(&db.pool, second).await.is_err());
}
