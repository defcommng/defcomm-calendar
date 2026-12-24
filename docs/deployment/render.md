# Render free-tier QA deployment

## Purpose and boundaries

Use Render Free to verify that the Rust API, Next.js application and PostgreSQL work together on a hosted platform before paying for or moving to a VPS. This environment is for short-lived QA and integration testing only. It is not a production or customer-data environment. The Identity URL is the shared DefComm account service, so registrations and sign-ins use real DefComm accounts; use dedicated test accounts and synthetic events. `MEETING_CREATION_ENABLED` is false by default so ordinary QA does not create real meetings or consume account entitlements.

Current Render Free limitations:

- Free web services spin down after 15 minutes without inbound traffic and typically take about a minute to start again.
- Free web services have an ephemeral filesystem; local files are lost across restarts, redeploys and spin-down.
- Free web services do not support persistent disks, SSH/shell access, one-off jobs, private inbound network traffic or scaling beyond one instance.
- Free Postgres is limited to 1 GB, expires 30 days after creation, and has no backups or managed connection pooling.
- Free background workers and cron jobs are not available. The test API therefore runs the webhook worker in-process when `RUN_WEBHOOK_WORKER=true`; that worker pauses whenever the free API service is asleep.
- A workspace receives 750 free instance hours per calendar month, shared across its free web services. Two services kept awake continuously would exceed that allowance.

See the current [Render free-instance documentation](https://render.com/docs/free), [service types](https://render.com/docs/service-types) and [persistent-disk documentation](https://render.com/docs/disks) before creating resources; plan limits can change.

## Before creating the Blueprint

1. Push the repository to GitHub.
2. Run `./dc bootstrap` on a machine with access to npm and crates.io, then commit `pnpm-lock.yaml` and `services/calendar-api/Cargo.lock`.
3. Ensure the source repository does not contain `.env` or other secrets.
4. Generate independent deployment secrets. For example:

   ```bash
   openssl rand -hex 32       # SESSION_ENCRYPTION_KEY
   openssl rand -base64 32    # WEBHOOK_ENCRYPTION_KEY (32 decoded bytes)
   ```

   Use a different value for each environment. Do not reuse the local `.env` secrets.

## Create the Render resources

1. Create/sign in to a Render account and connect the GitHub repository.
2. In the Render dashboard choose **New → Blueprint** and select this repository. Render reads the root `render.yaml`.
3. Review the three resources: `defcomm-calendar-api`, `defcomm-calendar-web`, and `defcomm-calendar-db`. Keep both web services on the Free plan and the database on the Free plan for this temporary QA only.
4. Apply the Blueprint. The API build uses `services/calendar-api/Dockerfile`; the web service installs and builds the Next.js workspace from the repository root.
5. Wait for the first API and web deployments to complete. Copy the exact public URLs Render assigns to both services.

## Configure environment variables

In the **API service → Environment**, set:

| Variable | Value |
|---|---|
| `SESSION_ENCRYPTION_KEY` | A newly generated random 32-byte-or-longer secret |
| `WEBHOOK_ENCRYPTION_KEY` | A separate base64-encoded 32-byte key |
| `WEB_ORIGIN` | Exact HTTPS origin of the Render web service, without a trailing slash |
| `COOKIE_SECURE` | `true` |
| `COOKIE_SAME_SITE` | `lax` (the Render web and API hosts are different origins but share the `onrender.com` site) |
| `COOKIE_DOMAIN` | Leave empty (host-only API cookies) |
| `RUN_WEBHOOK_WORKER` | `true` for temporary QA only |
| `CALENDAR_WEB_BASE_URL` | Exact HTTPS URL of the Render web service, without a trailing slash |
| `RESEND_API_KEY` | Resend sending-only API key restricted to the verified sender domain |
| `RESEND_WEBHOOK_SECRET` | Optional `whsec_...` value after you create the Resend delivery webhook |
| `MAIL_ENABLED` | `true` only after the API key and verified sender are configured |
| `MEETING_CREATION_ENABLED` | Keep `false` for ordinary Render QA; enable only when you intentionally want test events to create real rooms and consume the DefComm Meeting account's entitlement |
| `DB_POOL_MAX` | `12` |

`DATABASE_URL` is populated from the Render Postgres resource by the Blueprint. Keep it private.

In the **Web service → Environment**, set:

| Variable | Value |
|---|---|
| `NEXT_PUBLIC_API_URL` | Exact HTTPS URL of the API service, with no trailing slash |

Save the changes and redeploy both services. Then create a Resend webhook at `https://<your-render-api-host>/v1/webhooks/resend`, subscribe to the email delivery events listed in [email operations](email.md), and set its `whsec_...` signing secret as `RESEND_WEBHOOK_SECRET` on the API service. Redeploy the API after adding the webhook secret. The API applies migrations `001_initial.sql` and `0002` through `0006` at startup under a PostgreSQL advisory lock. Migration `0006` adds pending calendar sharing invitations and attendee responses. The API allows browser requests only from `WEB_ORIGIN`, so this must exactly match the web service's origin. The default Render hostnames are different origins but same-site subdomains of `onrender.com`, so `SameSite=Lax` works with credentialed CORS requests and host-only API cookies. The VPS web and API hostnames are also same-site subdomains, so it uses `SameSite=Lax` too. If you later place the web app and API on genuinely different registrable domains, revisit cookie policy and CSRF protection rather than changing this setting blindly. Do not put the database URL, DefComm bearer, Resend API key, session encryption key or webhook encryption key in the web service.

## Smoke test

Use synthetic accounts and non-sensitive sample data. Confirm:

1. `https://<api-host>/health` returns HTTP 200.
2. The web service opens and can register a test user.
3. Login, session refresh, page reload and logout work; after logout, a protected API request is unauthorized.
4. Create/read/update/delete a calendar and event; verify an event with an end time before its start time is rejected.
5. Create and revoke an API key; confirm revoked keys stop working.
6. Register a webhook pointing to a public HTTPS test receiver and confirm delivery signing, retries and delivery status while the API is awake.
7. Keep `MEETING_CREATION_ENABLED=false` for ordinary QA. Only enable it for an explicitly approved integration test, create a test event with a meeting link, verify the room appears in the organizer's DefComm Meeting account, and remove the test room/event afterward.
8. Check Render logs for migration, API and worker errors.

Do not expect reliable background webhook processing while the service is idle or asleep. The worker runs inside the API process only to make temporary testing possible on Free. The VPS deployment runs it separately.

## Connect the GitHub deployment workflow

After the Blueprint services exist, create a deploy hook for each web service from its Render **Settings → Deploy Hook** section. Add these GitHub repository secrets:

- `RENDER_API_DEPLOY_HOOK_URL`
- `RENDER_WEB_DEPLOY_HOOK_URL`

The GitHub Actions workflow runs the full validation suite before calling either hook on a push to `main`. If a hook secret is not configured, that service's deploy is skipped with a workflow notice.

## Leaving Render QA

Free Render Postgres expires 30 days after creation and does not provide backups. Export any data you intentionally need before expiry, or upgrade the database before the expiration window. Do not use the free database as the only copy of production data. Once the smoke test passes, use the same source revision to deploy to the VPS following [VPS deployment](vps.md).
