//! Session Replay at ingest (#121): a `replay_event` and the
//! `replay_recording` sent with it are one segment of a replay, stored
//! before the envelope is answered, like logs and transactions.
//!
//! Only web replays are stored. A `replay_video` (mobile) or a recording
//! without its event (Relay's `StandaloneRecording`) is dropped; the video
//! would go through [`crate::services::replay::store`] as a second kind of
//! segment data.

use bytes::Bytes;
use chrono::{DateTime, Utc};

use crate::db::DbPool;
use crate::digest::processors::Processors;
use crate::error::{AppError, AppResult};
use crate::models::replay::ReplayEvent;
use crate::services::replay::{ReplayService, store};

/// Validates, transcodes and stores one segment. A `Validation` error is a
/// malformed item: the caller drops it and keeps its siblings.
pub async fn process(
    processors: &Processors,
    pool: &DbPool,
    project_id: i32,
    event: Bytes,
    recording: Bytes,
    remote_addr: Option<&str>,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let event = ReplayEvent::parse(&event, remote_addr, now)?;
    // Inflating and compressing is CPU work: off the async workers, and
    // before the write turn, so other writers do not wait on it.
    let recording = tokio::task::spawn_blocking(move || store::transcode(&recording))
        .await
        .map_err(|e| AppError::Internal(format!("replay transcode: {e}")))??;
    if recording.segment_id != event.segment_id {
        return Err(AppError::Validation(format!(
            "replay_recording is segment {} but its replay_event says {}",
            recording.segment_id, event.segment_id
        )));
    }
    #[cfg(feature = "sqlite")]
    let _turn = processors.errors.write_turn().await;
    #[cfg(not(feature = "sqlite"))]
    let _ = processors;
    ReplayService::ingest(pool, project_id, &event, &recording, now).await
}
