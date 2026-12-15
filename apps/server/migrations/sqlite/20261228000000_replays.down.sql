DROP INDEX IF EXISTS idx_events_issue_replay;
ALTER TABLE events DROP COLUMN replay_id;
DROP TABLE replay_segments;
DROP TABLE replays;
