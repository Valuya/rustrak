//! Unmerging part of an issue, as Sentry's unmerge (`tasks/unmerge.py`,
//! `GroupHashesEndpoint.delete`): the grouping hashes named leave the issue
//! for a new one, which takes their events, so their next events land there,
//! and the counts and places seen they bring.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::{Db, DbPool};
use crate::digest::processors::ErrorProcessor;
use crate::error::{AppError, AppResult};
use crate::models::Issue;
use crate::services::grouping::DenormalizedFields;
use crate::services::{IssueService, IssueSocialService};

type Connection = <Db as sqlx::Database>::Connection;

/// The activity left on the issue the hashes left (`UNMERGE_SOURCE`).
pub const ACTIVITY_UNMERGE_SOURCE: &str = "unmerge_source";
/// The activity left on the issue they went to (`UNMERGE_DESTINATION`).
pub const ACTIVITY_UNMERGE_DESTINATION: &str = "unmerge_destination";

/// What an unmerge did: the issue the hashes left, and the new one.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UnmergeOutcome {
    pub source: Uuid,
    pub destination: Uuid,
}

/// The other side of an unmerge, as each issue's activity remembers it.
#[derive(Debug, Serialize, Deserialize)]
struct UnmergeActivity {
    /// The other issue's id.
    id: Uuid,
    #[serde(rename = "shortId")]
    short_id: String,
    /// The grouping hashes that moved.
    fingerprints: Vec<String>,
    /// How many of their events moved with them.
    count: i64,
}

/// The newest of the moving events, which titles the new issue, as the
/// latest event titles an issue.
#[derive(sqlx::FromRow)]
struct LatestEvent {
    calculated_type: String,
    calculated_value: String,
    transaction: String,
    last_frame_filename: String,
    last_frame_module: String,
    last_frame_function: String,
    level: String,
    platform: String,
    release: String,
}

/// Where the moving events were seen, per environment.
#[derive(sqlx::FromRow)]
struct EnvironmentShare {
    environment: String,
    first_seen: DateTime<Utc>,
    last_seen: DateTime<Utc>,
    event_count: i64,
}

pub struct IssueUnmergeService;

