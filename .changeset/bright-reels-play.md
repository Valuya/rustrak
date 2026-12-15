---
"@rustrak/server": minor
---

Session Replay for the browser: the Sentry SDK's `replayIntegration` recordings are stored per project, compressed with zstd, and played back in the dashboard with rrweb-player. Replays are listed under **Replays**, linked to the errors they saw and shown on those events' pages. They follow the project's event retention, its IP address setting and a new `replays` permission, and can be turned off per project.
