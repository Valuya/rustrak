-- Session Replay (#121): the `replay_event` and `replay_recording` items a
-- browser SDK sends with `replayIntegration`. One row per replay, updated by
-- each of its segments, and one row per segment holding its recording.
--
-- The recording is kept in the database, as `event_attachments` keeps its
-- files: deleting a replay, by hand, by retention or with its project,
-- removes its bytes in the same transaction, with no file to clean up.
-- `services::replay::store` is the only code that reads or writes `data`, so
-- a file store (#94) replaces that module and nothing else.
CREATE TABLE replays (
    id UUID PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    -- `session` or `buffer`.
    replay_type VARCHAR(16) NOT NULL,
    started_at TIMESTAMPTZ NOT NULL,
    finished_at TIMESTAMPTZ NOT NULL,
    segment_count INTEGER NOT NULL DEFAULT 0,
    -- The recordings as stored (compressed), summed over the segments.
    size BIGINT NOT NULL DEFAULT 0,
    -- JSON arrays, at most 100 entries each, as Relay keeps them.
    error_ids TEXT NOT NULL DEFAULT '[]',
    trace_ids TEXT NOT NULL DEFAULT '[]',
    urls TEXT NOT NULL DEFAULT '[]',
    platform VARCHAR(64) NOT NULL DEFAULT '',
    release VARCHAR(200) NOT NULL DEFAULT '',
    environment VARCHAR(64) NOT NULL DEFAULT '',
    dist VARCHAR(64) NOT NULL DEFAULT '',
    user_id VARCHAR(128),
    user_email VARCHAR(128),
    user_name VARCHAR(128),
    user_ip VARCHAR(45),
    browser_name VARCHAR(64),
    browser_version VARCHAR(64),
    os_name VARCHAR(64),
    os_version VARCHAR(64),
    device_name VARCHAR(64),
    sdk_name VARCHAR(64) NOT NULL DEFAULT '',
    sdk_version VARCHAR(64) NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX idx_replays_project_started ON replays(project_id, started_at DESC);
-- Retention deletes by the end of a replay, so one still going stays whole.
CREATE INDEX idx_replays_project_finished ON replays(project_id, finished_at);

CREATE TABLE replay_segments (
    replay_id UUID NOT NULL REFERENCES replays(id) ON DELETE CASCADE,
    segment_id INTEGER NOT NULL,
    timestamp TIMESTAMPTZ NOT NULL,
    -- The rrweb JSON's size once inflated, and the stored bytes' size.
    raw_size BIGINT NOT NULL,
    size BIGINT NOT NULL,
    -- `db::payload`'s format byte, then a zstd frame of the rrweb JSON.
    data BYTEA NOT NULL,
    PRIMARY KEY (replay_id, segment_id)
);

-- The replay an error happened in, from its `contexts.replay.replay_id`
-- (or the `sentry.replay.id` tag), kept at digest time so "the replays of
-- this issue" reads no payload.
ALTER TABLE events ADD COLUMN replay_id UUID;
CREATE INDEX idx_events_issue_replay ON events(issue_id, replay_id) WHERE replay_id IS NOT NULL;

-- Already zstd: TOAST compressing it again only costs CPU (#532).
ALTER TABLE replay_segments ALTER COLUMN data SET STORAGE EXTERNAL;
