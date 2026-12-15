//! Session Replay (#121): ingest of `replay_event` + `replay_recording`, the
//! replays API, the link from errors, and retention.

use std::io::Write;

use actix_web::dev::{Service, ServiceResponse};
use actix_web::test;
use flate2::{Compression, write::ZlibEncoder};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::common::{TestDb, create_ingest_project, create_test_token};

const CLIENT: &str = "203.0.113.7";

struct Project {
    id: i32,
    key: String,
    token: String,
}

async fn project(db: &TestDb, name: &str) -> Project {
    let (id, key) = create_ingest_project(&db.pool, name).await;
    Project {
        id,
        key,
        token: create_test_token(&db.pool).await,
    }
}

/// rrweb events for one segment: a meta event, then a full snapshot on
/// segment 0 or a mouse move after it.
fn rrweb(segment: u16, at_ms: i64) -> Vec<u8> {
    let events = if segment == 0 {
        json!([
            {"type": 4, "data": {"href": "https://app.test/cart", "width": 1280, "height": 720}, "timestamp": at_ms},
            {"type": 2, "data": {"node": {"type": 0, "id": 1, "childNodes": []}, "initialOffset": {"left": 0, "top": 0}}, "timestamp": at_ms + 1},
        ])
    } else {
        json!([{"type": 3, "data": {"source": 1, "positions": [{"x": 10, "y": 20, "id": 1, "timeOffset": 0}]}, "timestamp": at_ms}])
    };
    serde_json::to_vec(&events).unwrap()
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(data).unwrap();
    z.finish().unwrap()
}

struct Segment {
    replay_id: Uuid,
    segment_id: u16,
    /// The recording header's own segment id, when it should differ.
    header_segment_id: Option<u16>,
    start: f64,
    at: f64,
    error_ids: Vec<String>,
    replay_type: &'static str,
    url: &'static str,
    user: Value,
    /// The rrweb events to send instead of [`rrweb`]'s.
    events: Option<Vec<u8>>,
}

impl Segment {
    fn new(replay_id: Uuid, segment_id: u16, start: f64) -> Self {
        Self {
            replay_id,
            segment_id,
            header_segment_id: None,
            start,
            at: start + 5.0 * f64::from(segment_id + 1),
            error_ids: vec![],
            replay_type: "session",
            url: "https://app.test/cart",
            user: json!({"id": "42", "ip_address": "{{auto}}"}),
            events: None,
        }
    }

    /// The envelope the browser SDK sends: both items, the recording zlib.
    fn envelope(&self) -> Vec<u8> {
        let id = self.replay_id.simple().to_string();
        let event = json!({
            "type": "replay_event",
            "replay_id": id,
            "event_id": id,
            "replay_type": self.replay_type,
            "segment_id": self.segment_id,
            "replay_start_timestamp": self.start,
            "timestamp": self.at,
            "urls": [self.url],
            "error_ids": self.error_ids,
            "trace_ids": ["905aef2282af5fe2ab2c93aa7a340521"],
            "platform": "javascript",
            "environment": "production",
            "release": "shop@1.2.3",
            "user": self.user,
            "contexts": {"browser": {"name": "Firefox", "version": "133.0"}, "os": {"name": "Linux"}},
            "sdk": {"name": "sentry.javascript.react", "version": "10.30.0"},
        })
        .to_string();
        let mut recording = format!(
            "{{\"segment_id\":{}}}\n",
            self.header_segment_id.unwrap_or(self.segment_id)
        )
        .into_bytes();
        let events = self
            .events
            .clone()
            .unwrap_or_else(|| rrweb(self.segment_id, (self.at * 1000.0) as i64));
        recording.extend(zlib(&events));
        let mut out = format!(
            "{{\"event_id\":\"{id}\",\"sent_at\":\"{}\"}}\n",
            chrono::Utc::now().to_rfc3339()
        )
        .into_bytes();
        out.extend(format!("{{\"type\":\"replay_event\",\"length\":{}}}\n", event.len()).bytes());
        out.extend(event.bytes());
        out.push(b'\n');
        out.extend(
            format!(
                "{{\"type\":\"replay_recording\",\"length\":{}}}\n",
                recording.len()
            )
            .bytes(),
        );
        out.extend(recording);
        out.push(b'\n');
        out
    }
}

