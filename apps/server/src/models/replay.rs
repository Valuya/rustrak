//! Session Replay (#121): the `replay_event` a browser SDK sends with each
//! segment of a recording, and what the API answers about a replay.
//!
//! The wire format is Sentry's (`develop.sentry.dev/sdk/telemetry/replays`)
//! and the checks are Relay's (`relay-server/src/processing/replays/
//! validate.rs`, `relay-event-normalization/src/replay.rs`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::protocol::{clamp, timestamp_from_value};

/// What a list of replays is sorted by.
#[derive(Debug, Default, Clone, Copy, serde::Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ReplaySort {
    /// When it started.
    #[default]
    Started,
    /// How long it ran.
    Duration,
    /// How many errors it saw.
    Errors,
}

/// How many `urls`, `trace_ids` and `error_ids` a replay keeps, as Relay
/// truncates them.
pub const MAX_LIST: usize = 100;

/// `replay_type`: recorded from the start, or buffered and sent because of
/// an error (`replaysOnErrorSampleRate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ReplayType {
    Session,
    Buffer,
}

impl ReplayType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Buffer => "buffer",
        }
    }
}

/// A `replay_event` item as the SDK sends it. Everything is optional here:
/// [`ReplayEvent::validate`] says what must be there.
#[derive(Debug, Default, Deserialize)]
struct RawReplayEvent {
    replay_id: Option<String>,
    event_id: Option<String>,
    replay_type: Option<String>,
    segment_id: Option<u64>,
    replay_start_timestamp: Option<Value>,
    timestamp: Option<Value>,
    #[serde(default)]
    urls: Vec<Value>,
    #[serde(default)]
    trace_ids: Vec<Value>,
    #[serde(default)]
    error_ids: Vec<Value>,
    platform: Option<String>,
    release: Option<String>,
    environment: Option<String>,
    dist: Option<String>,
    user: Option<Value>,
    contexts: Option<Value>,
    request: Option<Value>,
    sdk: Option<Value>,
}

/// A valid `replay_event`, its fields cut to their columns.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayEvent {
    pub replay_id: Uuid,
    pub segment_id: u16,
    pub replay_type: ReplayType,
    /// When the replay started; the segment's own time when absent.
    pub started_at: DateTime<Utc>,
    /// When this segment was sent.
    pub timestamp: DateTime<Utc>,
    pub urls: Vec<String>,
    pub trace_ids: Vec<String>,
    pub error_ids: Vec<String>,
    pub platform: String,
    pub release: String,
    pub environment: String,
    pub dist: String,
    pub user: ReplayUser,
    pub browser_name: Option<String>,
    pub browser_version: Option<String>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub device_name: Option<String>,
    pub sdk_name: String,
    pub sdk_version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReplayUser {
    #[cfg_attr(feature = "openapi", schema(required))]
    pub id: Option<String>,
    #[cfg_attr(feature = "openapi", schema(required))]
    pub email: Option<String>,
    #[cfg_attr(feature = "openapi", schema(required))]
    pub username: Option<String>,
    #[cfg_attr(feature = "openapi", schema(required))]
    pub ip_address: Option<String>,
}

impl ReplayEvent {
    /// Parses and validates a `replay_event` payload. `remote_addr` stands
    /// in for the `{{auto}}` address the SDK asks the server to fill, as
    /// Relay does; it is `None` when the project stores no IP address.
    pub fn parse(payload: &[u8], remote_addr: Option<&str>, now: DateTime<Utc>) -> AppResult<Self> {
        let raw: RawReplayEvent = serde_json::from_slice(payload)
            .map_err(|e| AppError::Validation(format!("Invalid replay_event JSON: {e}")))?;
        Self::validate(raw, remote_addr, now)
    }

