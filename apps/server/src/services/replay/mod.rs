//! Session Replay (#121): a replay's metadata, kept up to date by each of its
//! segments, and the reads the API makes of it. The recordings themselves
//! go through [`store`].

pub mod scrub;
pub mod store;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::db::DbPool;
use crate::error::{AppError, AppResult};
use crate::models::replay::{
    ReplayDetail, ReplayErrorEvent, ReplayEvent, ReplaySegmentInfo, ReplaySort, ReplaySummary,
    ReplayUser, merge_list,
};

/// What a list of replays is narrowed to.
#[derive(Debug, Default, Clone)]
pub struct ReplayFilter {
    pub environment: Option<String>,
    pub release: Option<String>,
    /// Only replays that started in the last this many hours.
    pub period_hours: Option<i64>,
    /// Only replays during which the SDK saw an error.
    pub with_errors: bool,
    /// Only replays that visited a URL containing this, case aside.
    pub url: Option<String>,
    /// Only replays whose user's id, email or name contains this, case
    /// aside, or whose IP address is this one.
    pub user: Option<String>,
    pub sort: ReplaySort,
    pub order: crate::pagination::SortOrder,
}

/// How long a replay ran, as a SQL expression both orders can sort by.
#[cfg(feature = "postgres")]
const DURATION: &str = "(r.finished_at - r.started_at)";
#[cfg(not(feature = "postgres"))]
const DURATION: &str = "(julianday(r.finished_at) - julianday(r.started_at))";

/// How many errors a replay saw (Relay keeps up to 100 of their ids).
#[cfg(feature = "postgres")]
const ERROR_COUNT: &str = "json_array_length(r.error_ids::json)";
#[cfg(not(feature = "postgres"))]
const ERROR_COUNT: &str = "json_array_length(r.error_ids)";

impl ReplaySort {
    fn column(self) -> &'static str {
        match self {
            ReplaySort::Started => "r.started_at",
            ReplaySort::Duration => DURATION,
            ReplaySort::Errors => ERROR_COUNT,
        }
    }
}

/// A `replays` row.
#[derive(Debug, sqlx::FromRow)]
struct ReplayRow {
    id: Uuid,
    project_id: i32,
    replay_type: String,
    started_at: DateTime<Utc>,
    finished_at: DateTime<Utc>,
    segment_count: i32,
    size: i64,
    error_ids: String,
    trace_ids: String,
    urls: String,
    platform: String,
    release: String,
    environment: String,
    dist: String,
    user_id: Option<String>,
    user_email: Option<String>,
    user_name: Option<String>,
    user_ip: Option<String>,
    browser_name: Option<String>,
    browser_version: Option<String>,
    os_name: Option<String>,
    os_version: Option<String>,
    device_name: Option<String>,
    sdk_name: String,
    sdk_version: String,
}

const COLUMNS: &str = "r.id, r.project_id, r.replay_type, r.started_at, r.finished_at, \
    r.segment_count, r.size, r.error_ids, r.trace_ids, r.urls, r.platform, r.release, \
    r.environment, r.dist, r.user_id, r.user_email, r.user_name, r.user_ip, r.browser_name, \
    r.browser_version, r.os_name, r.os_version, r.device_name, r.sdk_name, r.sdk_version";

fn list_of(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

fn json_of(list: &[String]) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "[]".to_string())
}

impl From<ReplayRow> for ReplaySummary {
    fn from(r: ReplayRow) -> Self {
        Self {
            id: r.id,
            project_id: r.project_id,
            replay_type: r.replay_type,
            started_at: r.started_at,
            finished_at: r.finished_at,
            duration_seconds: (r.finished_at - r.started_at).num_seconds().max(0),
            segment_count: r.segment_count,
            size: r.size,
            error_ids: list_of(&r.error_ids),
            trace_ids: list_of(&r.trace_ids),
            urls: list_of(&r.urls),
            platform: r.platform,
            release: r.release,
            environment: r.environment,
            user: ReplayUser {
                id: r.user_id,
                email: r.user_email,
                username: r.user_name,
                ip_address: r.user_ip,
            },
            browser_name: r.browser_name,
            browser_version: r.browser_version,
            os_name: r.os_name,
            os_version: r.os_version,
            device_name: r.device_name,
            sdk_name: r.sdk_name,
            sdk_version: r.sdk_version,
        }
    }
}

/// `ours` unless it is empty.
fn first(ours: String, theirs: &str) -> String {
    if ours.is_empty() {
        theirs.to_string()
    } else {
        ours
    }
}

fn first_opt(ours: Option<String>, theirs: &Option<String>) -> Option<String> {
    ours.or_else(|| theirs.clone())
}

pub struct ReplayService;

