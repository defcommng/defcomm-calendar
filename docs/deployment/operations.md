# Operations, backup and recovery

## Health and logs

- API liveness/readiness endpoint: `/health` (performs a database check).
- Docker service status: `./dc status`.
- Follow production service logs on the VPS: `./dc logs:prod calendar-api`, `./dc logs:prod webhook-worker`, `./dc logs:prod web`, or `./dc logs:prod caddy`.
- Follow local service logs during development: `./dc logs calendar-api` or `./dc logs web`.

Alert on repeated API health-check failures, container restarts, database connection errors, disk usage, backup age and webhook deliveries stuck in retry/dead states. The repository does not yet include a hosted metrics/alerting stack; configure monitoring appropriate to the deployment.

## Database migrations

The API executes the versioned SQLx migration set at startup. SQLx tracks completed versions in `_sqlx_migrations` and serializes concurrent migration attempts. Create a new sequential migration for every schema change. Test migrations against a copy of production data before release; avoid destructive changes in the same release that removes old application code.

## Backups

`./dc backup` writes a compressed SQL dump under `backups/`. Schedule encrypted off-host copies (for example, a daily job to object storage with retention and restricted credentials). Check that a recent backup exists before releases with schema changes.

A backup is only useful when it can be restored. Regularly restore into an isolated PostgreSQL instance, verify tables and application behavior, and record the recovery point and duration. Do not treat the Render Free Postgres instance as backed up.

## Credential handling

- Keep `.env` mode `0600` and outside Git.
- Rotate database, Resend API, webhook-encryption and session-encryption credentials if they may have been included in a source archive, shared logs or commits. Revoke any exposed DefComm Identity bearer through the DefComm account service.
- Calendar does not issue human-account JWTs or maintain a refresh-token authority. Browser sessions are short-lived authenticated-encrypted HttpOnly cookies containing the DefComm bearer; Calendar does not persist passwords, bearer tokens, or browser-session rows in PostgreSQL. DefComm logout/token revocation invalidates the upstream credential.
- `WEBHOOK_ENCRYPTION_KEY` protects customer-registered webhook secrets. Do not rotate it without re-encrypting existing `webhook_endpoints` rows.
- `SESSION_ENCRYPTION_KEY` protects the encrypted browser-session cookie. Rotating it immediately invalidates existing Calendar browser cookies; users must sign in again.
- `RESEND_WEBHOOK_SECRET` verifies incoming delivery callbacks. Rotate it in Resend and Calendar in a coordinated window. `RESEND_API_KEY` should be a sending-only key restricted to the verified sender domain.
- Restrict SSH and Docker access; keep GitHub deployment keys and Render deploy hooks in the secret store.

## Incident response

1. Remove public access or disable the affected integration if there is active abuse.
2. Preserve application/database logs and record the affected release.
3. Revoke compromised API keys and sessions where applicable.
4. Rotate affected credentials using a migration plan; do not blindly replace the webhook encryption key while encrypted endpoint records still exist.
5. Restore from a verified backup only after identifying the desired recovery point.
6. Deploy a patched release and verify health, tenant isolation, authentication and webhook delivery.

## Known operational gaps

The platform still needs a production-grade distributed API rate limiter, external monitoring/alerting, automated off-site backup scheduling, full disaster-recovery exercises and load testing. The current calendar feature set still needs recurrence expansion, conflict-safe public bookings, scheduled reminders, OAuth delegation and third-party calendar synchronization. Invitations and event update/cancellation emails are implemented through the transactional Resend outbox. Do not treat those gaps as covered by the deployment automation.