async fn send<S>(app: &S, project: &Project, envelope: Vec<u8>)
where
    S: Service<actix_http::Request, Response = ServiceResponse, Error = actix_web::Error>,
{
    let req = test::TestRequest::post()
        .uri(&format!(
            "/api/{}/envelope/?sentry_key={}&sentry_version=7",
            project.id, project.key
        ))
        .insert_header(("X-Forwarded-For", CLIENT))
        .set_payload(envelope)
        .to_request();
    let resp = test::call_service(app, req).await;
    assert_eq!(resp.status(), 200);
}

async fn get<S>(app: &S, project: &Project, path: &str) -> (u16, Value)
where
    S: Service<actix_http::Request, Response = ServiceResponse, Error = actix_web::Error>,
{
    let req = test::TestRequest::get()
        .uri(&format!("/api/projects/{}{path}", project.id))
        .insert_header(("Authorization", format!("Bearer {}", project.token)))
        .to_request();
    let resp = test::call_service(app, req).await;
    let status = resp.status().as_u16();
    let body = test::read_body(resp).await;
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn count(db: &TestDb, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

const START: f64 = 1_765_000_000.0;

#[actix_web::test]
async fn a_segment_is_stored_and_served_back_as_sent() {
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;
    let replay_id = Uuid::new_v4();
    send(&app, &project, Segment::new(replay_id, 0, START).envelope()).await;

    let (status, list) = get(&app, &project, "/replays").await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["total_count"], 1);
    let replay = &list["items"][0];
    assert_eq!(replay["id"], replay_id.to_string());
    assert_eq!(replay["replay_type"], "session");
    assert_eq!(replay["segment_count"], 1);
    assert_eq!(replay["environment"], "production");
    assert_eq!(replay["release"], "shop@1.2.3");
    assert_eq!(replay["browser_name"], "Firefox");
    assert_eq!(replay["user"]["id"], "42");
    assert_eq!(
        replay["user"]["ip_address"], CLIENT,
        "{{{{auto}}}} is the client"
    );
    assert_eq!(replay["urls"], json!(["https://app.test/cart"]));
    assert_eq!(replay["duration_seconds"], 5);

    let (status, detail) = get(&app, &project, &format!("/replays/{replay_id}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["segments"][0]["segment_id"], 0);
    let sent = rrweb(0, ((START + 5.0) * 1000.0) as i64);
    assert_eq!(detail["segments"][0]["raw_size"], sent.len());

    let (status, events) = get(&app, &project, &format!("/replays/{replay_id}/segments/0")).await;
    assert_eq!(status, 200);
    assert_eq!(events, serde_json::from_slice::<Value>(&sent).unwrap());
}

#[actix_web::test]
async fn a_browser_that_takes_zstd_gets_the_stored_frame() {
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;
    let replay_id = Uuid::new_v4();
    send(&app, &project, Segment::new(replay_id, 0, START).envelope()).await;

    let req = test::TestRequest::get()
        .uri(&format!(
            "/api/projects/{}/replays/{replay_id}/segments/0",
            project.id
        ))
        .insert_header(("Authorization", format!("Bearer {}", project.token)))
        .insert_header(("Accept-Encoding", "gzip, deflate, br, zstd"))
        .to_request();
    let resp = test::call_service(&app, req).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("content-encoding").unwrap(), "zstd");
    let body = test::read_body(resp).await;
    let json: Value = serde_json::from_slice(&zstd::decode_all(&body[..]).unwrap()).unwrap();
    assert_eq!(json[0]["type"], 4);
}

#[actix_web::test]
async fn segments_merge_in_any_order_and_a_resend_changes_nothing() {
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;
    let replay_id = Uuid::new_v4();
    let error = Uuid::new_v4().simple().to_string();

    let mut second = Segment::new(replay_id, 1, START);
    second.error_ids = vec![error.clone()];
    send(&app, &project, second.envelope()).await;
    send(&app, &project, Segment::new(replay_id, 0, START).envelope()).await;
    send(&app, &project, second.envelope()).await;

    let (_, detail) = get(&app, &project, &format!("/replays/{replay_id}")).await;
    assert_eq!(detail["segment_count"], 2, "{detail}");
    assert_eq!(detail["segments"].as_array().unwrap().len(), 2);
    assert_eq!(detail["error_ids"], json!([error]));
    assert_eq!(detail["duration_seconds"], 10);
    assert_eq!(count(&db, "replay_segments").await, 2);

    let (_, list) = get(&app, &project, "/replays?with_errors=true").await;
    assert_eq!(list["total_count"], 1);
    let (_, list) = get(&app, &project, "/replays?environment=staging").await;
    assert_eq!(list["total_count"], 0);
}

#[actix_web::test]
async fn a_malformed_pair_is_dropped_and_its_siblings_kept() {
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;

    // The recording's header says another segment than its event.
    let mut segment = Segment::new(Uuid::new_v4(), 0, START);
    segment.header_segment_id = Some(1);
    send(&app, &project, segment.envelope()).await;
    // An unknown replay type.
    let mut segment = Segment::new(Uuid::new_v4(), 0, START);
    segment.replay_type = "video";
    send(&app, &project, segment.envelope()).await;

    assert_eq!(count(&db, "replays").await, 0);
    assert_eq!(count(&db, "replay_segments").await, 0);
}

#[actix_web::test]
async fn a_replay_id_stays_with_the_project_that_sent_it_first() {
    let db = TestDb::new().await;
    let first = project(&db, "First").await;
    let second = project(&db, "Second").await;
    let app = crate::common::app(&db.pool).await;
    let replay_id = Uuid::new_v4();
    send(&app, &first, Segment::new(replay_id, 0, START).envelope()).await;
    send(&app, &second, Segment::new(replay_id, 1, START).envelope()).await;

    let (_, detail) = get(&app, &first, &format!("/replays/{replay_id}")).await;
    assert_eq!(detail["segment_count"], 1);
    let (status, _) = get(&app, &second, &format!("/replays/{replay_id}")).await;
    assert_eq!(status, 404);
    let (status, _) = get(&app, &second, &format!("/replays/{replay_id}/segments/0")).await;
    assert_eq!(status, 404);
}

#[actix_web::test]
async fn a_project_that_turned_replays_off_stores_none() {
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;
    let req = test::TestRequest::patch()
        .uri(&format!("/api/projects/{}", project.id))
        .insert_header(("Authorization", format!("Bearer {}", project.token)))
        .set_json(json!({"disabled_products": ["replays"]}))
        .to_request();
    let resp = test::call_service(&app, req).await;
    assert_eq!(resp.status(), 200);

    send(
        &app,
        &project,
        Segment::new(Uuid::new_v4(), 0, START).envelope(),
    )
    .await;
    assert_eq!(count(&db, "replays").await, 0);
}

#[actix_web::test]
async fn a_project_that_stores_no_address_keeps_none_for_its_replays() {
    let db = TestDb::new().await;
    let project = project(&db, "Private").await;
    let app = crate::common::app(&db.pool).await;
    let req = test::TestRequest::patch()
        .uri(&format!("/api/projects/{}", project.id))
        .insert_header(("Authorization", format!("Bearer {}", project.token)))
        .set_json(json!({"scrub_ip_addresses": true}))
        .to_request();
    assert_eq!(test::call_service(&app, req).await.status(), 200);

    let replay_id = Uuid::new_v4();
    send(&app, &project, Segment::new(replay_id, 0, START).envelope()).await;
    let (_, detail) = get(&app, &project, &format!("/replays/{replay_id}")).await;
    assert_eq!(detail["user"]["ip_address"], Value::Null, "{detail}");
    assert_eq!(detail["user"]["id"], "42");
}

/// A page a user typed secrets into: a card number in a text node, a token
/// in an attribute, a password in a fetched URL, an address in a message.
fn secrets() -> Value {
    json!([
        {"type": 2, "data": {"node": {"type": 0, "id": 1, "childNodes": [
            {"type": 2, "id": 2, "tagName": "input", "attributes": {"data-auth-token": "abc123", "placeholder": "Card"}, "childNodes": []},
            {"type": 3, "id": 3, "textContent": "Paid with 4111 1111 1111 1111"}
        ]}, "initialOffset": {"left": 0, "top": 0}}, "timestamp": 1_765_000_005_000_i64},
        {"type": 5, "data": {"tag": "performanceSpan", "payload": {"op": "resource.fetch", "description": "https://ada:hunter2@api.app.test/orders", "data": {"from": "198.51.100.4"}}}, "timestamp": 1_765_000_005_100_i64}
    ])
}

async fn stored_events<S>(app: &S, project: &Project, secret_url: bool) -> (Value, Value)
where
    S: Service<actix_http::Request, Response = ServiceResponse, Error = actix_web::Error>,
{
    let replay_id = Uuid::new_v4();
    let mut segment = Segment::new(replay_id, 0, START);
    segment.events = Some(serde_json::to_vec(&secrets()).unwrap());
    if secret_url {
        segment.url = "https://ada:hunter2@app.test/cart";
    }
    send(app, project, segment.envelope()).await;
    let (_, detail) = get(app, project, &format!("/replays/{replay_id}")).await;
    let (status, events) = get(app, project, &format!("/replays/{replay_id}/segments/0")).await;
    assert_eq!(status, 200, "{events}");
    (detail, events)
}

#[actix_web::test]
async fn a_recording_is_stored_scrubbed_unless_the_project_turns_it_off() {
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;
    let (status, settings) = get(&app, &project, "").await;
    assert_eq!(status, 200);
    assert_eq!(settings["scrub_replays"], true, "on by default");

    let (detail, events) = stored_events(&app, &project, true).await;
    let page = &events[0]["data"]["node"]["childNodes"];
    assert_eq!(page[0]["attributes"]["data-auth-token"], "[Filtered]");
    assert_eq!(page[0]["attributes"]["placeholder"], "Card");
    assert_eq!(page[1]["textContent"], "Paid with [Filtered]");
    let fetch = &events[1]["data"]["payload"];
    assert_eq!(
        fetch["description"],
        "https://[Filtered]@api.app.test/orders"
    );
    assert_eq!(
        fetch["data"]["from"], "198.51.100.4",
        "addresses go only when the project stores none"
    );
    assert_eq!(detail["urls"], json!(["https://[Filtered]@app.test/cart"]));
    assert_eq!(detail["user"]["id"], "42", "who the user is stays");

    let req = test::TestRequest::patch()
        .uri(&format!("/api/projects/{}", project.id))
        .insert_header(("Authorization", format!("Bearer {}", project.token)))
        .set_json(json!({"scrub_ip_addresses": true}))
        .to_request();
    assert_eq!(test::call_service(&app, req).await.status(), 200);
    let (_, events) = stored_events(&app, &project, false).await;
    assert_eq!(events[1]["data"]["payload"]["data"]["from"], "[Filtered]");

    let req = test::TestRequest::patch()
        .uri(&format!("/api/projects/{}", project.id))
        .insert_header(("Authorization", format!("Bearer {}", project.token)))
        .set_json(json!({"scrub_replays": false}))
        .to_request();
    let response = test::call_service(&app, req).await;
    assert_eq!(response.status(), 200);
    let (detail, events) = stored_events(&app, &project, true).await;
    assert_eq!(events, secrets(), "stored as sent");
    assert_eq!(detail["urls"], json!(["https://ada:hunter2@app.test/cart"]));
}

#[actix_web::test]
async fn an_error_in_a_replay_links_its_issue_and_the_replay() {
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;
    let replay_id = Uuid::new_v4();
    send(&app, &project, Segment::new(replay_id, 0, START).envelope()).await;

    let event_id = Uuid::new_v4().simple().to_string();
    let event = json!({
        "event_id": event_id,
        "timestamp": chrono::Utc::now().timestamp() as f64,
        "platform": "javascript",
        "level": "error",
        "exception": {"values": [{"type": "TypeError", "value": "cart is undefined"}]},
        "contexts": {"replay": {"replay_id": replay_id.simple().to_string()}},
        "tags": {"replayId": replay_id.simple().to_string()},
    })
    .to_string();
    let envelope = format!(
        "{{\"event_id\":\"{event_id}\"}}\n{{\"type\":\"event\",\"length\":{}}}\n{event}\n",
        event.len()
    );
    send(&app, &project, envelope.into_bytes()).await;
    let issue_id: Uuid = crate::common::eventually(|| async {
        sqlx::query_scalar("SELECT issue_id FROM events WHERE project_id = $1")
            .bind(project.id)
            .fetch_optional(&db.pool)
            .await
            .unwrap()
    })
    .await;

    let (status, replays) = get(&app, &project, &format!("/issues/{issue_id}/replays")).await;
    assert_eq!(status, 200, "{replays}");
    assert_eq!(replays.as_array().unwrap().len(), 1);
    assert_eq!(replays[0]["id"], replay_id.to_string());

    let (_, detail) = get(&app, &project, &format!("/replays/{replay_id}")).await;
    assert_eq!(detail["events"][0]["issue_id"], issue_id.to_string());
    assert_eq!(detail["events"][0]["title"], "TypeError: cart is undefined");
}

#[actix_web::test]
async fn deleting_a_replay_takes_its_recordings() {
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;
    let replay_id = Uuid::new_v4();
    send(&app, &project, Segment::new(replay_id, 0, START).envelope()).await;
    send(&app, &project, Segment::new(replay_id, 1, START).envelope()).await;

    let req = test::TestRequest::delete()
        .uri(&format!("/api/projects/{}/replays/{replay_id}", project.id))
        .insert_header(("Authorization", format!("Bearer {}", project.token)))
        .to_request();
    assert_eq!(test::call_service(&app, req).await.status(), 204);
    assert_eq!(count(&db, "replays").await, 0);
    assert_eq!(count(&db, "replay_segments").await, 0);
}

#[actix_web::test]
async fn a_viewer_watches_replays_but_cannot_delete_them() {
    use rustrak::models::UserRole;
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;
    let replay_id = Uuid::new_v4();
    send(&app, &project, Segment::new(replay_id, 0, START).envelope()).await;
    let viewer = crate::common::seed_user(&db.pool, "viewer@example.test", UserRole::Member).await;
    crate::common::grant_project_role(&db.pool, project.id, viewer.id, "Viewer")
        .await
        .unwrap();
    let token = crate::common::token_for(&db.pool, viewer.id).await;

    let call =
        |req: test::TestRequest| req.insert_header(("Authorization", format!("Bearer {token}")));
    let path = format!("/api/projects/{}/replays/{replay_id}", project.id);
    let resp =
        test::call_service(&app, call(test::TestRequest::get().uri(&path)).to_request()).await;
    assert_eq!(resp.status(), 200);
    let resp = test::call_service(
        &app,
        call(test::TestRequest::delete().uri(&path)).to_request(),
    )
    .await;
    assert_eq!(resp.status(), 403);
}

#[actix_web::test]
async fn a_cleanup_deletes_replays_that_ended_before_its_window() {
    use rustrak::models::storage::CleanupFilter;
    use rustrak::services::storage::StorageService;
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;
    let old = Uuid::new_v4();
    let recent = Uuid::new_v4();
    // START is in December 2025: more than 30 days before any run of this.
    send(&app, &project, Segment::new(old, 0, START).envelope()).await;
    let now = chrono::Utc::now().timestamp() as f64;
    send(
        &app,
        &project,
        Segment::new(recent, 0, now - 60.0).envelope(),
    )
    .await;

    // Replays are their own kind: a purge that leaves them out leaves them.
    let without = CleanupFilter {
        include_replays: false,
        ..CleanupFilter::all()
    };
    StorageService::execute_cleanup(&db.pool, 30, Some(project.id), without)
        .await
        .unwrap();
    assert_eq!(count(&db, "replays").await, 2);

    StorageService::execute_cleanup(&db.pool, 30, Some(project.id), CleanupFilter::all())
        .await
        .unwrap();
    let left: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM replays")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(left, vec![recent]);
    assert_eq!(count(&db, "replay_segments").await, 1);
}

/// The ids of a replay list, in the order it came.
async fn listed<S>(app: &S, project: &Project, query: &str) -> Vec<Uuid>
where
    S: Service<actix_http::Request, Response = ServiceResponse, Error = actix_web::Error>,
{
    let (status, list) = get(app, project, &format!("/replays?{query}")).await;
    assert_eq!(status, 200, "{list}");
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().parse().unwrap())
        .collect()
}

#[actix_web::test]
async fn replays_filter_by_url_and_user_and_sort_by_duration_and_errors() {
    let db = TestDb::new().await;
    let project = project(&db, "Shop").await;
    let app = crate::common::app(&db.pool).await;
    let error = || Uuid::new_v4().simple().to_string();
    let (long, short, middle) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());

    // Started first, ran 15 s, no errors, user 42 on /cart.
    for segment in 0..3 {
        send(
            &app,
            &project,
            Segment::new(long, segment, START).envelope(),
        )
        .await;
    }
    // Started second, ran 5 s, two errors, Ada on /checkout.
    let mut s = Segment::new(short, 0, START + 100.0);
    s.error_ids = vec![error(), error()];
    s.url = "https://app.test/Checkout?step=2";
    s.user = json!({"id": "a1", "email": "ada@example.com", "ip_address": "203.0.113.9"});
    send(&app, &project, s.envelope()).await;
    // Started last, ran 10 s, one error (seen by both segments).
    let seen = error();
    for segment in 0..2 {
        let mut s = Segment::new(middle, segment, START + 200.0);
        s.error_ids = vec![seen.clone()];
        s.user = json!({"id": "7", "username": "grace"});
        send(&app, &project, s.envelope()).await;
    }

    assert_eq!(listed(&app, &project, "").await, [middle, short, long]);
    assert_eq!(
        listed(&app, &project, "order=asc").await,
        [long, short, middle]
    );
    assert_eq!(
        listed(&app, &project, "sort=duration").await,
        [long, middle, short]
    );
    assert_eq!(
        listed(&app, &project, "sort=duration&order=asc").await,
        [short, middle, long]
    );
    assert_eq!(
        listed(&app, &project, "sort=errors").await,
        [short, middle, long]
    );
    assert_eq!(
        listed(&app, &project, "sort=errors&order=asc").await,
        [long, middle, short]
    );

    // A visited URL, case aside; its own % and _ are literal.
    assert_eq!(listed(&app, &project, "url=checkout").await, [short]);
    assert!(listed(&app, &project, "url=%25").await.is_empty());
    // A user's id, email or name, case aside, or their exact address.
    assert_eq!(listed(&app, &project, "user=ADA%40").await, [short]);
    assert_eq!(listed(&app, &project, "user=Grace").await, [middle]);
    assert_eq!(listed(&app, &project, "user=42").await, [long]);
    assert_eq!(listed(&app, &project, "user=203.0.113.9").await, [short]);
    assert!(listed(&app, &project, "user=203.0.113").await.is_empty());
    // An unknown sort is refused, not ignored.
    let (status, _) = get(&app, &project, "/replays?sort=size").await;
    assert_eq!(status, 400);
}

