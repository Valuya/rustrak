//! Session Replay at ingest (#121): a `replay_event` and the
//! `replay_recording` sent with it are one segment of a replay, stored
//! before the envelope is answered, like logs and transactions.
//!
//! A mobile SDK sends one `replay_video` item instead: a MessagePack map
//! holding the same two, and the segment's screen as an mp4 video
//! ([`unpack_video`]). It is stored beside the recording. A recording
//! without its event (Relay's `StandaloneRecording`) is dropped.

use bytes::Bytes;
use chrono::{DateTime, Utc};

use crate::db::DbPool;
use crate::digest::processors::Processors;
use crate::error::{AppError, AppResult};
use crate::ingest::pii::{self, Rules};
use crate::models::replay::ReplayEvent;
use crate::services::replay::{ReplayService, store};

/// One segment as it arrived: a `replay_event` and its `replay_recording`,
/// and a mobile segment's video.
#[derive(Debug)]
pub struct Segment {
    pub event: Bytes,
    pub recording: Bytes,
    pub video: Option<Bytes>,
}

/// Validates, transcodes (scrubbed with `scrub`, when the project asks)
/// and stores one segment. A `Validation` error is a
/// malformed item: the caller drops it and keeps its siblings.
pub async fn process(
    processors: &Processors,
    pool: &DbPool,
    project_id: i32,
    segment: Segment,
    remote_addr: Option<&str>,
    scrub: Option<Rules>,
    now: DateTime<Utc>,
) -> AppResult<()> {
    let Segment {
        event,
        recording,
        video,
    } = segment;
    let mut event = ReplayEvent::parse(&event, remote_addr, now)?;
    // The visited URLs are listed and searched: a password or token in one
    // goes too. Who the user is stays, as in Sentry.
    if let Some(rules) = scrub {
        for url in &mut event.urls {
            if let std::borrow::Cow::Owned(scrubbed) = pii::scrub_text(url, rules) {
                *url = scrubbed;
            }
        }
    }
    // Inflating and compressing is CPU work: off the async workers, and
    // before the write turn, so other writers do not wait on it.
    let recording = tokio::task::spawn_blocking(move || store::transcode(&recording, scrub))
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
    ReplayService::ingest(pool, project_id, &event, &recording, video.as_deref(), now).await
}

/// A `replay_video` item: a MessagePack map of `replay_event`,
/// `replay_recording` and `replay_video`, each a byte string, as the
/// Android and Cocoa SDKs write it and Relay reads it (`ReplayVideoEvent`).
/// The parts are slices of `payload`, not copies. The video must not be
/// empty; the recording may be missing, as in Relay, and stands for an
/// empty one.
pub fn unpack_video(payload: &Bytes) -> AppResult<Segment> {
    let invalid = |m: &str| AppError::Validation(format!("replay_video: {m}"));
    let mut reader = MsgPack {
        bytes: payload,
        at: 0,
    };
    let entries = reader.map_len().ok_or_else(|| invalid("not a map"))?;
    let (mut event, mut recording, mut video) = (None, None, None);
    for _ in 0..entries {
        let key = reader
            .string()
            .ok_or_else(|| invalid("a key is not a string"))?;
        let value = reader
            .bytes()
            .ok_or_else(|| invalid("a value is not a byte string"))?;
        let value = payload.slice(value);
        match &payload[key] {
            b"replay_event" => event = Some(value),
            b"replay_recording" => recording = Some(value),
            b"replay_video" => video = Some(value),
            _ => {}
        }
    }
    let event = event.ok_or_else(|| invalid("no replay_event"))?;
    let video = video
        .filter(|v| !v.is_empty())
        .ok_or_else(|| invalid("no video"))?;
    let recording = recording.unwrap_or_else(|| Bytes::from_static(b"{\"segment_id\":0}\n[]"));
    Ok(Segment {
        event,
        recording,
        video: Some(video),
    })
}

