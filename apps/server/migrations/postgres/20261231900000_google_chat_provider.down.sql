-- Restore the four-value provider_type CHECK.
--
-- google_chat rows cannot satisfy the old constraint, and a rolled-back build
-- has no dispatcher for them, so they are deleted (child rows follow:
-- alert_rule_channels and plugin_integrations cascade, alert_history is set
-- to NULL).
DELETE FROM alert_integrations WHERE provider_type = 'google_chat';

ALTER TABLE alert_integrations
    DROP CONSTRAINT IF EXISTS alert_integrations_provider_type_check;

ALTER TABLE alert_integrations
    ADD CONSTRAINT alert_integrations_provider_type_check
    CHECK (provider_type IN ('slack', 'email', 'webhook', 'custom_webhook'));
