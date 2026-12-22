-- Valuya fork: was 20261231000000 until upstream v0.40.2 gave that version
-- to its own uptime migration. Same SQL, which can run again on a database
-- that applied it (it rebuilds the table, as it did the first time).
--
-- SQLite migration: Google Chat provider type
--
-- Equivalent of the Postgres migration. SQLite cannot alter a CHECK
-- constraint in place, so the table is rebuilt the way
-- 20260831000000_custom_webhook_provider rebuilt it. The children's
-- references (alert_rule_channels and plugin_integrations cascade,
-- alert_history is set to NULL) are parked first so the DROP cascades over
-- nothing, then restored, all inside the migration's transaction.

CREATE TABLE alert_integrations_new (
    id                   INTEGER PRIMARY KEY AUTOINCREMENT,
    name                 TEXT NOT NULL UNIQUE,
    provider_type        TEXT NOT NULL CHECK (provider_type IN ('slack', 'email', 'webhook', 'custom_webhook', 'google_chat')),
    credentials          TEXT NOT NULL DEFAULT '{}',
    is_enabled           INTEGER NOT NULL DEFAULT 1,
    failure_count        INTEGER NOT NULL DEFAULT 0,
    last_failure_at      TEXT,
    last_failure_message TEXT,
    last_success_at      TEXT,
    created_at           TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at           TEXT NOT NULL DEFAULT (datetime('now'))
);

INSERT INTO alert_integrations_new (
    id, name, provider_type, credentials,
    is_enabled, failure_count, last_failure_at, last_failure_message, last_success_at,
    created_at, updated_at
)
SELECT
    id, name, provider_type, credentials,
    is_enabled, failure_count, last_failure_at, last_failure_message, last_success_at,
    created_at, updated_at
FROM alert_integrations;

-- Park child references (tables without FK clauses, so they keep whatever
-- they held regardless of enforcement).
CREATE TABLE arc_references_backup AS
    SELECT alert_rule_id, integration_id, routing_override FROM alert_rule_channels;
CREATE TABLE ah_references_backup AS
    SELECT id, integration_id FROM alert_history;
CREATE TABLE pi_references_backup AS
    SELECT plugin_id, integration_id FROM plugin_integrations;

DELETE FROM alert_rule_channels;
UPDATE alert_history SET integration_id = NULL;
DELETE FROM plugin_integrations;

-- Safe now: nothing references the parent being dropped.
DROP TABLE alert_integrations;
ALTER TABLE alert_integrations_new RENAME TO alert_integrations;

-- Restore the index dropped with the old table.
CREATE INDEX idx_alert_integrations_enabled ON alert_integrations (is_enabled) WHERE is_enabled = 1;

-- Put the references back against the rebuilt parent.
INSERT INTO alert_rule_channels (alert_rule_id, integration_id, routing_override)
    SELECT alert_rule_id, integration_id, routing_override FROM arc_references_backup;
UPDATE alert_history
SET integration_id = (
    SELECT b.integration_id FROM ah_references_backup b WHERE b.id = alert_history.id
);
INSERT INTO plugin_integrations (plugin_id, integration_id)
    SELECT plugin_id, integration_id FROM pi_references_backup;

DROP TABLE arc_references_backup;
DROP TABLE ah_references_backup;
DROP TABLE pi_references_backup;
