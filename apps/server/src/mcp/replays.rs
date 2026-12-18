use actix_web::web;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{InProject, RustrakMcp, reply};
use crate::routes::replays;

/// A project and one of its session replays.
#[derive(Deserialize, JsonSchema)]
pub(super) struct ReplayArgs {
    /// Project ID
    project_id: i32,
    /// The replay's id, a UUID
    replay_id: String,
}

#[tool_router(router = replay_tools, vis = "pub(super)")]
impl RustrakMcp {
    #[tool(
        description = "List the session replays of a Rustrak project, the latest started first unless sorted (by duration, browser, OS, dead clicks, rage clicks or errors), with offset pagination. Each replay has its start and end, duration, segment count, error, dead click and rage click counts, the first URL it recorded, its user, browser, OS, release and environment. Filter by text in a URL it went through, its user or its tags (or its id), by an issue whose errors it recorded, by an element with a dead click, by what it had (errors, dead_clicks, rage_clicks), by browser, OS, environment or release, and by ranges of duration, errors, dead clicks and rage clicks.",
        annotations(read_only_hint = true)
    )]
    async fn list_replays(
        &self,
        Parameters(a): Parameters<InProject<replays::ListReplaysQuery>>,
    ) -> CallToolResult {
        reply(async {
            replays::list_replays(
                self.pool(),
                web::Path::from(a.project_id),
                web::Query(a.rest),
                self.actor(),
            )
            .await
        })
        .await
    }

    #[tool(
        description = "Get one session replay of a Rustrak project: when it started and finished, its duration and segment count, its error, dead click and rage click counts, the first URL it recorded, its user, browser, OS, release and environment. The recording itself (rrweb events) is played back in the dashboard.",
        annotations(read_only_hint = true)
    )]
    async fn get_replay(&self, Parameters(a): Parameters<ReplayArgs>) -> CallToolResult {
        reply(async {
            replays::get_replay(
                self.pool(),
                web::Path::from((a.project_id, a.replay_id)),
                self.actor(),
            )
            .await
        })
        .await
    }

    #[tool(
        description = "List the errors sent while a session replay was recording, oldest first, each with its issue id, type, value and time: to see what the user was doing when an error happened, then open the issue. Needs issues:read on the project too.",
        annotations(read_only_hint = true)
    )]
    async fn list_replay_errors(&self, Parameters(a): Parameters<ReplayArgs>) -> CallToolResult {
        reply(async {
            replays::list_replay_errors(
                self.pool(),
                web::Path::from((a.project_id, a.replay_id)),
                self.actor(),
            )
            .await
        })
        .await
    }
}