    fn validate(
        raw: RawReplayEvent,
        remote_addr: Option<&str>,
        now: DateTime<Utc>,
    ) -> AppResult<Self> {
        let invalid = |m: &str| AppError::Validation(format!("replay_event: {m}"));
        let replay_id = raw
            .replay_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| invalid("replay_id must be a UUID"))?;
        // The SDK sends the replay's id as the event's: one that differs is
        // a different event (Relay's `ReplayError::InvalidPayload`).
        if let Some(event_id) = raw.event_id.as_deref()
            && Uuid::parse_str(event_id).ok() != Some(replay_id)
        {
            return Err(invalid("event_id must equal replay_id"));
        }
        let segment_id = raw
            .segment_id
            .and_then(|s| u16::try_from(s).ok())
            .ok_or_else(|| invalid("segment_id must fit in 16 bits"))?;
        let replay_type = match raw.replay_type.as_deref() {
            Some("buffer") => ReplayType::Buffer,
            // Relay defaults a missing type to `session`.
            Some("session") | None => ReplayType::Session,
            Some(_) => return Err(invalid("replay_type must be session or buffer")),
        };
        let timestamp = raw
            .timestamp
            .as_ref()
            .and_then(timestamp_from_value)
            .unwrap_or(now);
        let started_at = raw
            .replay_start_timestamp
            .as_ref()
            .and_then(timestamp_from_value)
            .unwrap_or(timestamp)
            .min(timestamp);
        let context = |name: &str, key: &str, max: usize| {
            raw.contexts
                .as_ref()
                .and_then(|c| c.get(name)?.get(key)?.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| clamp(s, max))
        };
        // A browser SDK sends no browser or OS context with a replay, only
        // its User-Agent, which is where Relay reads them from.
        let agent = raw
            .request
            .as_ref()
            .and_then(user_agent)
            .map(UserAgent::parse);
        // The name and the version come from the same place.
        let (browser_name, browser_version) = match context("browser", "name", 64) {
            Some(name) => (Some(name), context("browser", "version", 64)),
            None => match &agent {
                Some(agent) => (
                    agent.browser.map(str::to_string),
                    agent.browser_version.map(|v| clamp(v, 64)),
                ),
                None => (None, None),
            },
        };
        let user_field = |key: &str, max: usize| {
            raw.user.as_ref().and_then(|u| match u.get(key)? {
                Value::String(s) if !s.is_empty() => Some(clamp(s, max)),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
        };
        let ip_address = match user_field("ip_address", 45).as_deref() {
            Some("{{auto}}") => remote_addr.map(|a| clamp(a, 45)),
            Some(ip) if ip.parse::<std::net::IpAddr>().is_ok() => Some(ip.to_string()),
            _ => None,
        };
        let sdk = |key: &str| {
            raw.sdk
                .as_ref()
                .and_then(|s| s.get(key)?.as_str())
                .map(|s| clamp(s, 64))
                .unwrap_or_default()
        };
        Ok(Self {
            replay_id,
            segment_id,
            replay_type,
            started_at,
            timestamp,
            urls: strings(&raw.urls, |s| Some(clamp(s, 2048))),
            trace_ids: strings(&raw.trace_ids, hex_id),
            error_ids: strings(&raw.error_ids, hex_id),
            platform: clamp(raw.platform.as_deref().unwrap_or("javascript"), 64),
            release: clamp(raw.release.as_deref().unwrap_or(""), 200),
            environment: clamp(raw.environment.as_deref().unwrap_or(""), 64),
            dist: clamp(raw.dist.as_deref().unwrap_or(""), 64),
            user: ReplayUser {
                id: user_field("id", 128),
                email: user_field("email", 128),
                username: user_field("username", 128),
                ip_address,
            },
            browser_name,
            browser_version,
            os_name: context("os", "name", 64).or_else(|| agent.as_ref()?.os.map(str::to_string)),
            os_version: context("os", "version", 64),
            device_name: context("device", "name", 64).or_else(|| context("device", "family", 64)),
            sdk_name: sdk("name"),
            sdk_version: sdk("version"),
        })
    }
}

/// The `User-Agent` header of a `request`, whose headers are an object or
/// a list of pairs.
fn user_agent(request: &Value) -> Option<&str> {
    let is_agent = |name: &str| name.eq_ignore_ascii_case("user-agent");
    match request.get("headers")? {
        Value::Object(headers) => headers
            .iter()
            .find_map(|(k, v)| is_agent(k).then(|| v.as_str()).flatten()),
        Value::Array(pairs) => pairs.iter().find_map(|pair| {
            is_agent(pair.get(0)?.as_str()?)
                .then(|| pair.get(1)?.as_str())
                .flatten()
        }),
        _ => None,
    }
}

/// What a replay's User-Agent says about the browser and the OS, named as
/// ua-parser (which Relay uses) names them.
#[derive(Debug, PartialEq)]
struct UserAgent<'a> {
    browser: Option<&'static str>,
    browser_version: Option<&'a str>,
    os: Option<&'static str>,
}

