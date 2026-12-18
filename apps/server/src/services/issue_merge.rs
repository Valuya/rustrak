//! Merging issues, as Sentry's `handle_merge`
//! (`api/helpers/group_index/update.py`, `tasks/merge.py`): the issues
//! fold into one, the primary, which takes their events, their grouping
//! keys (so their next events land in it), their counts and the places they
//! were seen; the others are deleted.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use crate::db::{Db, DbPool};

type Connection = <Db as sqlx::Database>::Connection;
use crate::digest::processors::ErrorProcessor;
use crate::error::{AppError, AppResult};
use crate::models::Issue;
use crate::services::IssueSocialService;

/// The activity a merge leaves on the primary (`ActivityType.MERGE`).
pub const ACTIVITY_MERGE: &str = "merge";

/// The only category Sentry merges: errors. Feedback, performance and
/// uptime issues are grouped by rules of their own.
const MERGEABLE_CATEGORY: &str = "error";

/// What a merge did: the issue the others went into, and those others.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct MergeOutcome {
    pub parent: Uuid,
    pub children: Vec<Uuid>,
}

/// One merged issue as the activity remembers it, since the issue itself is
/// gone: what the dashboard shows in "merged N issues".
#[derive(Debug, Serialize)]
struct MergedIssue {
    id: Uuid,
    #[serde(rename = "shortId")]
    short_id: String,
    title: String,
    count: i32,
}

#[derive(Debug, Serialize)]
struct MergeActivity {
    issues: Vec<MergedIssue>,
}

pub struct IssueMergeService;

impl IssueMergeService {
    /// The ids of the issues of `project_id` among Sentry's numeric ids,
    /// with those numeric ids; an id of another project names none.
    pub async fn by_numeric_ids(
        pool: &DbPool,
        project_id: i32,
        numeric_ids: &[i64],
    ) -> AppResult<Vec<(Uuid, i64)>> {
        if numeric_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut select =
            sqlx::QueryBuilder::<Db>::new("SELECT id, numeric_id FROM issues WHERE project_id = ");
        select.push_bind(project_id).push(" AND numeric_id IN (");
        let mut list = select.separated(", ");
        for numeric_id in numeric_ids {
            list.push_bind(*numeric_id);
        }
        select.push(")");
        Ok(select
            .build_query_as::<(Uuid, i64)>()
            .fetch_all(pool)
            .await?)
    }
    /// Merges the issues `ids` of `project_id` into the one with the most
    /// events (the oldest on a tie), as Sentry picks its primary.
    ///
    /// Refused with a 400 when fewer than two of them are in the project, or
    /// when one is not an error issue. Ids of another project are left out,
    /// as every bulk action here does.
    pub async fn merge(
        pool: &DbPool,
        errors: &ErrorProcessor,
        project_id: i32,
        project_slug: &str,
        ids: &[Uuid],
        user_id: Option<i32>,
    ) -> AppResult<MergeOutcome> {
        let wanted: Vec<Uuid> = {
            let mut seen = HashSet::new();
            ids.iter().copied().filter(|id| seen.insert(*id)).collect()
        };
        // A digest batch never folds an event into an issue this merge is
        // about to delete: on SQLite the merge takes the digests' turn at
        // the one writer; on PostgreSQL its `FOR UPDATE` waits for, and
        // holds off, the batch's `FOR NO KEY UPDATE` on the same issues.
        #[cfg(feature = "sqlite")]
        let _turn = errors.write_turn().await;
        #[cfg(not(feature = "sqlite"))]
        let _ = errors;
        let mut tx = crate::db::begin_write(pool).await?;
        let issues = lock_issues(&mut tx, project_id, &wanted).await?;
        if issues.len() < 2 {
            return Err(AppError::Validation(
                "Only a single issue matched: merging needs at least two".to_string(),
            ));
        }
        if issues
            .iter()
            .any(|issue| issue.issue_category != MERGEABLE_CATEGORY)
        {
            return Err(AppError::Validation(
                "Only error issues can be merged".to_string(),
            ));
        }

        let primary = primary_of(&issues);
        let children: Vec<&Issue> = issues
            .iter()
            .filter(|issue| issue.id != primary.id)
            .collect();
        let merged = merged_state(&issues);

        for child in &children {
            move_child(&mut tx, primary.id, child.id).await?;
        }

        sqlx::query(
            "UPDATE issues SET first_seen = $1, last_seen = $2, \
             digested_event_count = $3, stored_event_count = $4, \
             first_release = $5, last_release = $6 \
             WHERE id = $7",
        )
        .bind(merged.first_seen)
        .bind(merged.last_seen)
        .bind(merged.digested_event_count)
        .bind(merged.stored_event_count)
        .bind(&merged.first_release)
        .bind(&merged.last_release)
        .bind(primary.id)
        .execute(&mut *tx)
        .await?;

        // Their events and keys are the primary's now: deleting the
        // children cascades over what is left of them (activity, snoozes,
        // resolutions, forecasts) and touches no count.
        for child in &children {
            sqlx::query("DELETE FROM issues WHERE id = $1")
                .bind(child.id)
                .execute(&mut *tx)
                .await?;
        }

        let activity = MergeActivity {
            issues: children
                .iter()
                .map(|child| MergedIssue {
                    id: child.id,
                    short_id: child.short_id(project_slug),
                    title: child.title(),
                    count: child.digested_event_count,
                })
                .collect(),
        };
        IssueSocialService::add_activity_on(
            &mut tx,
            primary.id,
            user_id,
            ACTIVITY_MERGE,
            &serde_json::to_string(&activity)
                .map_err(|error| AppError::Internal(error.to_string()))?,
        )
        .await?;

        tx.commit().await?;
        Ok(MergeOutcome {
            parent: primary.id,
            children: children.iter().map(|child| child.id).collect(),
        })
    }
}

