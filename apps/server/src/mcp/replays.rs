use actix_web::web;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{tool, tool_router};
use serde::Deserialize;
use uuid::Uuid;

use super::{InProject, RustrakMcp, reply};
use crate::routes::replays;

#[derive(Deserialize, JsonSchema)]
pub struct ReplayArgs {
    /// Project ID
    project_id: i32,
    /// Replay ID
    replay_id: Uuid,
}

#[tool_router(router = replay_tools, vis = "pub(super)")]
impl RustrakMcp {
    #[tool(
        description = "List the session replays of a Rustrak project, newest first or sorted by duration or error count, with offset pagination. Each replay has its start and end, segment count, stored size, the URLs it visited, its user, browser, OS, release, environment and the ids of the errors the SDK saw during it. Filter by environment, release, a window like 24h, replays with errors, text in a visited URL, or a user's id, email, name or IP.",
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
        description = "Get one session replay: its metadata, the list of its recording segments, and the error events stored from it (with their issue ids), to see what the user was doing when an error happened. The recordings themselves are rrweb events, played back in the dashboard.",
        annotations(read_only_hint = true)
    )]
    async fn get_replay(&self, Parameters(a): Parameters<ReplayArgs>) -> CallToolResult {
        reply(replays::get_replay(
            self.pool(),
            web::Path::from((a.project_id, a.replay_id)),
            self.actor(),
        ))
        .await
    }
}
