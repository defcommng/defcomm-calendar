-- Distinguish a definitive provider rejection from a request whose outcome is
-- unknown (for example a network timeout after Resend accepted the message).
-- Automatic retries continue using the same idempotency key within the safe
-- provider window; manual retries are blocked when this flag is true.
ALTER TABLE email_outbox
    ADD COLUMN IF NOT EXISTS outcome_uncertain BOOLEAN NOT NULL DEFAULT false;
