//! Where a replay's recordings are kept, and the only code that reads or
//! writes their bytes.
//!
//! Today they are rows of `replay_segments`, as `event_attachments` keeps its
//! files: a replay's metadata and its bytes go in one transaction, so a
//! deleted or expired replay can never leave an orphaned recording behind.
//! When a file store lands (#94), it replaces [`put`], [`open`] and the
//! cascade in [`super::ReplayService::delete`]; the codec below and every
//! caller stay as they are.
//!
//! A stored recording is [`db::payload`](crate::db::payload)'s format: one
//! byte, then a zstd frame of the rrweb JSON. Frames are written as a
//! stream, so they do not record their size, and are read as one.

use std::io::{self, BufReader, Read, Write};

use bytes::Bytes;
use uuid::Uuid;

use crate::db::DbPool;
use crate::error::{AppError, AppResult};

/// The largest recording kept once inflated: Relay's
/// `max_replay_uncompressed_size`.
pub const MAX_INFLATED: u64 = 100 * 1024 * 1024;

/// `db::payload`'s format byte for a zstd frame without a dictionary.
const ZSTD: u8 = 2;

const LEVEL: i32 = 3;

/// A `replay_recording` item ready to store.
#[derive(Debug)]
pub struct Transcoded {
    /// The `segment_id` of the recording's own header.
    pub segment_id: u16,
    /// The rrweb JSON's size.
    pub raw_size: u64,
    /// What is stored.
    pub data: Vec<u8>,
}

/// Reads a `replay_recording` payload: a `{"segment_id":N}` line, then the
/// rrweb events, a JSON array, zlib-compressed or plain when it starts with
/// `[` (Relay's `transcode_replay`; gzip is accepted too). The array is
/// checked to be JSON and re-encoded as zstd while it is inflated, so
/// neither copy is ever whole in memory.
///
/// Blocking: call it off the async runtime.
pub fn transcode(payload: &[u8]) -> AppResult<Transcoded> {
    let invalid = |m: String| AppError::Validation(format!("replay_recording: {m}"));
    let newline = payload
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| invalid("no header line".into()))?;
    #[derive(serde::Deserialize)]
    struct Header {
        segment_id: Option<u64>,
    }
    let header: Header = serde_json::from_slice(&payload[..newline])
        .map_err(|e| invalid(format!("invalid header: {e}")))?;
    let segment_id = header
        .segment_id
        .and_then(|s| u16::try_from(s).ok())
        .ok_or_else(|| invalid("segment_id must fit in 16 bits".into()))?;
    let body = &payload[newline + 1..];

    let inflated: Box<dyn Read + '_> = match body.first() {
        Some(b'[') => Box::new(body),
        Some(0x1f) => Box::new(flate2::read::MultiGzDecoder::new(body)),
        Some(_) => Box::new(flate2::read::ZlibDecoder::new(body)),
        None => return Err(invalid("empty recording".into())),
    };
    // One byte past the limit says it was over.
    let mut limited = inflated.take(MAX_INFLATED + 1);

    let mut out = Vec::with_capacity(body.len() / 2 + 64);
    out.push(ZSTD);
    let mut encoder = zstd::stream::write::Encoder::new(out, LEVEL)
        .map_err(|e| AppError::Internal(format!("zstd: {e}")))?;
    let mut tee = Tee {
        inner: &mut limited,
        copy: &mut encoder,
        count: 0,
    };
    let checked = {
        let reader = BufReader::with_capacity(64 * 1024, &mut tee);
        let mut json = serde_json::Deserializer::from_reader(reader);
        let array = <Vec<serde::de::IgnoredAny> as serde::Deserialize>::deserialize(&mut json);
        array.and_then(|_| json.end())
    };
    let raw_size = tee.count;
    if raw_size > MAX_INFLATED {
        return Err(invalid(format!(
            "more than {MAX_INFLATED} bytes once inflated"
        )));
    }
    checked.map_err(|e| match e.io_error_kind() {
        Some(_) => invalid(format!("cannot inflate: {e}")),
        None => invalid(format!("not a JSON array of events: {e}")),
    })?;
    let data = encoder
        .finish()
        .map_err(|e| AppError::Internal(format!("zstd: {e}")))?;
    Ok(Transcoded {
        segment_id,
        raw_size,
        data,
    })
}

/// A reader that copies what it reads into `copy`, counting it.
struct Tee<'a, R, W> {
    inner: &'a mut R,
    copy: &'a mut W,
    count: u64,
}

impl<R: Read, W: Write> Read for Tee<'_, R, W> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count += n as u64;
        // Past the limit nothing is kept: the item is refused anyway.
        if self.count <= MAX_INFLATED {
            self.copy.write_all(&buf[..n])?;
        }
        Ok(n)
    }
}

/// A stored recording's rrweb JSON, as a reader. The frame is the stored
/// bytes after their format byte.
pub fn decoder(stored: &[u8]) -> AppResult<impl Read + '_> {
    match stored.split_first() {
        Some((&ZSTD, frame)) => zstd::stream::read::Decoder::with_buffer(frame)
            .map(|d| d.take(MAX_INFLATED))
            .map_err(|e| AppError::Internal(format!("zstd: {e}"))),
        _ => Err(AppError::Internal(
            "unknown replay recording format".to_string(),
        )),
    }
}