impl IssueUnmergeService {
    /// Moves the grouping hashes `hashes` of issue `issue_id` (of
    /// `project_id`) to a new issue, with their events.
    ///
    /// Refused with a 400 when none is named, when one is not the issue's,
    /// when they are all of its hashes (Sentry: the issue would be left
    /// empty), or when none of their events is left to start the new issue.
    pub async fn unmerge(
        pool: &DbPool,
        errors: &ErrorProcessor,
        project_id: i32,
        project_slug: &str,
        issue_id: Uuid,
        hashes: &[String],
        user_id: Option<i32>,
    ) -> AppResult<UnmergeOutcome> {
        let wanted: HashSet<&str> = hashes.iter().map(String::as_str).collect();
        if wanted.is_empty() {
            return Err(AppError::Validation(
                "Name at least one hash to unmerge".to_string(),
            ));
        }
        // As a merge: no digest batch folds an event into this issue while
        // its hashes move.
        #[cfg(feature = "sqlite")]
        let _turn = errors.write_turn().await;
        #[cfg(not(feature = "sqlite"))]
        let _ = errors;
        let mut tx = crate::db::begin_write(pool).await?;
        // The digest's lock on creating issues, before the issue row as it
        // takes them: the new issue takes the project's next `digest_order`.
        crate::services::ResolutionService::lock_project(&mut tx, project_id).await?;
        let source = lock_issue(&mut tx, project_id, issue_id).await?;

        let owned: Vec<(i32, String)> =
            sqlx::query_as("SELECT id, grouping_key_hash FROM groupings WHERE issue_id = $1")
                .bind(issue_id)
                .fetch_all(&mut *tx)
                .await?;
        let moving: Vec<&(i32, String)> = owned
            .iter()
            .filter(|(_, hash)| wanted.contains(hash.as_str()))
            .collect();
        if moving.len() != wanted.len() {
            return Err(AppError::Validation(
                "Only the issue's own hashes can be unmerged".to_string(),
            ));
        }
        if moving.len() == owned.len() {
            return Err(AppError::Validation(
                "Unable to unmerge all hashes: the issue would be left without any".to_string(),
            ));
        }
        let grouping_ids: Vec<i32> = moving.iter().map(|(id, _)| *id).collect();
        let fingerprints: Vec<String> = moving.iter().map(|(_, hash)| hash.clone()).collect();

        let latest = latest_event(&mut tx, issue_id, &grouping_ids)
            .await?
            .ok_or_else(|| {
                AppError::Validation(
                    "No event of these hashes is left to start a new issue".to_string(),
                )
            })?;
        let (first_seen, last_seen, count, first_release) =
            span_of(&mut tx, issue_id, &grouping_ids).await?;

        let destination = IssueService::create_in(
            &mut tx,
            project_id,
            first_seen,
            &DenormalizedFields {
                calculated_type: latest.calculated_type,
                calculated_value: latest.calculated_value,
                transaction: latest.transaction,
                last_frame_filename: latest.last_frame_filename,
                last_frame_module: latest.last_frame_module,
                last_frame_function: latest.last_frame_function,
                culprit: source.culprit.clone(),
                logger: source.logger.clone(),
                release: first_release,
            },
            Some(latest.level.as_str()).filter(|level| !level.is_empty()),
            Some(latest.platform.as_str()).filter(|platform| !platform.is_empty()),
            (&source.issue_category, &source.issue_type),
            // What the digest would start it at: its type's, else the
            // level's. Not the source's, which someone may have changed.
            crate::digest::occurrence::Kind::of_type(&source.issue_type).map(|kind| kind.priority),
        )
        .await?;
        let moved_count = i32::try_from(count).unwrap_or(i32::MAX);
        sqlx::query(
            "UPDATE issues SET last_seen = $1, last_release = $2, \
             digested_event_count = $3, stored_event_count = $3 WHERE id = $4",
        )
        .bind(last_seen)
        .bind(&latest.release)
        .bind(moved_count)
        .bind(destination.id)
        .execute(&mut *tx)
        .await?;

        let shares = environment_shares(&mut tx, issue_id, &grouping_ids).await?;
        move_events(&mut tx, issue_id, destination.id, &grouping_ids).await?;
        split_environments(&mut tx, project_id, issue_id, destination.id, &shares).await?;
        shrink_source(&mut tx, &source, moved_count).await?;

        let source_activity = UnmergeActivity {
            id: destination.id,
            short_id: destination.short_id(project_slug),
            fingerprints: fingerprints.clone(),
            count,
        };
        let destination_activity = UnmergeActivity {
            id: source.id,
            short_id: source.short_id(project_slug),
            fingerprints,
            count,
        };
        for (issue, activity_type, activity) in [
            (source.id, ACTIVITY_UNMERGE_SOURCE, &source_activity),
            (
                destination.id,
                ACTIVITY_UNMERGE_DESTINATION,
                &destination_activity,
            ),
        ] {
            let data = serde_json::to_string(activity)
                .map_err(|error| AppError::Internal(error.to_string()))?;
            IssueSocialService::add_activity_on(&mut tx, issue, user_id, activity_type, &data)
                .await?;
        }

        tx.commit().await?;
        Ok(UnmergeOutcome {
            source: source.id,
            destination: destination.id,
        })
    }
}

/// The issue, locked for the unmerge on PostgreSQL, as a merge locks it;
/// SQLite's write transaction already holds the only write lock.
///
/// Plan (PostgreSQL `EXPLAIN`, production): `LockRows` over one index
/// scan, `issues_pkey` on a populated table (on a project of a few issues
/// the planner reads `idx_issues_project_first_seen` and filters the id).
async fn lock_issue(
    connection: &mut Connection,
    project_id: i32,
    issue_id: Uuid,
) -> AppResult<Issue> {
    #[cfg(feature = "postgres")]
    let sql = "SELECT * FROM issues WHERE id = $1 AND project_id = $2 FOR UPDATE";
    #[cfg(not(feature = "postgres"))]
    let sql = "SELECT * FROM issues WHERE id = $1 AND project_id = $2";
    sqlx::query_as::<_, Issue>(sql)
        .bind(issue_id)
        .bind(project_id)
        .fetch_optional(&mut *connection)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Issue {issue_id} not found")))
}