impl<'a> UserAgent<'a> {
    fn parse(agent: &'a str) -> Self {
        let browser = crate::services::web_vitals::browser_name(agent);
        // The version follows the token that named the browser; Safari's
        // is in `Version/`.
        let token = match browser {
            Some("Edge" | "Edge Mobile") => ["Edg/", "EdgA/", "EdgiOS/"].as_slice(),
            Some("Opera" | "Opera Mobile") => &["OPR/"],
            Some("Chrome Mobile iOS") => &["CriOS/"],
            Some("Firefox" | "Firefox Mobile") => &["Firefox/"],
            Some("Chrome" | "Chrome Mobile") => &["Chrome/"],
            Some("Safari" | "Mobile Safari") => &["Version/"],
            _ => &[],
        };
        let browser_version = token.iter().find_map(|t| {
            let rest = &agent[agent.find(t)? + t.len()..];
            let end = rest.find([' ', ';', ')']).unwrap_or(rest.len());
            Some(&rest[..end]).filter(|v| !v.is_empty())
        });
        let has = |t| agent.contains(t);
        let os = if has("Windows") {
            Some("Windows")
        } else if has("iPhone") || has("iPad") || has("iPod") {
            Some("iOS")
        } else if has("Android") {
            Some("Android")
        } else if has("CrOS") {
            Some("Chrome OS")
        } else if has("Mac OS X") || has("Macintosh") {
            Some("Mac OS X")
        } else if has("Linux") {
            Some("Linux")
        } else {
            None
        };
        Self {
            browser,
            browser_version,
            os,
        }
    }
}

/// The string entries of `values`, mapped by `keep`, at most [`MAX_LIST`]
/// and each once.
fn strings(values: &[Value], keep: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in values.iter().filter_map(Value::as_str).filter_map(keep) {
        if out.len() == MAX_LIST {
            break;
        }
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

/// A trace or event id in its 32-digit form, whatever way it was written.
fn hex_id(s: &str) -> Option<String> {
    Uuid::parse_str(s).ok().map(|u| u.simple().to_string())
}

/// `ours` followed by the entries of `theirs` it lacks, at most
/// [`MAX_LIST`].
pub fn merge_list(mut ours: Vec<String>, theirs: &[String]) -> Vec<String> {
    for value in theirs {
        if ours.len() >= MAX_LIST {
            break;
        }
        if !ours.contains(value) {
            ours.push(value.clone());
        }
    }
    ours
}

/// A replay as lists show it.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReplaySummary {
    pub id: Uuid,
    pub project_id: i32,
    #[cfg_attr(feature = "openapi", schema(value_type = ReplayType))]
    pub replay_type: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    /// Seconds between the start and the last segment.
    pub duration_seconds: i64,
    pub segment_count: i32,
    /// The recordings' size as stored, in bytes.
    pub size: i64,
    /// The errors the SDK saw during the replay, as 32-digit event ids.
    pub error_ids: Vec<String>,
    pub trace_ids: Vec<String>,
    pub urls: Vec<String>,
    pub platform: String,
    pub release: String,
    pub environment: String,
    pub user: ReplayUser,
    #[cfg_attr(feature = "openapi", schema(required))]
    pub browser_name: Option<String>,
    #[cfg_attr(feature = "openapi", schema(required))]
    pub browser_version: Option<String>,
    #[cfg_attr(feature = "openapi", schema(required))]
    pub os_name: Option<String>,
    #[cfg_attr(feature = "openapi", schema(required))]
    pub os_version: Option<String>,
    #[cfg_attr(feature = "openapi", schema(required))]
    pub device_name: Option<String>,
    pub sdk_name: String,
    pub sdk_version: String,
}

/// One segment of a replay, without its recording.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReplaySegmentInfo {
    pub segment_id: i32,
    pub timestamp: DateTime<Utc>,
    /// The rrweb JSON's size, in bytes.
    pub raw_size: i64,
    /// Its size as stored, in bytes, its video included.
    pub size: i64,
    /// A mobile segment's video (mp4), in bytes; `null` for the web,
    /// whose screen is rebuilt from the recording instead.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub video_size: Option<i64>,
}

