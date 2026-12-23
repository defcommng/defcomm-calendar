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
- Rotate database, JWT and webhook-encryption credentials if they may have been included in a source archive, shared logs or commits.
- Rotating the JWT signing secret invalidates all active access JWTs; users must sign in/refresh with a valid refresh token or re-authenticate depending on session state.
- The webhook encryption key protects stored webhook secrets. Do not rotate it without a planned re-encryption process for existing `webhook_endpoints` rows; otherwise existing webhook secrets cannot be decrypted for delivery.
- Restrict SSH and Docker access; keep GitHub deployment keys and Render deploy hooks in the secret store.

## Incident response

1. Remove public access or disable the affected integration if there is active abuse.
2. Preserve application/database logs and record the affected release.
3. Revoke compromised API keys and sessions where applicable.
4. Rotate affected credentials using a migration plan; do not blindly replace the webhook encryption key while encrypted endpoint records still exist.
5. Restore from a verified backup only after identifying the desired recovery point.
6. Deploy a patched release and verify health, tenant isolation, authentication and webhook delivery.

## Known operational gaps

The platform still needs a production-grade distributed API rate limiter, external monitoring/alerting, automated off-site backup scheduling, full disaster-recovery exercises and load testing. The current calendar feature set also does not implement recurrence expansion, conflict-safe public bookings, invitations/reminders, OAuth delegation or third-party calendar synchronization. Do not treat those gaps as covered by the deployment automation.
