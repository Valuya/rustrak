//! Session Replay (#121): a project's replays, their recordings, and the
//! replays an issue happened in.

use actix_web::http::header;
use actix_web::{HttpRequest, HttpResponse, web};
use bytes::Bytes;
use uuid::Uuid;

use crate::auth::ApiActor;
use crate::db::DbPool;
use crate::error::AppResult;
use crate::models::rbac::{Action, Resource};
use crate::pagination::OffsetPaginatedResponse;
use crate::services::replay::{ReplayFilter, ReplayService, store};

/// How many replays an issue lists.
const ISSUE_REPLAYS: i64 = 50;

/// Which replays a list is over.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "openapi", derive(utoipa::IntoParams))]
pub struct ListReplaysQuery {
    /// Page number (1-indexed, default: 1)
    #[serde(default = "crate::pagination::default_page")]
    #[cfg_attr(feature = "openapi", param(minimum = 1))]
    pub page: i64,
    /// Items per page (default: 20, max: 100)
    #[serde(default = "crate::pagination::default_per_page")]
    #[cfg_attr(feature = "openapi", param(minimum = 1, maximum = 100))]
    pub per_page: i64,
    /// Only the replays recorded in this environment.
    pub environment: Option<String>,
    /// Only the replays of this release.
    pub release: Option<String>,
    /// Only the replays started in this window (`24h`, `7d`, `14d`...); all
    /// time if absent.
    pub period: Option<String>,
    /// Only the replays during which the SDK saw an error.
    #[serde(default)]
    pub with_errors: bool,
    /// Only the replays that visited a URL containing this, case aside.
    pub url: Option<String>,
    /// Only the replays whose user's id, email or name contains this, case
    /// aside, or whose IP address is this one.
    pub user: Option<String>,
    /// `started` (default), `duration` or `errors`.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", param(inline))]
    pub sort: crate::models::replay::ReplaySort,
    /// `desc` (default) or `asc`.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", param(inline))]
    pub order: crate::pagination::SortOrder,
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/api/projects/{project_id}/replays",
    operation_id = "replays.list",
    tag = "Replays",
    params(
        ("project_id" = i32, Path, description = "Project ID"),
        ListReplaysQuery,
    ),
    responses(
        (status = 200, description = "A page of replays, the latest started first unless sorted otherwise", body = inline(crate::pagination::OffsetPaginatedResponse<crate::models::replay::ReplaySummary>)),
        (status = 400, description = "An invalid page size", body = crate::error::ErrorResponse),
        (status = 401, description = "Unauthorized", body = crate::error::ErrorResponse),
        (status = 403, description = "Forbidden", body = crate::error::ErrorResponse),
        (status = 404, description = "Not found", body = crate::error::ErrorResponse),
    ),
    security(("bearer_auth" = [])),
))]
/// Lists a project's session replays, the latest started first, or by
/// duration or error count.
pub async fn list_replays(
    pool: web::Data<DbPool>,
    path: web::Path<i32>,
    query: web::Query<ListReplaysQuery>,
    actor: ApiActor,
) -> AppResult<HttpResponse> {
    let project_id = path.into_inner();
    actor.require(Resource::Replays, Action::Read, Some(project_id))?;
    let page = query.page.max(1);
    let per_page = crate::pagination::per_page(query.per_page)?;
    let given = |v: &Option<String>| v.clone().filter(|v| !v.is_empty());
    let filter = ReplayFilter {
        environment: given(&query.environment),
        release: given(&query.release),
        period_hours: crate::routes::period::parse_period_hours(query.period.as_deref()),
        with_errors: query.with_errors,
        url: given(&query.url),
        user: given(&query.user),
        sort: query.sort,
        order: query.order,
    };
    let (items, total) =
        ReplayService::list(pool.get_ref(), project_id, &filter, page, per_page).await?;
    Ok(HttpResponse::Ok().json(OffsetPaginatedResponse::new(items, total, page, per_page)))
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/api/projects/{project_id}/replays/{replay_id}",
    operation_id = "replays.get",
    tag = "Replays",
    params(
        ("project_id" = i32, Path, description = "Project ID"),
        ("replay_id" = uuid::Uuid, Path, description = "Replay ID"),
    ),
    responses(
        (status = 200, description = "The replay, its segments and the errors stored from it", body = crate::models::replay::ReplayDetail),
        (status = 401, description = "Unauthorized", body = crate::error::ErrorResponse),
        (status = 403, description = "Forbidden", body = crate::error::ErrorResponse),
        (status = 404, description = "Not found", body = crate::error::ErrorResponse),
    ),
    security(("bearer_auth" = [])),
))]
/// Returns a replay with the list of its segments and the error events
/// stored from it.
pub async fn get_replay(
    pool: web::Data<DbPool>,
    path: web::Path<(i32, Uuid)>,
    actor: ApiActor,
) -> AppResult<HttpResponse> {
    let (project_id, replay_id) = path.into_inner();
    actor.require(Resource::Replays, Action::Read, Some(project_id))?;
    let replay = ReplayService::get(pool.get_ref(), project_id, replay_id).await?;
    Ok(HttpResponse::Ok().json(replay))
}