/// A replay with its segments, and the errors stored from it.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReplayDetail {
    #[serde(flatten)]
    pub replay: ReplaySummary,
    pub segments: Vec<ReplaySegmentInfo>,
    /// The stored error events whose `contexts.replay` names this replay.
    pub events: Vec<ReplayErrorEvent>,
}

/// An error event stored from a replay.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReplayErrorEvent {
    /// The event's row id, as the event endpoints take it.
    pub id: Uuid,
    /// The SDK's event id.
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    pub event_id: Uuid,
    pub issue_id: Uuid,
    pub timestamp: DateTime<Utc>,
    pub title: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(event: Value) -> AppResult<ReplayEvent> {
        ReplayEvent::parse(
            event.to_string().as_bytes(),
            Some("203.0.113.7"),
            Utc::now(),
        )
    }

    fn minimal() -> Value {
        json!({
            "type": "replay_event",
            "replay_id": "36b75d9fa11f45459412a96c41bdf691",
            "event_id": "36b75d9fa11f45459412a96c41bdf691",
            "segment_id": 0,
            "replay_type": "session",
            "replay_start_timestamp": 1710861499.287,
            "timestamp": 1710861507.579,
        })
    }

    #[test]
    fn a_minimal_replay_event_parses() {
        let event = parse(minimal()).unwrap();
        assert_eq!(event.segment_id, 0);
        assert_eq!(event.replay_type, ReplayType::Session);
        assert!(event.started_at < event.timestamp);
        assert_eq!(event.platform, "javascript");
    }

    #[test]
    fn the_replay_id_must_be_a_uuid_and_the_event_id_must_match_it() {
        let mut event = minimal();
        event["replay_id"] = json!("nope");
        assert!(parse(event).is_err());
        let mut event = minimal();
        event["event_id"] = json!("46b75d9fa11f45459412a96c41bdf691");
        assert!(parse(event).is_err());
    }

    #[test]
    fn the_segment_id_must_fit_in_sixteen_bits() {
        let mut event = minimal();
        event["segment_id"] = json!(65_536);
        assert!(parse(event).is_err());
        let mut event = minimal();
        event["segment_id"] = json!(65_535);
        assert_eq!(parse(event).unwrap().segment_id, u16::MAX);
        let mut event = minimal();
        event.as_object_mut().unwrap().remove("segment_id");
        assert!(parse(event).is_err());
    }

    #[test]
    fn an_unknown_replay_type_is_refused() {
        let mut event = minimal();
        event["replay_type"] = json!("video");
        assert!(parse(event).is_err());
    }

    #[test]
    fn lists_keep_a_hundred_distinct_entries() {
        let mut event = minimal();
        let urls: Vec<String> = (0..150).map(|i| format!("https://a.test/{i}")).collect();
        event["urls"] = json!(urls);
        event["trace_ids"] = json!([
            "905aef2282af5fe2ab2c93aa7a340521",
            "905AEF22-82AF-5FE2-AB2C-93AA7A340521",
            "not a trace"
        ]);
        let event = parse(event).unwrap();
        assert_eq!(event.urls.len(), MAX_LIST);
        assert_eq!(event.trace_ids, vec!["905aef2282af5fe2ab2c93aa7a340521"]);
    }

    #[test]
    fn auto_ip_takes_the_client_address_only_when_one_is_kept() {
        let mut event = minimal();
        event["user"] = json!({"ip_address": "{{auto}}", "id": 42});
        let with = parse(event.clone()).unwrap();
        assert_eq!(with.user.ip_address.as_deref(), Some("203.0.113.7"));
        assert_eq!(with.user.id.as_deref(), Some("42"));
        let without = ReplayEvent::parse(event.to_string().as_bytes(), None, Utc::now()).unwrap();
        assert_eq!(without.user.ip_address, None);
    }

    #[test]
    fn contexts_fill_browser_and_os() {
        let mut event = minimal();
        event["contexts"] = json!({
            "browser": {"name": "Firefox", "version": "133.0"},
            "os": {"name": "Linux"},
        });
        let event = parse(event).unwrap();
        assert_eq!(event.browser_name.as_deref(), Some("Firefox"));
        assert_eq!(event.os_name.as_deref(), Some("Linux"));
        assert_eq!(event.os_version, None);
    }

    #[test]
    fn the_user_agent_fills_browser_and_os_when_no_context_does() {
        let mut event = minimal();
        event["request"] = json!({"headers": {"User-Agent":
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.7339.16 Safari/537.36"}});
        let from_agent = parse(event.clone()).unwrap();
        assert_eq!(from_agent.browser_name.as_deref(), Some("Chrome"));
        assert_eq!(from_agent.browser_version.as_deref(), Some("140.0.7339.16"));
        assert_eq!(from_agent.os_name.as_deref(), Some("Linux"));

        event["contexts"] = json!({"browser": {"name": "Firefox"}, "os": {"name": "Ubuntu"}});
        let from_context = parse(event).unwrap();
        assert_eq!(from_context.browser_name.as_deref(), Some("Firefox"));
        assert_eq!(from_context.os_name.as_deref(), Some("Ubuntu"));
    }

    #[test]
    fn user_agents_name_browsers_and_systems_as_ua_parser_does() {
        let cases = [
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1",
                Some("Mobile Safari"),
                Some("18.1"),
                Some("iOS"),
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.2903.86",
                Some("Edge"),
                Some("131.0.2903.86"),
                Some("Windows"),
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:133.0) Gecko/20100101 Firefox/133.0",
                Some("Firefox"),
                Some("133.0"),
                Some("Mac OS X"),
            ),
            (
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
                Some("Chrome Mobile"),
                Some("131.0.0.0"),
                Some("Android"),
            ),
            ("curl/8.5.0", None, None, None),
        ];
        for (agent, browser, version, os) in cases {
            let parsed = UserAgent::parse(agent);
            assert_eq!(parsed.browser, browser, "{agent}");
            assert_eq!(parsed.browser_version, version, "{agent}");
            assert_eq!(parsed.os, os, "{agent}");
        }
        let pairs = json!({"headers": [["user-agent", "curl/8.5.0"]]});
        assert_eq!(user_agent(&pairs), Some("curl/8.5.0"));
    }

    #[test]
    fn merging_lists_keeps_order_and_the_cap() {
        let ours = vec!["a".to_string(), "b".to_string()];
        let merged = merge_list(ours, &["b".to_string(), "c".to_string()]);
        assert_eq!(merged, vec!["a", "b", "c"]);
        let full: Vec<String> = (0..MAX_LIST).map(|i| i.to_string()).collect();
        assert_eq!(merge_list(full, &["x".to_string()]).len(), MAX_LIST);
    }
}
