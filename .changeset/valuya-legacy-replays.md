---
"@rustrak/server": patch
---

Valuya fork: a database that recorded session replays with the fork's own replay support (before upstream's, in 0.40.0) starts on this version. Its replays are moved aside before the migrations, whose versions upstream reused, then imported through upstream's ingest into `/data/replays`, with the errors each one caught. The Google Chat migration moves from `20261231000000`, which upstream 0.40.1 took, to `20261231900000`.