/// The few MessagePack forms a `replay_video` uses: a map, string keys and
/// byte-string values (strings accepted too). Lengths are checked against
/// what is left, so a lying header fails instead of reading past the end.
struct MsgPack<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl MsgPack<'_> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(b)
    }

    fn uint(&mut self, width: usize) -> Option<usize> {
        let end = self.at.checked_add(width)?;
        let raw = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(raw.iter().fold(0usize, |n, &b| (n << 8) | usize::from(b)))
    }

    fn map_len(&mut self) -> Option<usize> {
        match self.byte()? {
            b @ 0x80..=0x8f => Some(usize::from(b & 0x0f)),
            0xde => self.uint(2),
            0xdf => self.uint(4),
            _ => None,
        }
    }

    fn span(&mut self, len: usize) -> Option<std::ops::Range<usize>> {
        let end = self.at.checked_add(len)?;
        (end <= self.bytes.len()).then(|| {
            let range = self.at..end;
            self.at = end;
            range
        })
    }

    /// A string's bytes, as a range of the input.
    fn string(&mut self) -> Option<std::ops::Range<usize>> {
        let len = match self.byte()? {
            b @ 0xa0..=0xbf => usize::from(b & 0x1f),
            0xd9 => self.uint(1)?,
            0xda => self.uint(2)?,
            0xdb => self.uint(4)?,
            _ => return None,
        };
        self.span(len)
    }

    /// A byte string's (or a string's) bytes, as a range of the input.
    fn bytes(&mut self) -> Option<std::ops::Range<usize>> {
        let len = match *self.bytes.get(self.at)? {
            0xc4 => {
                self.at += 1;
                self.uint(1)?
            }
            0xc5 => {
                self.at += 1;
                self.uint(2)?
            }
            0xc6 => {
                self.at += 1;
                self.uint(4)?
            }
            _ => return self.string(),
        };
        self.span(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the Android SDK writes: a fixmap, str8 keys, bin32 values.
    pub(crate) fn pack(parts: &[(&str, &[u8])]) -> Bytes {
        let mut out = vec![0x80 | parts.len() as u8];
        for (key, value) in parts {
            out.push(0xd9);
            out.push(key.len() as u8);
            out.extend(key.as_bytes());
            out.push(0xc6);
            out.extend((value.len() as u32).to_be_bytes());
            out.extend(*value);
        }
        Bytes::from(out)
    }

    #[test]
    fn a_video_item_unpacks_into_its_parts() {
        let item = pack(&[
            ("replay_event", b"{}"),
            ("replay_recording", b"{\"segment_id\":3}\n[]"),
            ("replay_video", b"\0\0\0\x18ftypmp42"),
        ]);
        let segment = unpack_video(&item).unwrap();
        assert_eq!(&segment.event[..], b"{}");
        assert_eq!(&segment.recording[..], b"{\"segment_id\":3}\n[]");
        assert_eq!(segment.video.as_deref(), Some(&b"\0\0\0\x18ftypmp42"[..]));
    }

    #[test]
    fn other_forms_of_the_map_are_read_too() {
        // fixstr keys, bin8 and str values, an unknown key, a map16.
        let mut item = vec![0xde, 0, 4];
        for (key, value, tag) in [
            ("replay_event", &b"{}"[..], 0xc4u8),
            ("replay_video", b"mp4", 0xc4),
            ("extra", b"x", 0xc4),
        ] {
            item.push(0xa0 | key.len() as u8);
            item.extend(key.as_bytes());
            item.extend([tag, value.len() as u8]);
            item.extend(value);
        }
        item.extend([0xa0 | 16]);
        item.extend(b"replay_recording");
        item.extend([0xd9, 3]);
        item.extend(b"{}\n");
        let segment = unpack_video(&Bytes::from(item)).unwrap();
        assert_eq!(segment.video.as_deref(), Some(&b"mp4"[..]));
        assert_eq!(&segment.recording[..], b"{}\n");
    }

    #[test]
    fn a_broken_video_item_is_refused() {
        for item in [
            Bytes::from_static(b"{\"not\": \"msgpack\"}"),
            Bytes::new(),
            // Says 0xffffffff bytes follow.
            Bytes::from_static(b"\x81\xd9\x0creplay_video\xc6\xff\xff\xff\xff"),
            pack(&[("replay_event", b"{}")]),
            pack(&[("replay_event", b"{}"), ("replay_video", b"")]),
            pack(&[("replay_video", b"mp4")]),
        ] {
            assert!(unpack_video(&item).is_err(), "{item:?}");
        }
    }
}
