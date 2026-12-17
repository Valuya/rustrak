---
"@rustrak/server": minor
---

Merge issues, as Sentry does: ticking several issues of a project and choosing Merge folds them into the one with the most events. It takes their events, their grouping keys (so their next events land in it), their counts, environments, followers and GitHub links, and its activity says how many were merged; the others are deleted. `POST /api/projects/{project_id}/issues/merge` takes `{ "ids": [...] }`, and the Sentry-compatible `PUT /api/0/projects/{org}/{project}/issues/?id=..&id=..` takes `{ "merge": 1 }`.