/// A MessagePack map as the Android SDK writes it: str8 keys, bin32 values.
fn msgpack(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = vec![0x80 | parts.len() as u8];
    for (key, value) in parts {
        out.push(0xd9);
        out.push(key.len() as u8);
        out.extend(key.as_bytes());
        out.push(0xc6);
        out.extend((value.len() as u32).to_be_bytes());
        out.extend(*value);
    }
    out
}

/// A fake mp4: its `ftyp` box, then a body.
const VIDEO: &[u8] = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isomvideo-bytes-of-segment";

/// What a mobile SDK sends for one segment: one `replay_video` item.
fn video_envelope(replay_id: Uuid, segment_id: u16, video: &[u8]) -> Vec<u8> {
    let id = replay_id.simple().to_string();
    let at = START + 5.0 * f64::from(segment_id + 1);
    let event = json!({
        "type": "replay_event",
        "replay_id": id,
        "event_id": id,
        "replay_type": "session",
        "segment_id": segment_id,
        "replay_start_timestamp": START,
        "timestamp": at,
        "urls": [],
        "error_ids": [],
        "trace_ids": [],
        "platform": "android",
        "environment": "production",
        "release": "io.app@2.0.0+20",
        "user": {"id": "7"},
        "contexts": {"os": {"name": "Android", "version": "15"}, "device": {"model": "Pixel 9"}},
        "sdk": {"name": "sentry.java.android", "version": "8.20.0"},
    })
    .to_string();
    let recording = format!(
        "{{\"segment_id\":{segment_id}}}\n{}",
        json!([
            {"type": 4, "timestamp": (at * 1000.0) as i64, "data": {"href": "", "height": 2400, "width": 1080}},
            {"type": 5, "timestamp": (at * 1000.0) as i64, "data": {"tag": "video", "payload": {
                "segmentId": segment_id, "size": video.len(), "duration": 5000, "encoding": "h264",
                "container": "mp4", "height": 2400, "width": 1080, "frameCount": 5, "frameRate": 1,
                "frameRateType": "constant", "left": 0, "top": 0}}},
            {"type": 5, "timestamp": (at * 1000.0) as i64, "data": {"tag": "breadcrumb", "payload": {"category": "ui.tap", "message": "card 4111 1111 1111 1111"}}}
        ])
    );
    let item = msgpack(&[
        ("replay_event", event.as_bytes()),
        ("replay_recording", recording.as_bytes()),
        ("replay_video", video),
    ]);
    let mut out = format!(
        "{{\"event_id\":\"{id}\",\"sent_at\":\"{}\"}}\n",
        chrono::Utc::now().to_rfc3339()
    )
    .into_bytes();
    out.extend(format!("{{\"type\":\"replay_video\",\"length\":{}}}\n", item.len()).bytes());
    out.extend(item);
    out.push(b'\n');
    out
}

