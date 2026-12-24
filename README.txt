DefComm Calendar Identity integration compile repair

Extract this archive into the repository root and overwrite the included files.
It contains the missing crate modules/state/config wiring and the migration files
required by the Identity-aware routes, Meeting Server integration, and Resend
transactional mailer.

After extraction, run from Git Bash at the repository root:

  ./dc dev

The API startup applies 001_initial.sql followed by migrations 0002 through 0005
under the existing PostgreSQL advisory lock. 0005 removes legacy local-password
and DB-session storage. Do not restore password_hash to the active schema.

The API requires SESSION_ENCRYPTION_KEY (a Base64-encoded 32-byte key). The
repository's ./dc setup command creates this key when it is missing. MAIL_ENABLED
remains false in local development unless Resend is configured.

No Cargo build was run while preparing this patch because Cargo is not installed
in the patching environment. Run `cargo check --manifest-path
services/calendar-api/Cargo.toml` locally after extraction and share any remaining
compiler output if a further source-level issue appears.