/// Pushes `AND grouping_id IN (...)` for the moving hashes.
fn push_groupings(query: &mut sqlx::QueryBuilder<Db>, grouping_ids: &[i32]) {
    query.push(" AND grouping_id IN (");
    let mut list = query.separated(", ");
    for grouping_id in grouping_ids {
        list.push_bind(*grouping_id);
    }
    query.push(")");
}

/// Plan (PostgreSQL `EXPLAIN (ANALYZE, BUFFERS)`, production): `Limit` over
/// an index scan of `idx_events_issue_timestamp` on `issue_id`, already in
/// order, the groupings filtered there; 3 buffers.
async fn latest_event(
    connection: &mut Connection,
    issue_id: Uuid,
    grouping_ids: &[i32],
) -> AppResult<Option<LatestEvent>> {
    let mut query = sqlx::QueryBuilder::<Db>::new(
        "SELECT calculated_type, calculated_value, \"transaction\", last_frame_filename, \
         last_frame_module, last_frame_function, level, platform, release \
         FROM events WHERE issue_id = ",
    );
    query.push_bind(issue_id);
    push_groupings(&mut query, grouping_ids);
    query.push(" ORDER BY timestamp DESC, id DESC LIMIT 1");
    Ok(query
        .build_query_as::<LatestEvent>()
        .fetch_optional(&mut *connection)
        .await?)
}

/// First and last seen, count, and the first event's release, of the
/// moving events.
///
/// Plans (PostgreSQL `EXPLAIN (ANALYZE, BUFFERS)`, production): the
/// aggregate over an index scan of `idx_events_grouping` on `grouping_id`,
/// the issue filtered there (2 buffers); the first release as
/// [`latest_event`].
async fn span_of(
    connection: &mut Connection,
    issue_id: Uuid,
    grouping_ids: &[i32],
) -> AppResult<(DateTime<Utc>, DateTime<Utc>, i64, String)> {
    let mut query = sqlx::QueryBuilder::<Db>::new(
        "SELECT MIN(timestamp), MAX(timestamp), COUNT(*) FROM events WHERE issue_id = ",
    );
    query.push_bind(issue_id);
    push_groupings(&mut query, grouping_ids);
    let (first_seen, last_seen, count): (DateTime<Utc>, DateTime<Utc>, i64) =
        query.build_query_as().fetch_one(&mut *connection).await?;

    let mut first = sqlx::QueryBuilder::<Db>::new("SELECT release FROM events WHERE issue_id = ");
    first.push_bind(issue_id);
    push_groupings(&mut first, grouping_ids);
    first.push(" ORDER BY timestamp ASC, id ASC LIMIT 1");
    let first_release: String = first
        .build_query_scalar()
        .fetch_one(&mut *connection)
        .await?;
    Ok((first_seen, last_seen, count, first_release))
}

/// Where the moving events were seen, before they move.
///
/// Plan (PostgreSQL `EXPLAIN (ANALYZE, BUFFERS)`, production): a
/// `GroupAggregate` over a sort of an index scan of `idx_events_grouping`;
/// 5 buffers.
async fn environment_shares(
    connection: &mut Connection,
    issue_id: Uuid,
    grouping_ids: &[i32],
) -> AppResult<Vec<EnvironmentShare>> {
    let mut query = sqlx::QueryBuilder::<Db>::new(
        "SELECT environment, MIN(ingested_at) AS first_seen, MAX(ingested_at) AS last_seen, \
         COUNT(*) AS event_count FROM events WHERE environment <> '' AND issue_id = ",
    );
    query.push_bind(issue_id);
    push_groupings(&mut query, grouping_ids);
    query.push(" GROUP BY environment");
    Ok(query
        .build_query_as::<EnvironmentShare>()
        .fetch_all(&mut *connection)
        .await?)
}

