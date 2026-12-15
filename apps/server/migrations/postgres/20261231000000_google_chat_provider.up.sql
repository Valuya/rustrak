-- Migration: Google Chat provider type
--
-- Adds `google_chat`: alerts posted to a Google Chat space through its
-- incoming webhook (see notification/google_chat.rs). Only the provider_type
-- CHECK constraint widens; credentials stay free-form JSONB.

ALTER TABLE alert_integrations
    DROP CONSTRAINT IF EXISTS alert_integrations_provider_type_check;

ALTER TABLE alert_integrations
    ADD CONSTRAINT alert_integrations_provider_type_check
    CHECK (provider_type IN ('slack', 'email', 'webhook', 'custom_webhook', 'google_chat'));
