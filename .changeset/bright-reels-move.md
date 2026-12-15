---
"@rustrak/server": minor
"docs": patch
---

Mobile Session Replay: the `replay_video` item the Android and iOS SDKs send is stored, its recording scrubbed like a web one and its video kept as sent beside it. `GET /api/projects/{project_id}/replays/{replay_id}/segments/{segment_id}/video` serves a segment's video with byte ranges, and the dashboard plays a mobile replay's segments one after the other.
