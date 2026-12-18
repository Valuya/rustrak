---
"@rustrak/server": minor
---

Unmerge, as Sentry's: an issue's grouping hashes can be moved to a new issue, with their events, counts and environments, from the issue's rail or through `POST /api/projects/{project_id}/issues/{issue_id}/unmerge` and the Sentry-compatible `DELETE /api/0/issues/{issue_id}/hashes/?id=...`. Their next events land in the new issue.