/// The zstd frame of a stored recording, for a client that takes
/// `Content-Encoding: zstd` as it is.
pub fn zstd_frame(stored: &Bytes) -> Option<Bytes> {
    (stored.first() == Some(&ZSTD)).then(|| stored.slice(1..))
}

/// Stores one segment's recording; `false` when that segment was already
/// stored (a resent envelope), which keeps what was there.
pub async fn put(
    conn: &mut <crate::db::Db as sqlx::Database>::Connection,
    replay_id: Uuid,
    segment_id: u16,
    timestamp: chrono::DateTime<chrono::Utc>,
    recording: &Transcoded,
) -> AppResult<bool> {
    let inserted = sqlx::query(
        "INSERT INTO replay_segments (replay_id, segment_id, timestamp, raw_size, size, data) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (replay_id, segment_id) DO NOTHING",
    )
    .bind(replay_id)
    .bind(i32::from(segment_id))
    .bind(timestamp)
    .bind(i64::try_from(recording.raw_size).unwrap_or(i64::MAX))
    .bind(recording.data.len() as i64)
    .bind(&recording.data)
    // A cached statement would keep the last recording bound to it.
    .persistent(false)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(inserted > 0)
}

/// One of a project's recordings, as stored.
pub async fn open(
    pool: &DbPool,
    project_id: i32,
    replay_id: Uuid,
    segment_id: i32,
) -> AppResult<Bytes> {
    let data: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT s.data FROM replay_segments s JOIN replays r ON r.id = s.replay_id \
         WHERE r.project_id = $1 AND s.replay_id = $2 AND s.segment_id = $3",
    )
    .bind(project_id)
    .bind(replay_id)
    .bind(segment_id)
    .persistent(false)
    .fetch_optional(pool)
    .await?;
    data.map(Bytes::from).ok_or_else(|| {
        AppError::NotFound(format!(
            "Segment {segment_id} of replay {replay_id} not found"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::ZlibEncoder};

    fn recording(segment_id: u64, body: &[u8], zlib: bool) -> Vec<u8> {
        let mut out = format!("{{\"segment_id\":{segment_id}}}\n").into_bytes();
        if zlib {
            let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
            z.write_all(body).unwrap();
            out.extend(z.finish().unwrap());
        } else {
            out.extend_from_slice(body);
        }
        out
    }

    fn read_back(stored: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        decoder(stored).unwrap().read_to_end(&mut out).unwrap();
        out
    }

    const EVENTS: &[u8] = br#"[{"type":4,"data":{"href":"https://a.test/","width":800,"height":600},"timestamp":1710861499287},{"type":2,"data":{"node":{"type":0,"childNodes":[]}},"timestamp":1710861499290}]"#;

    #[test]
    fn a_zlib_recording_round_trips() {
        let t = transcode(&recording(3, EVENTS, true)).unwrap();
        assert_eq!(t.segment_id, 3);
        assert_eq!(t.raw_size, EVENTS.len() as u64);
        assert_eq!(t.data[0], ZSTD);
        assert_eq!(read_back(&t.data), EVENTS);
    }

    #[test]
    fn a_plain_recording_round_trips() {
        let t = transcode(&recording(0, EVENTS, false)).unwrap();
        assert_eq!(read_back(&t.data), EVENTS);
    }

    #[test]
    fn a_gzip_recording_round_trips() {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(EVENTS).unwrap();
        let mut payload = b"{\"segment_id\":1}\n".to_vec();
        payload.extend(gz.finish().unwrap());
        assert_eq!(read_back(&transcode(&payload).unwrap().data), EVENTS);
    }

    #[test]
    fn the_served_frame_is_plain_zstd() {
        let t = transcode(&recording(0, EVENTS, true)).unwrap();
        let frame = zstd_frame(&Bytes::from(t.data)).unwrap();
        assert_eq!(zstd::decode_all(&frame[..]).unwrap(), EVENTS);
    }

    #[test]
    fn broken_input_is_refused() {
        // No header line.
        assert!(transcode(b"[]").is_err());
        // A header without a segment id, or one too large.
        assert!(transcode(b"{}\n[]").is_err());
        assert!(transcode(b"{\"segment_id\":70000}\n[]").is_err());
        // Not zlib.
        assert!(transcode(b"{\"segment_id\":0}\n\x78\x9cnot zlib").is_err());
        // Not an array, or truncated JSON.
        assert!(transcode(&recording(0, br#"{"type":2}"#, true)).is_err());
        assert!(transcode(&recording(0, br#"[{"type":2"#, true)).is_err());
        // Empty.
        assert!(transcode(b"{\"segment_id\":0}\n").is_err());
    }

    #[test]
    fn a_zip_bomb_is_refused_without_keeping_it() {
        // 101 MiB of one repeated event inflates from a few hundred KiB.
        let event = br#"{"type":3,"data":{"source":1},"timestamp":1},"#;
        let mut z = ZlibEncoder::new(Vec::new(), Compression::best());
        z.write_all(b"[").unwrap();
        let mut written = 1u64;
        while written <= MAX_INFLATED {
            z.write_all(event).unwrap();
            written += event.len() as u64;
        }
        z.write_all(br#"{"type":3}]"#).unwrap();
        let mut payload = b"{\"segment_id\":0}\n".to_vec();
        payload.extend(z.finish().unwrap());
        assert!(payload.len() < 10 * 1024 * 1024);
        let err = transcode(&payload).unwrap_err();
        assert!(err.to_string().contains("inflated"), "{err}");
    }
}
