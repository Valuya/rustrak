---
"@rustrak/server": minor
"docs": patch
---

Session replays have their own retention window, `replays_days`, by default and per project, instead of following the errors' window. A cleanup can include or leave out replays, its counts name them, and the Storage page shows what replays hold, their age and what the next cleanup frees. Charts gain a seventh categorical colour for them.
