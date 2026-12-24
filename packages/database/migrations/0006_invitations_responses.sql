-- Invitations and attendee self-service. Existing event attendee records are
-- linked to DefComm identities by exact normalized email after profile verification.
ALTER TABLE event_attendees ADD COLUMN IF NOT EXISTS responded_at TIMESTAMPTZ;
CREATE INDEX IF NOT EXISTS event_attendees_user_response_idx ON event_attendees(user_id,response,event_id);

CREATE TABLE IF NOT EXISTS calendar_invitations (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  calendar_id UUID NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
  invited_by UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  email TEXT NOT NULL,
  role calendar_role NOT NULL DEFAULT 'viewer',
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','accepted','declined','revoked','expired')),
  expires_at TIMESTAMPTZ NOT NULL DEFAULT (now() + interval '30 days'),
  accepted_by UUID REFERENCES users(id) ON DELETE SET NULL,
  accepted_at TIMESTAMPTZ,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  UNIQUE(calendar_id,email)
);
CREATE INDEX IF NOT EXISTS calendar_invitations_email_pending_idx ON calendar_invitations(lower(email),expires_at) WHERE status='pending';

ALTER TABLE email_outbox DROP CONSTRAINT IF EXISTS email_outbox_template_key_check;
ALTER TABLE email_outbox ADD CONSTRAINT email_outbox_template_key_check
  CHECK (template_key IN ('event_invitation','event_updated','event_cancelled','calendar_invitation','email_test'));