/// rrweb's events, as the SDK recorded them: a JSON array.
#[cfg(feature = "openapi")]
#[derive(utoipa::ToSchema)]
#[schema(value_type = Vec<Object>)]
pub struct ReplayRecording(#[allow(dead_code)] Vec<serde_json::Value>);

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/api/projects/{project_id}/replays/{replay_id}/segments/{segment_id}",
    operation_id = "replays.getSegment",
    tag = "Replays",
    params(
        ("project_id" = i32, Path, description = "Project ID"),
        ("replay_id" = uuid::Uuid, Path, description = "Replay ID"),
        ("segment_id" = i32, Path, description = "Segment number, from 0"),
    ),
    responses(
        (status = 200, description = "The segment's rrweb events", body = ReplayRecording),
        (status = 401, description = "Unauthorized", body = crate::error::ErrorResponse),
        (status = 403, description = "Forbidden", body = crate::error::ErrorResponse),
        (status = 404, description = "Not found", body = crate::error::ErrorResponse),
    ),
    security(("bearer_auth" = [])),
))]
/// Returns one segment of a replay: the rrweb events a player replays.
pub async fn get_replay_segment(
    req: HttpRequest,
    pool: web::Data<DbPool>,
    path: web::Path<(i32, Uuid, i32)>,
    actor: ApiActor,
) -> AppResult<HttpResponse> {
    let (project_id, replay_id, segment_id) = path.into_inner();
    actor.require(Resource::Replays, Action::Read, Some(project_id))?;
    let stored = store::open(pool.get_ref(), project_id, replay_id, segment_id).await?;
    let mut response = HttpResponse::Ok();
    response
        .content_type("application/json")
        .insert_header((header::VARY, "Accept-Encoding"))
        // A segment never changes once stored.
        .insert_header((header::CACHE_CONTROL, "private, max-age=86400, immutable"));
    // Stored as zstd: a browser that takes it gets the bytes as they are,
    // and the server spends nothing on it.
    if accepts_zstd(&req)
        && let Some(frame) = store::zstd_frame(&stored)
    {
        return Ok(response
            .insert_header((header::CONTENT_ENCODING, "zstd"))
            .body(frame));
    }
    Ok(response.streaming(inflate(stored)))
}

/// A segment's video. Untyped in the spec, as attachments are: the client
/// validates bodies with zod, which has no type for a binary one.
#[cfg(feature = "openapi")]
#[derive(utoipa::ToSchema)]
#[schema(value_type = Value)]
pub struct ReplayVideo(#[allow(dead_code)] Vec<u8>);

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/api/projects/{project_id}/replays/{replay_id}/segments/{segment_id}/video",
    operation_id = "replays.getSegmentVideo",
    tag = "Replays",
    params(
        ("project_id" = i32, Path, description = "Project ID"),
        ("replay_id" = uuid::Uuid, Path, description = "Replay ID"),
        ("segment_id" = i32, Path, description = "Segment number, from 0"),
    ),
    responses(
        (status = 200, description = "The segment's video, as the mobile SDK recorded it", body = ReplayVideo, content_type = "video/mp4"),
        (status = 206, description = "The byte range asked for with `Range`", body = ReplayVideo, content_type = "video/mp4"),
        (status = 401, description = "Unauthorized", body = crate::error::ErrorResponse),
        (status = 403, description = "Forbidden", body = crate::error::ErrorResponse),
        (status = 404, description = "Not found, or a web segment, which has no video", body = crate::error::ErrorResponse),
        (status = 416, description = "The range asked for is outside the video", body = crate::error::ErrorResponse),
    ),
    security(("bearer_auth" = [])),
))]
/// Returns a mobile replay segment's video (mp4). Takes one `Range`, as a
/// `<video>` element asks for it: Safari plays nothing without one.
pub async fn get_replay_segment_video(
    req: HttpRequest,
    pool: web::Data<DbPool>,
    path: web::Path<(i32, Uuid, i32)>,
    actor: ApiActor,
) -> AppResult<HttpResponse> {
    let (project_id, replay_id, segment_id) = path.into_inner();
    actor.require(Resource::Replays, Action::Read, Some(project_id))?;
    let video = store::open_video(pool.get_ref(), project_id, replay_id, segment_id).await?;
    let len = video.len() as u64;
    let range = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|v| byte_range(v, len));
    let mut response = match range {
        // An unreadable or multi-part range is ignored, as RFC 9110 allows.
        None | Some(Err(RangeError::Ignored)) => HttpResponse::Ok(),
        Some(Err(RangeError::Unsatisfiable)) => {
            return Ok(HttpResponse::RangeNotSatisfiable()
                .insert_header((header::CONTENT_RANGE, format!("bytes */{len}")))
                .json(crate::error::ErrorResponse {
                    error: crate::error::ErrorDetail {
                        error_type: "range_not_satisfiable".into(),
                        message: format!("The video is {len} bytes"),
                        fields: vec![],
                        incident_id: None,
                    },
                }));
        }
        Some(Ok((start, end))) => {
            return Ok(HttpResponse::PartialContent()
                .content_type("video/mp4")
                .insert_header((header::ACCEPT_RANGES, "bytes"))
                .insert_header((header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}")))
                .insert_header((header::CACHE_CONTROL, "private, max-age=86400, immutable"))
                .body(video.slice(start as usize..=end as usize)));
        }
    };
    Ok(response
        .content_type("video/mp4")
        .insert_header((header::ACCEPT_RANGES, "bytes"))
        // A segment never changes once stored.
        .insert_header((header::CACHE_CONTROL, "private, max-age=86400, immutable"))
        .body(video))
}