/// The issues of `project_id` among `ids`, locked for the merge on
/// PostgreSQL (in id order, as the digest locks them); SQLite's write
/// transaction already holds the only write lock.
///
/// Plan (PostgreSQL `EXPLAIN`): `LockRows` over an index scan of
/// `idx_issues_project_first_seen` on `project_id`, the ids filtered there.
async fn lock_issues(
    connection: &mut Connection,
    project_id: i32,
    ids: &[Uuid],
) -> AppResult<Vec<Issue>> {
    let mut select = sqlx::QueryBuilder::<Db>::new("SELECT * FROM issues WHERE project_id = ");
    select.push_bind(project_id).push(" AND id IN (");
    let mut list = select.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    select.push(") ORDER BY id");
    #[cfg(feature = "postgres")]
    select.push(" FOR UPDATE");
    Ok(select
        .build_query_as::<Issue>()
        .fetch_all(&mut *connection)
        .await?)
}

/// The issue the others merge into: the most events, then the oldest
/// (Sentry sorts by `times_seen`, then `id`).
fn primary_of(issues: &[Issue]) -> &Issue {
    issues
        .iter()
        .max_by(|left, right| {
            left.digested_event_count
                .cmp(&right.digested_event_count)
                .then_with(|| right.first_seen.cmp(&left.first_seen))
                .then_with(|| right.numeric_id.cmp(&left.numeric_id))
        })
        .expect("at least two issues")
}

/// The primary's columns once the others are in it.
struct MergedState {
    first_seen: DateTime<Utc>,
    last_seen: DateTime<Utc>,
    digested_event_count: i32,
    stored_event_count: i32,
    first_release: String,
    last_release: String,
}

fn merged_state(issues: &[Issue]) -> MergedState {
    let earliest = issues
        .iter()
        .min_by_key(|issue| issue.first_seen)
        .expect("at least two issues");
    let latest = issues
        .iter()
        .max_by_key(|issue| issue.last_seen)
        .expect("at least two issues");
    // The release of the first and the last event seen; an issue that saw
    // none keeps the next one's.
    let first_release = std::iter::once(earliest)
        .chain(issues.iter())
        .map(|issue| issue.first_release.as_str())
        .find(|release| !release.is_empty())
        .unwrap_or_default()
        .to_string();
    let last_release = std::iter::once(latest)
        .chain(issues.iter())
        .map(|issue| issue.last_release.as_str())
        .find(|release| !release.is_empty())
        .unwrap_or_default()
        .to_string();
    MergedState {
        first_seen: earliest.first_seen,
        last_seen: latest.last_seen,
        digested_event_count: issues.iter().map(|issue| issue.digested_event_count).sum(),
        stored_event_count: issues.iter().map(|issue| issue.stored_event_count).sum(),
        first_release,
        last_release,
    }
}

