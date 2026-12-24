-- Delivery state is distinct from outbox job state: `sent` means Resend accepted
-- the API request, while provider_status reflects downstream delivery events.
ALTER TABLE email_outbox ADD COLUMN IF NOT EXISTS provider_status TEXT
    CHECK (provider_status IS NULL OR provider_status IN ('accepted','delivered','delivery_delayed','bounced','complained','failed','suppressed'));
ALTER TABLE email_outbox ADD COLUMN IF NOT EXISTS provider_event_at TIMESTAMPTZ;
ALTER TABLE email_outbox ADD COLUMN IF NOT EXISTS provider_delivered_at TIMESTAMPTZ;
ALTER TABLE email_outbox ADD COLUMN IF NOT EXISTS provider_failure_reason TEXT;
CREATE UNIQUE INDEX IF NOT EXISTS email_outbox_provider_message_id_uidx
    ON email_outbox(provider_message_id) WHERE provider_message_id IS NOT NULL;

-- Svix event IDs are stable across delivery retries. The primary key deduplicates
-- webhook replay while retaining a minimal auditable provider-event record.
CREATE TABLE IF NOT EXISTS resend_webhook_events (
    svix_id TEXT PRIMARY KEY,
    event_type TEXT NOT NULL,
    email_id TEXT,
    occurred_at TIMESTAMPTZ NOT NULL,
    payload JSONB NOT NULL,
    received_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS resend_webhook_events_email_time_idx
    ON resend_webhook_events(email_id,occurred_at DESC) WHERE email_id IS NOT NULL;
