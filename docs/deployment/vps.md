# Single-VPS production deployment

## Can one server run everything?

Yes. One Ubuntu VPS can host the complete DefComm Calendar runtime as separate Docker containers on the same machine:

- Caddy: public HTTPS entry point and reverse proxy.
- Next.js: web application.
- Rust Calendar API: authentication, calendars, events, availability and API integrations.
- Rust webhook worker: asynchronous webhook delivery.
- PostgreSQL: durable application database on a named Docker volume.

The containers share a private Docker network. Only Caddy publishes public ports 80 and 443; PostgreSQL is not exposed to the internet. The worker is a separate process/container but uses the same Rust binary and repository. The SDK packages are published libraries, not hosted services.

A single VPS is a single failure domain. It is a sensible initial deployment for a small product, but it does not provide host-level high availability. Keep encrypted backups off the VPS and plan a migration to separate managed PostgreSQL/compute if capacity or availability requirements grow.

## Suggested initial host

For a combined web/API/database host where Docker builds also run on the VPS, start with at least 4 vCPU, 8 GB RAM and 60 GB SSD storage. This is a starting point, not a capacity guarantee; monitor CPU, memory, database connections, disk use and build peaks. A smaller host may work for development or a low-traffic test, but compiling Rust and Next.js while PostgreSQL is running can exhaust memory on a very small VPS.

Use Ubuntu 24.04 LTS, a non-root deploy account, Docker Engine and the Docker Compose v2 plugin. Configure a firewall to allow SSH only from trusted addresses where possible, and inbound TCP 80/443 for Caddy. Do not open PostgreSQL port 5432.

## DNS and domains

Create two DNS A records pointing to the VPS public IPv4 address:

- `calendar.example.com` → VPS address (web)
- `api.calendar.example.com` → VPS address (API)

Add AAAA records only when IPv6 is correctly configured on the VPS and firewall. Replace the example hostnames with your real domains.

## Prepare the VPS

1. Create a deploy user and install Node.js 22.16+, Git, Docker Engine and the Docker Compose v2 plugin using the official installation instructions. Node runs the `./dc` control command on the VPS; the Rust and Next.js toolchains are installed inside the Docker build stages, so Cargo and pnpm are not required on the host.
2. Add the deploy user to the `docker` group only if you accept that Docker access is effectively root-equivalent.
3. Clone the repository into a stable path, for example `/opt/defcomm-calendar`.
4. Ensure `pnpm-lock.yaml` and `services/calendar-api/Cargo.lock` are committed. Generate them on a development machine with `./dc lock` if they are missing; do not generate production lockfiles ad hoc on the VPS. The host does not need Cargo or pnpm because the application builds happen inside Docker.
5. Run `./dc setup` once to generate private production `.env` values. Do not copy Render's secrets into production.
6. Edit `.env` and set:

   ```env
   WEB_DOMAIN=calendar.your-domain.ng
   API_DOMAIN=api.calendar.your-domain.ng
   MAIL_ENABLED=true
   RESEND_API_KEY=re_your_sending_only_key
   MAIL_FROM_EMAIL=meetingsdk@defcomm.ng
   MEETING_CREATION_ENABLED=true
   ```

   Keep the generated `POSTGRES_PASSWORD`, `SESSION_ENCRYPTION_KEY` and `WEBHOOK_ENCRYPTION_KEY`. Keep `COOKIE_DOMAIN` empty unless you have deliberately designed and reviewed a shared cookie-domain configuration. Never commit `.env`.

7. Confirm the repository includes both dependency lockfiles and the working tree is on the `main` branch.

## Deploy

After DNS resolves to this VPS and inbound TCP 80/443 are reachable:

```bash
./dc doctor
./dc deploy:vps
```

The command validates the production Compose model, creates a pre-deployment database dump if an existing production database container is running, builds the API/web images, applies pending SQLx migrations through the API startup, and brings up Caddy, API, worker, web and PostgreSQL. Caddy automatically obtains and renews HTTPS certificates.

Open `https://calendar.your-domain.ng` and check `https://api.calendar.your-domain.ng/health`. The deploy control command automatically sets `CALENDAR_WEB_BASE_URL` and `WEB_ORIGIN` to the configured web domain so email links never point back to localhost.

Create a Resend webhook at `https://api.calendar.your-domain.ng/v1/webhooks/resend`, select the delivery event types listed in [email operations](email.md), and save the returned `whsec_...` value as `RESEND_WEBHOOK_SECRET` in the protected `.env`. Restart the API and worker with `./dc deploy:vps` so the signature-verification secret is loaded.

## Operations

```bash
./dc status
./dc logs:prod calendar-api
./dc logs:prod webhook-worker
./dc logs:prod web
./dc backup
```

Backups are written to `backups/` on the VPS. Copy them to encrypted off-site storage on a schedule; a backup on the same VPS is not disaster recovery. Restrict access to the backup directory and test restores.

To restore a backup, first stop writes and create a separate current backup. Then run:

```bash
CONFIRM_RESTORE=yes ./dc restore backups/defcomm-calendar-production-<timestamp>.sql.gz
```

Restore is destructive to the selected database. Test this procedure against a disposable database before relying on it.

## Updating the VPS

For manual updates:

```bash
git fetch origin main
git pull --ff-only origin main
./dc deploy:vps
```

The GitHub Actions route is described in [CI/CD setup](ci-cd.md). A VPS deployment should follow a successful validation job and a completed Render QA run. Keep a known-good image/build and database backup available for recovery. Database migrations should use additive/expand-contract changes because the application and schema must remain compatible during releases.

## Single-host limitations

A single host runs all runtime services, but it remains a single point of failure. It also means API, web, database and webhook worker compete for CPU and memory. Start with one API and one worker instance; use database pool limits; monitor memory/disk; and do not scale multiple worker containers without checking the queue-claiming and throughput behavior. Move PostgreSQL to a managed database and split app services across hosts when reliability or capacity requires it.