/// Moves what `child` owns that outlives it over to `primary`.
///
/// Plans (PostgreSQL `EXPLAIN`): every statement finds the child's rows by
/// an index that leads with its id, so a merge costs what the merged issues
/// hold, never a scan of the project: `idx_groupings_issue`,
/// `idx_events_issue_ingested`, `idx_alert_history_issue`, `idx_replay_errors_issue`,
/// `idx_user_reports_issue`, `idx_user_reports_feedback`, and the primary keys
/// or unique keys of `issue_environments`, `issue_subscriptions`,
/// `issue_bookmarks` and `issue_external_links` (an anti join on the last).
async fn move_child(connection: &mut Connection, primary: Uuid, child: Uuid) -> AppResult<()> {
    // The keys: the next event with one of them digests into the primary.
    // The events keep their grouping, which an unmerge splits them by.
    for statement in [
        "UPDATE groupings SET issue_id = $1 WHERE issue_id = $2",
        "UPDATE events SET issue_id = $1 WHERE issue_id = $2",
        "UPDATE alert_history SET issue_id = $1 WHERE issue_id = $2",
        // No foreign key: left alone, the replays of the child's events
        // would point at an issue that is gone.
        "UPDATE replay_errors SET issue_id = $1 WHERE issue_id = $2",
    ] {
        sqlx::query(statement)
            .bind(primary)
            .bind(child)
            .execute(&mut *connection)
            .await?;
    }
    sqlx::query("UPDATE user_reports SET issue_id = $1 WHERE issue_id = $2")
        .bind(primary)
        .bind(child)
        .execute(&mut *connection)
        .await?;
    sqlx::query("UPDATE user_reports SET feedback_issue_id = $1 WHERE feedback_issue_id = $2")
        .bind(primary)
        .bind(child)
        .execute(&mut *connection)
        .await?;

    // Where it was seen: added to the primary's row of each environment.
    sqlx::query(
        "INSERT INTO issue_environments \
             (issue_id, project_id, environment, first_seen, last_seen, event_count, first_release) \
         SELECT $1, project_id, environment, first_seen, last_seen, event_count, first_release \
         FROM issue_environments WHERE issue_id = $2 \
         ON CONFLICT (issue_id, environment) DO UPDATE SET \
             first_release = CASE WHEN excluded.first_seen < issue_environments.first_seen \
                 THEN excluded.first_release ELSE issue_environments.first_release END, \
             first_seen = CASE WHEN excluded.first_seen < issue_environments.first_seen \
                 THEN excluded.first_seen ELSE issue_environments.first_seen END, \
             last_seen = CASE WHEN excluded.last_seen > issue_environments.last_seen \
                 THEN excluded.last_seen ELSE issue_environments.last_seen END, \
             event_count = issue_environments.event_count + excluded.event_count",
    )
    .bind(primary)
    .bind(child)
    .execute(&mut *connection)
    .await?;

    // Who followed it keeps following, and its links to GitHub stay listed.
    sqlx::query(
        "INSERT INTO issue_subscriptions (issue_id, user_id, reason, created_at) \
         SELECT $1, user_id, reason, created_at FROM issue_subscriptions WHERE issue_id = $2 \
         ON CONFLICT (issue_id, user_id) DO NOTHING",
    )
    .bind(primary)
    .bind(child)
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "INSERT INTO issue_bookmarks (issue_id, user_id, created_at) \
         SELECT $1, user_id, created_at FROM issue_bookmarks WHERE issue_id = $2 \
         ON CONFLICT (issue_id, user_id) DO NOTHING",
    )
    .bind(primary)
    .bind(child)
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "UPDATE issue_external_links SET issue_id = $1 WHERE issue_id = $2 \
         AND NOT EXISTS (SELECT 1 FROM issue_external_links kept \
             WHERE kept.issue_id = $1 \
             AND kept.repo_full_name = issue_external_links.repo_full_name \
             AND kept.number = issue_external_links.number)",
    )
    .bind(primary)
    .bind(child)
    .execute(&mut *connection)
    .await?;
    Ok(())
}
