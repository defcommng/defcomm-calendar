-- DefComm Identity is the only authority for human credentials and sessions.
-- Calendar keeps a minimal local profile mapping because calendar records use
-- users.id as a relational owner/organizer/member key. It does not store local
-- passwords, refresh tokens, or a copy of the upstream access token.
--
-- Safe for both existing databases created from the old baseline and fresh
-- databases created from the updated 001_initial.sql.
ALTER TABLE users ADD COLUMN IF NOT EXISTS identity_issuer TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS identity_subject TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS avatar_url TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS identity_role TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS identity_is_admin BOOLEAN NOT NULL DEFAULT false;

CREATE UNIQUE INDEX IF NOT EXISTS users_identity_subject_uidx
  ON users(identity_subject) WHERE identity_subject IS NOT NULL;

ALTER TABLE users DROP COLUMN IF EXISTS password_hash;
ALTER TABLE users DROP COLUMN IF EXISTS email_verified_at;
DROP TABLE IF EXISTS refresh_tokens;
DROP TABLE IF EXISTS identity_login_attempts;
DROP TABLE IF EXISTS identity_sessions;
