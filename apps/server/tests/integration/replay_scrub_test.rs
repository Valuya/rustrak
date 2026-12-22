//! A recording is scrubbed as it is stored, as Relay's `RecordingScrubber`
//! scrubs it: card numbers, private keys, passwords in URLs, bearer tokens,
//! values under keys that name a secret, and addresses when the project
//! stores none. The URLs the replay lists go through the same rules.

use super::replay_ingest_test::{Setup, items, post_envelope, segment_with, setup};
use actix_web::test;
use rustrak::models::UpdateProject;
use rustrak::services::ProjectService;
use rustrak::services::replay::{ReplayService, ReplayStore};
use serde_json::{Value, json};
use uuid::Uuid;

/// A page a user typed secrets into: a card number in a text node, a token
/// in an attribute, a password in a fetched URL, an address in its data.
const SECRETS: &str = r#"[
  {"type": 2, "data": {"node": {"type": 0, "id": 1, "childNodes": [
    {"type": 2, "id": 2, "tagName": "input", "attributes": {"data-auth-token": "abc123", "placeholder": "Card"}, "childNodes": []},
    {"type": 3, "id": 3, "textContent": "Paid with 4111 1111 1111 1111"}
  ]}, "initialOffset": {"left": 0, "top": 0}}, "timestamp": 1797016016170},
  {"type": 5, "data": {"tag": "performanceSpan", "payload": {"op": "resource.fetch", "description": "https://ada:hunter2@api.app.test/orders", "data": {"from": "198.51.100.4"}}}, "timestamp": 1797016016200}
]"#;

const SECRET_URL: &str = "https://ada:hunter2@app.test/cart";

async fn send(s: &Setup, body: Vec<u8>) {
    let app = crate::common::app_with_config(&s.db.pool, s.config.clone()).await;
    let resp = test::call_service(&app, post_envelope(s, body)).await;
    assert_eq!(resp.status(), 200);
}

async fn set(s: &Setup, update: UpdateProject) {
    ProjectService::update(&s.db.pool, s.project_id, update)
        .await
        .unwrap();
}

/// The one segment stored for `id`, as stored.
async fn recording(s: &Setup, id: Uuid) -> Vec<u8> {
    let store = ReplayStore::new(&s.config.replay_storage_path);
    let mut segments = store.segments(s.project_id, id).await.unwrap();
    assert_eq!(segments.len(), 1);
    segments.remove(0)
}

/// The URLs listed for `id`: the replay's own and those it is searched by.
async fn urls(s: &Setup, id: Uuid) -> (Option<String>, Vec<String>) {
    let replay = ReplayService::get(&s.db.pool, s.project_id, id)
        .await
        .unwrap();
    let listed: Vec<String> =
        sqlx::query_scalar("SELECT url FROM replay_urls WHERE project_id = $1 AND replay_id = $2")
            .bind(s.project_id)
            .bind(id)
            .fetch_all(&s.db.pool)
            .await
            .unwrap();
    (replay.url, listed)
}

/// Sends [`SECRETS`] as a new replay that visited [`SECRET_URL`].
async fn send_secrets(s: &Setup) -> Uuid {
    let id = Uuid::new_v4();
    let fields = json!({
        "urls": [SECRET_URL],
        "user": {"id": "42", "email": "ada@app.test"},
    });
    send(s, segment_with(id, 0, SECRETS, fields)).await;
    id
}

#[actix_web::test]
async fn a_recording_is_stored_scrubbed_unless_the_project_turns_it_off() {
    let s = setup().await;
    let project = ProjectService::get_by_id(&s.db.pool, s.project_id)
        .await
        .unwrap();
    assert!(project.scrub_replays, "on by default");

    let id = send_secrets(&s).await;
    let events: Value = serde_json::from_slice(&recording(&s, id).await).unwrap();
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
    let scrubbed = "https://[Filtered]@app.test/cart".to_string();
    assert_eq!(urls(&s, id).await, (Some(scrubbed.clone()), vec![scrubbed]));
    let replay = ReplayService::get(&s.db.pool, s.project_id, id)
        .await
        .unwrap();
    assert_eq!(
        replay.user_label.as_deref(),
        Some("ada@app.test"),
        "who the user is stays"
    );

    set(
        &s,
        UpdateProject {
            scrub_ip_addresses: Some(true),
            ..Default::default()
        },
    )
    .await;
    let id = send_secrets(&s).await;
    let events: Value = serde_json::from_slice(&recording(&s, id).await).unwrap();
    assert_eq!(events[1]["data"]["payload"]["data"]["from"], "[Filtered]");

    set(
        &s,
        UpdateProject {
            scrub_replays: Some(false),
            ..Default::default()
        },
    )
    .await;
    let id = send_secrets(&s).await;
    assert_eq!(
        recording(&s, id).await,
        SECRETS.as_bytes(),
        "stored as sent"
    );
    let sent = SECRET_URL.to_string();
    assert_eq!(urls(&s, id).await, (Some(sent.clone()), vec![sent]));
}

/// Scrubbing re-encodes the JSON only when it filtered something: a clean
/// recording is kept byte for byte, spacing included.
#[actix_web::test]
async fn a_recording_with_nothing_to_filter_is_kept_as_sent() {
    let s = setup().await;
    let clean = r#"[ {"type": 4, "data": {"href": "https://example.com/", "width": 1440, "height": 900}, "timestamp": 1797016016162} ]"#;
    let id = Uuid::new_v4();
    send(&s, segment_with(id, 0, clean, json!({}))).await;
    assert_eq!(recording(&s, id).await, clean.as_bytes());
}

/// A mobile SDK's `replay_video` carries a recording too, of breadcrumbs.
#[actix_web::test]
async fn the_recording_inside_a_video_is_scrubbed_too() {
    let s = setup().await;
    let id = Uuid::new_v4();
    let (event, recording_item) = items(id, 0, SECRETS);
    let video = super::replay_video_test::envelope(
        id,
        &super::replay_video_test::msgpack(&[
            ("replay_event", &event),
            ("replay_recording", &recording_item),
            ("replay_video", b"mp4"),
        ]),
    );
    send(&s, video).await;
    let events: Value = serde_json::from_slice(&recording(&s, id).await).unwrap();
    assert_eq!(
        events[0]["data"]["node"]["childNodes"][1]["textContent"],
        "Paid with [Filtered]"
    );
}
