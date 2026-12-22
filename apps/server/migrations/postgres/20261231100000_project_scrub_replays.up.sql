-- Relay's recording scrubber: session replay recordings are stored with
-- card numbers, private keys, passwords in URLs, bearer tokens and values
-- under secret-looking keys filtered. On by default, as Sentry's data
-- scrubber is.
ALTER TABLE projects ADD COLUMN scrub_replays BOOLEAN NOT NULL DEFAULT TRUE;