impl ReplayService {
    /// Stores one segment of a replay and folds its `replay_event` into the
    /// replay's row: earliest start, latest end, lists merged, and the first
    /// value seen of everything else (segment 0 carries the most). A
    /// segment stored before changes nothing, so a resent envelope is
    /// harmless. Segments may come in any order.
    ///
    /// A replay id another project already holds is refused: ids are the
    /// SDK's word, and one project's replays never take another's segments.
    pub async fn ingest(
        pool: &DbPool,
        project_id: i32,
        event: &ReplayEvent,
        recording: &store::Transcoded,
        video: Option<&[u8]>,
        now: DateTime<Utc>,
    ) -> AppResult<()> {
        let mut tx = pool.begin().await?;
        // The row first, so the `FOR UPDATE` below always has one to lock:
        // two first segments at once then take turns instead of each
        // inserting a replay the other overwrites.
        sqlx::query(
            "INSERT INTO replays (id, project_id, replay_type, started_at, finished_at, \
             created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $6) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(event.replay_id)
        .bind(project_id)
        .bind(event.replay_type.as_str())
        .bind(event.started_at)
        .bind(event.timestamp)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        #[cfg(feature = "postgres")]
        let lock = " FOR UPDATE";
        #[cfg(not(feature = "postgres"))]
        let lock = "";
        let row: ReplayRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM replays r WHERE r.id = $1{lock}"
        )))
        .bind(event.replay_id)
        .fetch_one(&mut *tx)
        .await?;
        if row.project_id != project_id {
            return Err(AppError::Validation(format!(
                "replay {} belongs to another project",
                event.replay_id
            )));
        }
        let stored = store::put(
            &mut tx,
            event.replay_id,
            event.segment_id,
            event.timestamp,
            recording,
            video,
        )
        .await?;
        if !stored {
            log::debug!(
                "segment {} of replay {} already stored",
                event.segment_id,
                event.replay_id
            );
            return Ok(());
        }
        let size = store::stored_size(recording, video);
        sqlx::query(
            "UPDATE replays SET started_at = $2, finished_at = $3, \
             segment_count = segment_count + 1, size = size + $4, \
             error_ids = $5, trace_ids = $6, urls = $7, platform = $8, release = $9, \
             environment = $10, dist = $11, user_id = $12, user_email = $13, user_name = $14, \
             user_ip = $15, browser_name = $16, browser_version = $17, os_name = $18, \
             os_version = $19, device_name = $20, sdk_name = $21, sdk_version = $22, \
             updated_at = $23 WHERE id = $1",
        )
        .bind(event.replay_id)
        .bind(row.started_at.min(event.started_at))
        .bind(row.finished_at.max(event.timestamp))
        .bind(size)
        .bind(json_of(&merge_list(
            list_of(&row.error_ids),
            &event.error_ids,
        )))
        .bind(json_of(&merge_list(
            list_of(&row.trace_ids),
            &event.trace_ids,
        )))
        .bind(json_of(&merge_list(list_of(&row.urls), &event.urls)))
        .bind(first(row.platform, &event.platform))
        .bind(first(row.release, &event.release))
        .bind(first(row.environment, &event.environment))
        .bind(first(row.dist, &event.dist))
        .bind(first_opt(row.user_id, &event.user.id))
        .bind(first_opt(row.user_email, &event.user.email))
        .bind(first_opt(row.user_name, &event.user.username))
        .bind(first_opt(row.user_ip, &event.user.ip_address))
        .bind(first_opt(row.browser_name, &event.browser_name))
        .bind(first_opt(row.browser_version, &event.browser_version))
        .bind(first_opt(row.os_name, &event.os_name))
        .bind(first_opt(row.os_version, &event.os_version))
        .bind(first_opt(row.device_name, &event.device_name))
        .bind(first(row.sdk_name, &event.sdk_name))
        .bind(first(row.sdk_version, &event.sdk_version))
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// A page of the project's replays, the latest started first, and how
    /// many there are in all.
    pub async fn list(
        pool: &DbPool,
        project_id: i32,
        filter: &ReplayFilter,
        page: i64,
        per_page: i64,
    ) -> AppResult<(Vec<ReplaySummary>, i64)> {
        let since = filter
            .period_hours
            .map(|h| Utc::now() - chrono::Duration::hours(h));
        let narrow = |qb: &mut sqlx::QueryBuilder<crate::db::Db>| {
            qb.push(" WHERE r.project_id = ").push_bind(project_id);
            if let Some(env) = &filter.environment {
                qb.push(" AND r.environment = ").push_bind(env.clone());
            }
            if let Some(release) = &filter.release {
                qb.push(" AND r.release = ").push_bind(release.clone());
            }
            if let Some(since) = since {
                qb.push(" AND r.started_at >= ").push_bind(since);
            }
            if filter.with_errors {
                qb.push(" AND r.error_ids <> '[]'");
            }
            if let Some(url) = crate::db::dialect::like_pattern(filter.url.as_deref()) {
                qb.push(" AND LOWER(r.urls) LIKE ")
                    .push_bind(url)
                    .push(" ESCAPE '\\'");
            }
            let user = filter
                .user
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty());
            if let (Some(user), Some(like)) = (user, crate::db::dialect::like_pattern(user)) {
                qb.push(" AND (");
                for (i, column) in ["r.user_id", "r.user_email", "r.user_name"]
                    .iter()
                    .enumerate()
                {
                    if i > 0 {
                        qb.push(" OR ");
                    }
                    qb.push(format!("LOWER({column}) LIKE "))
                        .push_bind(like.clone())
                        .push(" ESCAPE '\\'");
                }
                qb.push(" OR r.user_ip = ")
                    .push_bind(user.to_string())
                    .push(")");
            }
        };
        let mut count = sqlx::QueryBuilder::<crate::db::Db>::new("SELECT COUNT(*) FROM replays r");
        narrow(&mut count);
        let total: i64 = count.build_query_scalar().fetch_one(pool).await?;

        let mut qb =
            sqlx::QueryBuilder::<crate::db::Db>::new(format!("SELECT {COLUMNS} FROM replays r"));
        narrow(&mut qb);
        // Ties, and the default, newest first.
        qb.push(format!(
            " ORDER BY {} {}, r.started_at DESC, r.id LIMIT ",
            filter.sort.column(),
            filter.order.as_str()
        ))
        .push_bind(per_page)
        .push(" OFFSET ")
        .push_bind((page - 1).max(0) * per_page);
        let rows: Vec<ReplayRow> = qb.build_query_as().fetch_all(pool).await?;
        Ok((rows.into_iter().map(Into::into).collect(), total))
    }

    /// One of the project's replays, with its segments and the errors
    /// stored from it.
    pub async fn get(pool: &DbPool, project_id: i32, replay_id: Uuid) -> AppResult<ReplayDetail> {
        let row: Option<ReplayRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM replays r WHERE r.project_id = $1 AND r.id = $2"
        )))
        .bind(project_id)
        .bind(replay_id)
        .fetch_optional(pool)
        .await?;
        let row = row.ok_or_else(|| AppError::NotFound(format!("Replay {replay_id} not found")))?;
        let segments: Vec<ReplaySegmentInfo> = sqlx::query_as(
            "SELECT segment_id, timestamp, raw_size, size, video_size FROM replay_segments \
             WHERE replay_id = $1 ORDER BY segment_id",
        )
        .bind(replay_id)
        .fetch_all(pool)
        .await?;
        #[derive(sqlx::FromRow)]
        struct EventRow {
            id: Uuid,
            event_id: Uuid,
            issue_id: Uuid,
            timestamp: DateTime<Utc>,
            calculated_type: String,
            calculated_value: String,
        }
        let events: Vec<EventRow> = sqlx::query_as(
            "SELECT id, event_id, issue_id, timestamp, calculated_type, calculated_value \
             FROM events WHERE project_id = $1 AND replay_id = $2 ORDER BY timestamp LIMIT 100",
        )
        .bind(project_id)
        .bind(replay_id)
        .fetch_all(pool)
        .await?;
        let events = events
            .into_iter()
            .map(|e| ReplayErrorEvent {
                id: e.id,
                event_id: e.event_id,
                issue_id: e.issue_id,
                timestamp: e.timestamp,
                title: match (e.calculated_type.is_empty(), e.calculated_value.is_empty()) {
                    (false, false) => format!("{}: {}", e.calculated_type, e.calculated_value),
                    (false, true) => e.calculated_type,
                    _ => e.calculated_value,
                },
            })
            .collect();
        Ok(ReplayDetail {
            replay: row.into(),
            segments,
            events,
        })
    }

    /// The replays an issue's stored events happened in, the latest first.
    pub async fn for_issue(
        pool: &DbPool,
        project_id: i32,
        issue_id: Uuid,
        limit: i64,
    ) -> AppResult<Vec<ReplaySummary>> {
        let rows: Vec<ReplayRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM replays r WHERE r.project_id = $1 AND r.id IN ( \
                 SELECT replay_id FROM events WHERE issue_id = $2 AND replay_id IS NOT NULL) \
             ORDER BY r.started_at DESC LIMIT $3"
        )))
        .bind(project_id)
        .bind(issue_id)
        .bind(limit)
        .fetch_all(pool)
        .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Deletes one of the project's replays with its recordings.
    pub async fn delete(pool: &DbPool, project_id: i32, replay_id: Uuid) -> AppResult<()> {
        let deleted = sqlx::query("DELETE FROM replays WHERE project_id = $1 AND id = $2")
            .bind(project_id)
            .bind(replay_id)
            .execute(pool)
            .await?
            .rows_affected();
        if deleted == 0 {
            return Err(AppError::NotFound(format!("Replay {replay_id} not found")));
        }
        Ok(())
    }

    /// Deletes up to `limit` of the project's replays that ended before
    /// `cutoff`, with their recordings; returns how many.
    pub async fn delete_expired(
        pool: &DbPool,
        project_id: i32,
        cutoff: DateTime<Utc>,
        limit: i64,
    ) -> AppResult<i64> {
        Ok(sqlx::query(
            "DELETE FROM replays WHERE id IN ( \
                 SELECT id FROM replays WHERE project_id = $1 AND finished_at < $2 LIMIT $3)",
        )
        .bind(project_id)
        .bind(cutoff)
        .bind(limit)
        .execute(pool)
        .await?
        .rows_affected() as i64)
    }
}
