//! Valuya fork: from our own Session Replay to upstream's (0.40.0).
//!
//! The fork stored replays before upstream did, with migrations numbered
//! 20261228000000 to 20261231000000, which upstream then gave to other
//! migrations. A database that ran ours has those versions recorded with
//! our checksums, and sqlx refuses to start on it.
//!
//! [`reconcile`] runs before the migrations: it moves our replay tables
//! aside as `legacy_*`, takes out what our migrations added that the
//! renumbered ones add again, and forgets our four versions, so upstream's
//! run as on any database. [`import`] runs after them: every legacy replay
//! goes through upstream's own ingest, as if its segments arrived again,
//! then the legacy tables go. Both do nothing on a database that never ran
//! our replay migrations, and on SQLite.
//!
//! Remove this module once no database of ours holds `legacy_replays`.

use crate::db::DbPool;
use crate::services::replay::ReplayStore;

/// Our migrations upstream's took the versions of.
#[cfg(feature = "postgres")]
const OUR_VERSIONS: [i64; 4] = [
    20261228000000,
    20261229000000,
    20261230000000,
    20261231000000,
];

/// Moves our replay schema aside so upstream's migrations run. One
/// transaction: it all happens or none of it does.
#[cfg(feature = "postgres")]
pub async fn reconcile(pool: &DbPool) -> Result<(), sqlx::Error> {
    // On its own: Postgres resolves every table a query names before it runs
    // any of it, so a guard in the same query fails on an empty database.
    let migrated: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
        .fetch_one(pool)
        .await?;
    if !migrated {
        return Ok(());
    }
    let ours: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM _sqlx_migrations \
         WHERE version = 20261228000000 AND description = 'replays')",
    )
    .fetch_one(pool)
    .await?;
    if !ours {
        return Ok(());
    }
    log::warn!("Moving the fork's session replays aside for upstream's (Valuya fork)");
    let mut tx = pool.begin().await?;
    for statement in [
        "ALTER TABLE replays RENAME TO legacy_replays",
        "ALTER TABLE replay_segments RENAME TO legacy_replay_segments",
        "ALTER INDEX replays_pkey RENAME TO legacy_replays_pkey",
        "ALTER INDEX replay_segments_pkey RENAME TO legacy_replay_segments_pkey",
        "ALTER INDEX idx_replays_project_started RENAME TO idx_legacy_replays_project_started",
        "ALTER INDEX idx_replays_project_finished RENAME TO idx_legacy_replays_project_finished",
        "ALTER TABLE events RENAME COLUMN replay_id TO legacy_replay_id",
        "ALTER INDEX idx_events_issue_replay RENAME TO idx_events_issue_legacy_replay",
        // 20261231900001 adds it again, on by default; it was on everywhere.
        "ALTER TABLE projects DROP COLUMN scrub_replays",
    ] {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = ANY($1)")
        .bind(&OUR_VERSIONS[..])
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

#[cfg(not(feature = "postgres"))]
pub async fn reconcile(_pool: &DbPool) -> Result<(), sqlx::Error> {
    Ok(())
}

#[cfg(feature = "postgres")]
mod import_legacy {
    use bytes::Bytes;
    use chrono::{DateTime, Utc};
    use serde_json::{Value, json};
    use std::io::Read;
    use uuid::Uuid;

    use crate::db::DbPool;
    use crate::error::{AppError, AppResult};
    use crate::models::trace_metric::Arrival;
    use crate::services::replay::{ReplaySegment, ReplayService, ReplayStore};

    /// `db::payload`'s format byte for a zstd frame without a dictionary:
    /// how our replays stored their recordings.
    const ZSTD: u8 = 2;

    #[derive(sqlx::FromRow)]
    pub(super) struct LegacyReplay {
        pub(super) id: Uuid,
        pub(super) project_id: i32,
        pub(super) replay_type: String,
        pub(super) started_at: DateTime<Utc>,
        pub(super) trace_ids: String,
        pub(super) error_ids: String,
        pub(super) urls: String,
        pub(super) platform: String,
        pub(super) release: String,
        pub(super) environment: String,
        pub(super) dist: String,
        pub(super) user_id: Option<String>,
        pub(super) user_email: Option<String>,
        pub(super) user_name: Option<String>,
        pub(super) user_ip: Option<String>,
        pub(super) browser_name: Option<String>,
        pub(super) browser_version: Option<String>,
        pub(super) os_name: Option<String>,
        pub(super) os_version: Option<String>,
        pub(super) device_name: Option<String>,
        pub(super) sdk_name: String,
        pub(super) sdk_version: String,
    }

    #[derive(sqlx::FromRow)]
    pub(super) struct LegacySegment {
        pub(super) segment_id: i32,
        pub(super) timestamp: DateTime<Utc>,
        pub(super) data: Vec<u8>,
    }

    /// The `replay_event` the segment came with, as far as the legacy row
    /// kept it: all of it on the first segment, its place on the others.
    pub(super) fn replay_event(replay: &LegacyReplay, segment: &LegacySegment) -> Value {
        let seconds = |at: DateTime<Utc>| at.timestamp_millis() as f64 / 1000.0;
        let list = |text: &str| serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!([]));
        let mut event = json!({
            "type": "replay_event",
            "replay_id": replay.id.simple().to_string(),
            "segment_id": segment.segment_id,
            "timestamp": seconds(segment.timestamp),
            "replay_start_timestamp": seconds(replay.started_at),
            "replay_type": replay.replay_type,
            "urls": [],
        });
        if segment.segment_id != 0 {
            return event;
        }
        let text = |value: &Option<String>| value.clone().map_or(Value::Null, Value::String);
        let filled = |value: &str| (!value.is_empty()).then(|| value.to_string());
        event["urls"] = list(&replay.urls);
        event["trace_ids"] = list(&replay.trace_ids);
        event["error_ids"] = list(&replay.error_ids);
        event["platform"] = json!(replay.platform);
        event["release"] = json!(filled(&replay.release));
        event["environment"] = json!(filled(&replay.environment));
        event["dist"] = json!(filled(&replay.dist));
        event["user"] = json!({
            "id": text(&replay.user_id),
            "email": text(&replay.user_email),
            "username": text(&replay.user_name),
            "ip_address": text(&replay.user_ip),
        });
        event["contexts"] = json!({
            "browser": { "name": text(&replay.browser_name), "version": text(&replay.browser_version) },
            "os": { "name": text(&replay.os_name), "version": text(&replay.os_version) },
            "device": { "name": text(&replay.device_name) },
        });
        event["sdk"] = json!({ "name": replay.sdk_name, "version": replay.sdk_version });
        event
    }

    /// The `replay_recording` item the segment came as: its header line and
    /// its rrweb JSON, inflated from the stored zstd frame.
    pub(super) fn recording(segment: &LegacySegment) -> AppResult<Bytes> {
        let Some((&ZSTD, frame)) = segment.data.split_first() else {
            return Err(AppError::Internal("unknown legacy replay format".into()));
        };
        let mut payload = format!("{{\"segment_id\":{}}}\n", segment.segment_id).into_bytes();
        zstd::stream::read::Decoder::new(frame)
            .and_then(|mut decoder| decoder.read_to_end(&mut payload))
            .map_err(|e| AppError::Internal(format!("legacy replay zstd: {e}")))?;
        Ok(Bytes::from(payload))
    }

    pub async fn run(pool: &DbPool, store: &ReplayStore) -> AppResult<usize> {
        let legacy: bool = sqlx::query_scalar("SELECT to_regclass('legacy_replays') IS NOT NULL")
            .fetch_one(pool)
            .await?;
        if !legacy {
            return Ok(0);
        }
        let replays: Vec<LegacyReplay> =
            sqlx::query_as("SELECT * FROM legacy_replays ORDER BY started_at")
                .fetch_all(pool)
                .await?;
        for replay in &replays {
            let segments: Vec<LegacySegment> = sqlx::query_as(
                "SELECT segment_id, timestamp, data FROM legacy_replay_segments \
                 WHERE replay_id = $1 ORDER BY segment_id",
            )
            .bind(replay.id)
            .fetch_all(pool)
            .await?;
            let replay_id = replay.id.simple().to_string();
            for segment in &segments {
                let event = serde_json::to_vec(&replay_event(replay, segment))
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                ReplayService::ingest(
                    pool,
                    store,
                    replay.project_id,
                    Some(&replay_id),
                    ReplaySegment {
                        event: Some(Bytes::from(event)),
                        recording: recording(segment)?,
                        video: None,
                        // Scrubbed when they were first stored.
                        scrub: None,
                    },
                    &Arrival {
                        received_at: segment.timestamp,
                        sent_at: None,
                        client_ip: None,
                    },
                    // Issues a replay raises were raised when it arrived.
                    |_| async { Ok(()) },
                    async {},
                )
                .await?;
            }
        }
        // The errors each replay caught, where upstream keeps them.
        let mut tx = pool.begin().await?;
        sqlx::query(
            "INSERT INTO replay_errors (event_id, project_id, replay_id, issue_id, is_error) \
             SELECT id, project_id, legacy_replay_id, issue_id, TRUE FROM events \
             WHERE legacy_replay_id IS NOT NULL ON CONFLICT (event_id) DO NOTHING",
        )
        .execute(&mut *tx)
        .await?;
        for statement in [
            "ALTER TABLE events DROP COLUMN legacy_replay_id",
            "DROP TABLE legacy_replay_segments",
            "DROP TABLE legacy_replays",
        ] {
            sqlx::query(statement).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(replays.len())
    }
}

/// Moves every legacy replay into upstream's storage, then drops the legacy
/// tables. A failure leaves them for the next start.
pub async fn import(pool: &DbPool, store: &ReplayStore) {
    #[cfg(feature = "postgres")]
    match import_legacy::run(pool, store).await {
        Ok(0) => {}
        Ok(count) => {
            log::warn!("Imported {count} session replay(s) from before 0.40 (Valuya fork)")
        }
        Err(e) => log::error!(
            "Importing the session replays from before 0.40 failed, kept for the next start: {e}"
        ),
    }
    #[cfg(not(feature = "postgres"))]
    let _ = (pool, store);
}

#[cfg(all(test, feature = "postgres"))]
mod tests {
    use super::import_legacy::{LegacyReplay, LegacySegment, recording, replay_event};
    use chrono::{TimeZone, Utc};
    use uuid::Uuid;

    fn replay() -> LegacyReplay {
        LegacyReplay {
            id: Uuid::parse_str("0f6ad2a4-4b1e-4c47-9f8e-2b0e3f6c1d2a").unwrap(),
            project_id: 2,
            replay_type: "session".into(),
            started_at: Utc.with_ymd_and_hms(2026, 12, 15, 10, 0, 0).unwrap(),
            trace_ids: "[\"abc\"]".into(),
            error_ids: "[]".into(),
            urls: "[\"https://example.test/a\",\"https://example.test/b\"]".into(),
            platform: "javascript".into(),
            release: "stages-enfants@1.12.0".into(),
            environment: String::new(),
            dist: String::new(),
            user_id: Some("42".into()),
            user_email: None,
            user_name: None,
            user_ip: None,
            browser_name: Some("Firefox".into()),
            browser_version: Some("150".into()),
            os_name: Some("Linux".into()),
            os_version: None,
            device_name: None,
            sdk_name: "sentry.javascript.browser".into(),
            sdk_version: "10.0.0".into(),
        }
    }

    fn segment(segment_id: i32, json: &[u8]) -> LegacySegment {
        let mut data = vec![2];
        data.extend(zstd::encode_all(json, 3).unwrap());
        LegacySegment {
            segment_id,
            timestamp: Utc.with_ymd_and_hms(2026, 12, 15, 10, 0, 5).unwrap(),
            data,
        }
    }

    #[test]
    fn a_legacy_recording_comes_back_as_the_item_it_arrived_as() {
        let json = br#"[{"type":4,"timestamp":1}]"#;
        let item = recording(&segment(3, json)).unwrap();
        assert_eq!(
            &item[..],
            &[&b"{\"segment_id\":3}\n"[..], json].concat()[..]
        );
    }

    #[test]
    fn a_recording_in_an_unknown_format_is_refused() {
        let mut broken = segment(0, b"[]");
        broken.data[0] = 9;
        assert!(recording(&broken).is_err());
    }

    #[test]
    fn the_first_segment_carries_what_the_replay_row_kept() {
        let event = replay_event(&replay(), &segment(0, b"[]"));
        assert_eq!(event["replay_id"], "0f6ad2a44b1e4c479f8e2b0e3f6c1d2a");
        assert_eq!(event["segment_id"], 0);
        assert_eq!(event["urls"][1], "https://example.test/b");
        assert_eq!(event["release"], "stages-enfants@1.12.0");
        assert_eq!(event["environment"], serde_json::Value::Null);
        assert_eq!(event["user"]["id"], "42");
        assert_eq!(event["contexts"]["browser"]["name"], "Firefox");
        assert_eq!(event["replay_start_timestamp"], 1_797_328_800.0);
    }

    #[test]
    fn later_segments_only_say_where_they_belong() {
        let event = replay_event(&replay(), &segment(1, b"[]"));
        assert_eq!(event["segment_id"], 1);
        assert_eq!(event["urls"], serde_json::json!([]));
        assert!(event.get("user").is_none());
    }
}