async fn video<S>(
    app: &S,
    project: &Project,
    path: &str,
    range: Option<&str>,
) -> (u16, Vec<(String, String)>, Vec<u8>)
where
    S: Service<actix_http::Request, Response = ServiceResponse, Error = actix_web::Error>,
{
    let mut req = test::TestRequest::get()
        .uri(&format!("/api/projects/{}{path}", project.id))
        .insert_header(("Authorization", format!("Bearer {}", project.token)));
    if let Some(range) = range {
        req = req.insert_header(("Range", range));
    }
    let resp = test::call_service(app, req.to_request()).await;
    let status = resp.status().as_u16();
    let headers = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    (status, headers, test::read_body(resp).await.to_vec())
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

#[actix_web::test]
async fn a_mobile_replay_keeps_each_segments_video() {
    let db = TestDb::new().await;
    let project = project(&db, "App").await;
    let app = crate::common::app(&db.pool).await;
    let replay_id = Uuid::new_v4();
    send(
        &app,
        &project,
        video_envelope(replay_id, 1, b"second segment"),
    )
    .await;
    send(&app, &project, video_envelope(replay_id, 0, VIDEO)).await;
    // A retry changes nothing.
    send(&app, &project, video_envelope(replay_id, 0, VIDEO)).await;

    let (status, detail) = get(&app, &project, &format!("/replays/{replay_id}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["platform"], "android");
    assert_eq!(detail["os_name"], "Android");
    assert_eq!(detail["segment_count"], 2);
    let segments = detail["segments"].as_array().unwrap();
    assert_eq!(segments[0]["video_size"], VIDEO.len());
    assert_eq!(segments[1]["video_size"], "second segment".len());
    let sizes: i64 = segments.iter().map(|s| s["size"].as_i64().unwrap()).sum();
    assert_eq!(detail["size"], sizes, "the replay's size counts the videos");
    assert!(segments[0]["size"].as_i64().unwrap() > VIDEO.len() as i64);

    let path = format!("/replays/{replay_id}/segments/0/video");
    let (status, headers, body) = video(&app, &project, &path, None).await;
    assert_eq!(status, 200);
    assert_eq!(body, VIDEO);
    assert_eq!(header(&headers, "content-type"), Some("video/mp4"));
    assert_eq!(header(&headers, "accept-ranges"), Some("bytes"));

    let (status, headers, body) = video(&app, &project, &path, Some("bytes=4-11")).await;
    assert_eq!(status, 206);
    assert_eq!(body, b"ftypmp42");
    let range = format!("bytes 4-11/{}", VIDEO.len());
    assert_eq!(header(&headers, "content-range"), Some(range.as_str()));
    let (status, _, _) = video(&app, &project, &path, Some("bytes=999-")).await;
    assert_eq!(status, 416);

    // The recording is the rrweb events, with the video's own custom event,
    // scrubbed like a web one.
    let (status, events) = get(&app, &project, &format!("/replays/{replay_id}/segments/0")).await;
    assert_eq!(status, 200);
    assert_eq!(events[1]["data"]["tag"], "video");
    assert_eq!(events[2]["data"]["payload"]["message"], "card [Filtered]");

    // A web segment has no video.
    let web = Uuid::new_v4();
    send(&app, &project, Segment::new(web, 0, START).envelope()).await;
    let (_, detail) = get(&app, &project, &format!("/replays/{web}")).await;
    assert_eq!(detail["segments"][0]["video_size"], Value::Null);
    let (status, _, _) = video(
        &app,
        &project,
        &format!("/replays/{web}/segments/0/video"),
        None,
    )
    .await;
    assert_eq!(status, 404);
}

#[actix_web::test]
async fn a_broken_video_item_is_dropped_and_its_siblings_kept() {
    let db = TestDb::new().await;
    let project = project(&db, "App").await;
    let app = crate::common::app(&db.pool).await;
    let replay_id = Uuid::new_v4();
    // An empty video, as Relay refuses it.
    send(&app, &project, video_envelope(replay_id, 0, b"")).await;
    assert_eq!(count(&db, "replays").await, 0);
    // Not MessagePack at all.
    let mut envelope = format!("{{\"event_id\":\"{}\"}}\n", replay_id.simple()).into_bytes();
    envelope.extend(b"{\"type\":\"replay_video\",\"length\":4}\nnope\n");
    send(&app, &project, envelope).await;
    assert_eq!(count(&db, "replays").await, 0);
}
