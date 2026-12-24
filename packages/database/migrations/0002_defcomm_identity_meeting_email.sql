-- DefComm Identity is the sole human-account authority. Calendar retains only
-- a local UUID for relational joins and maps it to the opaque DefComm user_enid.
ALTER TABLE users ADD COLUMN IF NOT EXISTS identity_issuer TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS identity_subject TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS avatar_url TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS identity_role TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS identity_is_admin BOOLEAN NOT NULL DEFAULT false;
CREATE UNIQUE INDEX IF NOT EXISTS users_identity_subject_uidx
    ON users(identity_subject) WHERE identity_subject IS NOT NULL;

-- One default calendar per account, including concurrent first sign-ins.
CREATE UNIQUE INDEX IF NOT EXISTS calendars_one_default_per_owner_uidx
    ON calendars(owner_id) WHERE is_default=true;

-- Personal rooms are owned by the user's DefComm account; Calendar stores only
-- the returned Meeting Server reference and reconciliation state.
ALTER TABLE calendar_events ADD COLUMN IF NOT EXISTS meeting_room_id UUID;
ALTER TABLE calendar_events ADD COLUMN IF NOT EXISTS meeting_room_code TEXT;
ALTER TABLE calendar_events ADD COLUMN IF NOT EXISTS meeting_status TEXT NOT NULL DEFAULT 'none'
    CHECK (meeting_status IN ('none','provisioning','ready','failed','needs_reconciliation'));
CREATE UNIQUE INDEX IF NOT EXISTS calendar_events_meeting_room_code_uidx
    ON calendar_events(meeting_room_code) WHERE meeting_room_code IS NOT NULL;

DO $$ BEGIN
    CREATE TYPE email_delivery_status AS ENUM ('pending','sending','sent','retrying','dead');
EXCEPTION WHEN duplicate_object THEN NULL; END $$;

-- Transactional email outbox: event changes and email jobs are committed in
-- one transaction. Delivery workers use stable idempotency keys with Resend.
CREATE TABLE IF NOT EXISTS email_outbox (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    event_id UUID REFERENCES calendar_events(id) ON DELETE SET NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    recipient_email TEXT NOT NULL,
    recipient_name TEXT,
    template_key TEXT NOT NULL CHECK (template_key IN ('event_invitation','event_updated','event_cancelled','email_test')),
    payload JSONB NOT NULL,
    status email_delivery_status NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    locked_until TIMESTAMPTZ,
    provider_message_id TEXT,
    last_error TEXT,
    sent_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (length(recipient_email) BETWEEN 3 AND 254),
    CHECK (length(idempotency_key) BETWEEN 1 AND 300)
);
CREATE INDEX IF NOT EXISTS email_outbox_pending_idx
    ON email_outbox(status,next_attempt_at,created_at)
    WHERE status IN ('pending','retrying');
CREATE INDEX IF NOT EXISTS email_outbox_owner_idx
    ON email_outbox(owner_id,created_at DESC);
CREATE INDEX IF NOT EXISTS email_outbox_event_idx
    ON email_outbox(event_id,created_at DESC) WHERE event_id IS NOT NULL;
