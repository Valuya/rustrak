-- A mobile replay's segment (`replay_video`): its recording, as for the
-- web, and the screen as a video (mp4, h264), kept as sent beside it.
-- NULL for a web segment.
ALTER TABLE replay_segments ADD COLUMN video BYTEA;
ALTER TABLE replay_segments ADD COLUMN video_size BIGINT;