/// The hashes, their events, and the user reports about those events, to
/// the new issue.
///
/// Plans (PostgreSQL `EXPLAIN`, production, not run): index scans of
/// `idx_events_grouping` on `grouping_id` and of `groupings_pkey`; the
/// reports a nested loop semi join of `idx_user_reports_issue` and
/// `idx_events_issue_ingested`, both on `issue_id`.
async fn move_events(
    connection: &mut Connection,
    source: Uuid,
    destination: Uuid,
    grouping_ids: &[i32],
) -> AppResult<()> {
    let mut events = sqlx::QueryBuilder::<Db>::new("UPDATE events SET issue_id = ");
    events
        .push_bind(destination)
        .push(" WHERE issue_id = ")
        .push_bind(source);
    push_groupings(&mut events, grouping_ids);
    events.build().execute(&mut *connection).await?;

    let mut groupings = sqlx::QueryBuilder::<Db>::new("UPDATE groupings SET issue_id = ");
    groupings
        .push_bind(destination)
        .push(" WHERE issue_id = ")
        .push_bind(source)
        .push(" AND id IN (");
    let mut list = groupings.separated(", ");
    for grouping_id in grouping_ids {
        list.push_bind(*grouping_id);
    }
    groupings.push(")");
    groupings.build().execute(&mut *connection).await?;

    sqlx::query(
        "UPDATE user_reports SET issue_id = $1 WHERE issue_id = $2 \
         AND event_id IN (SELECT event_id FROM events WHERE issue_id = $1)",
    )
    .bind(destination)
    .bind(source)
    .execute(&mut *connection)
    .await?;
    // Each replay error follows its event; it has no foreign key to the
    // issue to do it for it.
    sqlx::query(
        "UPDATE replay_errors SET issue_id = $1 WHERE issue_id = $2 \
         AND event_id IN (SELECT id FROM events WHERE issue_id = $1)",
    )
    .bind(destination)
    .bind(source)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// The new issue's environments, and the source's, less what moved; an
/// environment the source has no event left in goes.
///
/// Plans (PostgreSQL, production): the first release an `Incremental Sort`
/// over `idx_events_issue_ingested` (`EXPLAIN (ANALYZE, BUFFERS)`, 12
/// buffers); the source's row an index scan of `issue_environments_pkey`
/// (`EXPLAIN`, not run).
async fn split_environments(
    connection: &mut Connection,
    project_id: i32,
    source: Uuid,
    destination: Uuid,
    shares: &[EnvironmentShare],
) -> AppResult<()> {
    for share in shares {
        let first_release: String = sqlx::query_scalar(
            "SELECT release FROM events WHERE issue_id = $1 AND environment = $2 \
             ORDER BY ingested_at ASC, id ASC LIMIT 1",
        )
        .bind(destination)
        .bind(&share.environment)
        .fetch_one(&mut *connection)
        .await?;
        let event_count = i32::try_from(share.event_count).unwrap_or(i32::MAX);
        sqlx::query(
            "INSERT INTO issue_environments \
             (issue_id, project_id, environment, first_seen, last_seen, first_release, event_count) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(destination)
        .bind(project_id)
        .bind(&share.environment)
        .bind(share.first_seen)
        .bind(share.last_seen)
        .bind(&first_release)
        .bind(event_count)
        .execute(&mut *connection)
        .await?;
        sqlx::query(
            "UPDATE issue_environments SET event_count = event_count - $1 \
             WHERE issue_id = $2 AND environment = $3",
        )
        .bind(event_count)
        .bind(source)
        .bind(&share.environment)
        .execute(&mut *connection)
        .await?;
    }
    sqlx::query("DELETE FROM issue_environments WHERE issue_id = $1 AND event_count <= 0")
        .bind(source)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// The source's counts less what moved, and its first and last seen from
/// the events it keeps (unchanged when retention left it none).
///
/// Plan (PostgreSQL `EXPLAIN (ANALYZE, BUFFERS)`, production): the aggregate
/// over an index scan of `idx_events_issue_ingested`; 3 buffers.
async fn shrink_source(connection: &mut Connection, source: &Issue, moved: i32) -> AppResult<()> {
    let (first_seen, last_seen): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT MIN(timestamp), MAX(timestamp) FROM events WHERE issue_id = $1")
            .bind(source.id)
            .fetch_one(&mut *connection)
            .await?;
    sqlx::query(
        "UPDATE issues SET digested_event_count = $1, stored_event_count = $2, \
         first_seen = $3, last_seen = $4 WHERE id = $5",
    )
    .bind((source.digested_event_count - moved).max(0))
    .bind((source.stored_event_count - moved).max(0))
    .bind(first_seen.unwrap_or(source.first_seen))
    .bind(last_seen.unwrap_or(source.last_seen))
    .bind(source.id)
    .execute(&mut *connection)
    .await?;
    Ok(())
}