#[derive(Debug, PartialEq)]
enum RangeError {
    Ignored,
    Unsatisfiable,
}

/// The first and last byte of a single `bytes=` range over `len` bytes.
fn byte_range(header: &str, len: u64) -> Result<(u64, u64), RangeError> {
    let spec = header
        .trim()
        .strip_prefix("bytes=")
        .ok_or(RangeError::Ignored)?;
    if spec.contains(',') {
        return Err(RangeError::Ignored);
    }
    let (first, last) = spec.split_once('-').ok_or(RangeError::Ignored)?;
    let number = |s: &str| s.trim().parse::<u64>().map_err(|_| RangeError::Ignored);
    let (start, end) = match (first.trim().is_empty(), last.trim().is_empty()) {
        // `bytes=-N`: the last N bytes.
        (true, false) => {
            let suffix = number(last)?;
            if suffix == 0 {
                return Err(RangeError::Unsatisfiable);
            }
            (
                len.saturating_sub(suffix),
                len.checked_sub(1).ok_or(RangeError::Unsatisfiable)?,
            )
        }
        (false, true) => (number(first)?, len.saturating_sub(1)),
        (false, false) => (number(first)?, number(last)?.min(len.saturating_sub(1))),
        (true, true) => return Err(RangeError::Ignored),
    };
    if start >= len || start > end {
        return Err(RangeError::Unsatisfiable);
    }
    Ok((start, end))
}

fn accepts_zstd(req: &HttpRequest) -> bool {
    req.headers()
        .get_all(header::ACCEPT_ENCODING)
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|coding| {
            let mut parts = coding.split(';');
            let name = parts.next().unwrap_or("").trim();
            let refused = parts.any(|p| matches!(p.trim(), "q=0" | "q=0.0" | "q=0.00" | "q=0.000"));
            name.eq_ignore_ascii_case("zstd") && !refused
        })
}

/// The recording's JSON, inflated a chunk at a time on a blocking thread,
/// so a large segment is never whole in memory.
fn inflate(
    stored: Bytes,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + 'static {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(2);
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut reader = match store::decoder(&stored) {
            Ok(reader) => reader,
            Err(e) => {
                let _ = tx.blocking_send(Err(std::io::Error::other(e.to_string())));
                return;
            }
        };
        loop {
            let mut chunk = vec![0; 64 * 1024];
            match reader.read(&mut chunk) {
                Ok(0) => return,
                Ok(n) => {
                    chunk.truncate(n);
                    if tx.blocking_send(Ok(Bytes::from(chunk))).is_err() {
                        return;
                    }
                }
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    return;
                }
            }
        }
    });
    futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
}

#[cfg_attr(feature = "openapi", utoipa::path(
    delete,
    path = "/api/projects/{project_id}/replays/{replay_id}",
    operation_id = "replays.delete",
    tag = "Replays",
    params(
        ("project_id" = i32, Path, description = "Project ID"),
        ("replay_id" = uuid::Uuid, Path, description = "Replay ID"),
    ),
    responses(
        (status = 204, description = "The replay and its recordings are gone"),
        (status = 401, description = "Unauthorized", body = crate::error::ErrorResponse),
        (status = 403, description = "Forbidden", body = crate::error::ErrorResponse),
        (status = 404, description = "Not found", body = crate::error::ErrorResponse),
    ),
    security(("bearer_auth" = [])),
))]
/// Deletes a replay with all of its recordings, for a request to erase a
/// person's data.
pub async fn delete_replay(
    pool: web::Data<DbPool>,
    path: web::Path<(i32, Uuid)>,
    actor: ApiActor,
) -> AppResult<HttpResponse> {
    let (project_id, replay_id) = path.into_inner();
    actor.require(Resource::Replays, Action::Delete, Some(project_id))?;
    ReplayService::delete(pool.get_ref(), project_id, replay_id).await?;
    Ok(HttpResponse::NoContent().finish())
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/api/projects/{project_id}/issues/{issue_id}/replays",
    operation_id = "replays.listForIssue",
    tag = "Replays",
    params(
        ("project_id" = i32, Path, description = "Project ID"),
        ("issue_id" = uuid::Uuid, Path, description = "Issue ID"),
    ),
    responses(
        (status = 200, description = "Up to 50 replays the issue's stored events happened in, the latest first", body = Vec<crate::models::replay::ReplaySummary>),
        (status = 401, description = "Unauthorized", body = crate::error::ErrorResponse),
        (status = 403, description = "Forbidden", body = crate::error::ErrorResponse),
        (status = 404, description = "Not found", body = crate::error::ErrorResponse),
    ),
    security(("bearer_auth" = [])),
))]
/// Lists the replays an issue's events happened in, from their
/// `contexts.replay`.
pub async fn list_issue_replays(
    pool: web::Data<DbPool>,
    path: web::Path<(i32, Uuid)>,
    actor: ApiActor,
) -> AppResult<HttpResponse> {
    let (project_id, issue_id) = path.into_inner();
    actor.require(Resource::Replays, Action::Read, Some(project_id))?;
    let replays =
        ReplayService::for_issue(pool.get_ref(), project_id, issue_id, ISSUE_REPLAYS).await?;
    Ok(HttpResponse::Ok().json(replays))
}

pub fn configure_project(cfg: &mut web::ServiceConfig) {
    cfg.route("/replays", web::get().to(list_replays))
        .route("/replays/{replay_id}", web::get().to(get_replay))
        .route("/replays/{replay_id}", web::delete().to(delete_replay))
        .route(
            "/replays/{replay_id}/segments/{segment_id}",
            web::get().to(get_replay_segment),
        )
        .route(
            "/replays/{replay_id}/segments/{segment_id}/video",
            web::get().to(get_replay_segment_video),
        )
        .route(
            "/issues/{issue_id}/replays",
            web::get().to(list_issue_replays),
        );
}

#[cfg(test)]
mod tests {
    use super::{RangeError, accepts_zstd, byte_range};

    #[test]
    fn a_single_byte_range_is_read() {
        assert_eq!(byte_range("bytes=0-", 100), Ok((0, 99)));
        assert_eq!(byte_range("bytes=10-19", 100), Ok((10, 19)));
        assert_eq!(byte_range("bytes=90-500", 100), Ok((90, 99)));
        assert_eq!(byte_range("bytes=-10", 100), Ok((90, 99)));
        assert_eq!(byte_range("bytes=-500", 100), Ok((0, 99)));
        assert_eq!(
            byte_range("bytes=100-", 100),
            Err(RangeError::Unsatisfiable)
        );
        assert_eq!(
            byte_range("bytes=20-10", 100),
            Err(RangeError::Unsatisfiable)
        );
        assert_eq!(byte_range("bytes=-0", 100), Err(RangeError::Unsatisfiable));
        assert_eq!(byte_range("bytes=0-1,5-6", 100), Err(RangeError::Ignored));
        assert_eq!(byte_range("items=0-1", 100), Err(RangeError::Ignored));
        assert_eq!(byte_range("bytes=x-1", 100), Err(RangeError::Ignored));
    }
    use actix_web::test::TestRequest;

    #[test]
    fn zstd_is_served_only_to_who_takes_it() {
        let with = |v: &str| {
            accepts_zstd(
                &TestRequest::default()
                    .insert_header(("Accept-Encoding", v))
                    .to_http_request(),
            )
        };
        assert!(with("gzip, deflate, br, zstd"));
        assert!(with("ZSTD;q=0.5"));
        assert!(!with("gzip, br"));
        assert!(!with("zstd;q=0"));
        assert!(!accepts_zstd(&TestRequest::default().to_http_request()));
    }
}
