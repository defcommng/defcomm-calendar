# DefComm Calendar

DefComm Calendar is an independent, multi-tenant calendar and scheduling platform. The Rust service owns authentication, calendar/event operations, permissions, availability, API-key management, Meet integration and webhook delivery. Next.js provides the web application; the JavaScript and React SDKs are independently versioned packages in the same monorepo.

## One control command

The `./dc` command is the single local development and operations entry point. It wraps Docker Compose, Cargo and pnpm so developers do not need to remember service-specific commands.

```bash
./dc bootstrap        # generate local secrets, create lockfiles and install dependencies
./dc dev              # local Postgres + Rust API + webhook worker + Next.js hot reload
```

Then open `http://localhost:3000`; the API health endpoint is `http://localhost:4100/health`.

Other useful commands:

```bash
./dc doctor           # check required tools and local configuration
./dc test             # Rust checks/tests/Clippy + workspace type checks/builds
./dc build            # production builds for SDKs, web and Rust API
./dc up               # run the complete stack in Docker
./dc logs             # follow local Docker logs
./dc logs:prod        # follow production Docker logs (on the VPS)
./dc status           # inspect local and production Compose stacks
./dc backup:local     # back up the local PostgreSQL database
./dc down             # stop local containers; keep the database volume
```

Requirements for native development: Node.js 22.16+ (with npm), pnpm 12.21+ (installed directly or resolved by the control script), Rust 1.100+ and Docker Engine with Compose v2. Corepack is optional. On Windows, use WSL2 with the Linux toolchain and Docker Desktop WSL integration. A Docker-only local stack can be started with `./dc up` after `./dc bootstrap` has generated the dependency lockfiles.

## Monorepo layout

```text
defcomm-calendar/
├── apps/web/                         # Next.js web application
├── services/calendar-api/            # Rust API and webhook worker binary
├── packages/
│   ├── database/migrations/          # SQLx versioned PostgreSQL migrations
│   ├── sdk/                          # @defcomm/calendar-sdk
│   └── react-sdk/                    # @defcomm/calendar-react
├── infra/Caddyfile                   # Production HTTPS reverse proxy
├── scripts/dc.mjs                    # Central Node.js control implementation
├── dc                                # Unix entry point
├── docker-compose.yml                # Shared service definitions
├── docker-compose.local.yml          # Local-only published ports
├── docker-compose.production.yml     # Caddy and production settings
├── render.yaml                       # Temporary Render QA blueprint
└── .github/workflows/ci-cd.yml       # One validation and deployment workflow
```

This is one repository, not one process. On a VPS, the web app, Rust API, PostgreSQL, Caddy and webhook worker run as separate containers on one host. The SDK packages are libraries that developers install from the package registry; they do not need their own servers. API, web and worker can be upgraded independently while sharing the same source repository and release history.

## Deployment choices

### 1. Render free tier — temporary QA only

Use `render.yaml` to create the API, web and PostgreSQL resources as a Render Blueprint. The API runs the webhook worker in-process for this test environment because Render does not offer a free background-worker service. The Render web service and free PostgreSQL database are temporary testing resources, not a production environment.

Follow [Render deployment](docs/deployment/render.md). Do not enter real customer data or depend on free Render for reminders/webhook delivery, backups or uptime. To trigger both existing Render deploy hooks from a terminal, export `RENDER_API_DEPLOY_HOOK_URL` and `RENDER_WEB_DEPLOY_HOOK_URL` in the current shell and run `./dc deploy:render`. Keep the hook URLs out of `.env` and Git.

### 2. One VPS — durable deployment target

A single Ubuntu VPS can serve the whole DefComm Calendar stack. Docker Compose runs PostgreSQL, the Rust API, the separate webhook worker and Next.js. Caddy terminates HTTPS and routes `WEB_DOMAIN` to the web container and `API_DOMAIN` to the API container. PostgreSQL is not publicly exposed.

Set `WEB_DOMAIN` and `API_DOMAIN` in `.env`, point both DNS records to the VPS, allow inbound TCP 80/443, then run:

```bash
./dc deploy:vps
```


This validates Compose configuration, creates a pre-deploy database backup when an existing database is running, builds the images and starts/updates the stack. Follow [VPS deployment](docs/deployment/vps.md) before the first deployment.

## CI/CD workflow

`.github/workflows/ci-cd.yml` is the single GitHub Actions workflow. Pull requests and pushes to `main` run Rust compilation/checks/tests/Clippy, TypeScript checks, SDK/web builds and Compose validation. A successful push to `main` triggers Render deploy hooks when configured. After Render QA, use **Actions → DefComm Calendar CI/CD → Run workflow → target: vps** to deploy the same validated commit to the VPS.

Required repository secrets are documented in [CI/CD setup](docs/deployment/ci-cd.md). The VPS must already have the repository checked out, Docker Compose installed, `.env` configured and DNS/TLS prerequisites satisfied.

## Database migrations

Migrations are versioned under `packages/database/migrations` and run through SQLx's migration tracker when the API starts. Do not edit an already-applied migration in a deployed environment; add a new numbered migration. Before applying production schema changes, ensure the previous release has a current database backup and use additive/expand-contract changes when old and new application versions may overlap.

## Security and operational notes

- Never commit `.env`, signing keys, webhook encryption keys, database passwords, deployment hooks or SSH private keys. Run `./dc setup` to generate fresh local secrets.
- The archive supplied for review included a populated `.env`. Treat every credential previously used from that file as exposed and rotate it before connecting a real database or deploying.
- Production requires HTTPS, `COOKIE_SECURE=true`, a production `WEB_ORIGIN`, strong independently generated secrets, private PostgreSQL networking and restricted host access. Production Identity/Meeting destinations are pinned to the reviewed DefComm domains so a misconfigured URL cannot receive a user's upstream bearer. `MEETING_CREATION_ENABLED` is opt-in and must be explicitly enabled only in a deployment authorized to create real rooms.
- Webhook delivery resolves and pins public DNS answers for each connection, rejects private/reserved IP ranges, disables redirects and applies a request timeout. Keep host/network egress restrictions as an additional defence.
- The API currently has no distributed rate limiter. Put authentication and public API routes behind a gateway/WAF rate limit before exposing a production service to untrusted internet traffic.
- Backups created by `./dc backup` are stored in `backups/` and are not uploaded off-host automatically. Configure encrypted off-site backup retention and regularly test restore procedures.

## Current product scope

This repository is an initial calendar platform, not full Google Calendar parity. RFC 5545 recurrence expansion/exceptions, conflict-safe public booking transactions, OAuth authorization-code + PKCE, Google/Microsoft two-way sync, CalDAV, scheduled email reminders, organization billing and mobile clients remain separate feature work. Basic event invitations, updates and cancellations are implemented through the transactional email outbox. Recurrence rules are stored but are not yet expanded into event occurrences. Do not present those features as supported until implemented and tested.

## Further documentation

- [Development guide](docs/development.md)
- [Architecture](docs/architecture.md)
- [API quickstart](docs/quickstart.md)
- [SDK usage](docs/sdk-usage.md)
- [Render QA deployment](docs/deployment/render.md)
- [VPS deployment](docs/deployment/vps.md)
- [CI/CD setup](docs/deployment/ci-cd.md)
- [Operations and recovery](docs/deployment/operations.md)


## DefComm ecosystem integration

Calendar uses the canonical DefComm Identity API (`https://backend.defcomm.ng/api`) and verifies the opaque DefComm bearer against `/user/profile`. It does not store a second password hash or issue its own human-account JWT. Browser sessions use a short-lived authenticated-encrypted HttpOnly cookie; Calendar does not store passwords, password hashes, upstream bearer tokens or browser-session rows in PostgreSQL.

DefComm Meeting links are created by the Rust API through the personal, identity-authenticated Meeting Server endpoint `POST https://meetingsdk.defcomm.ng/api/rooms`. Calendar passes the organizer's verified DefComm bearer, stores the returned room reference, and links to `https://meet.defcomm.ng/join?roomCode={room_code}`. The Meeting Server remains responsible for room ownership, host assignment and meeting entitlements. Calendar never signs meeting JWTs or exposes meeting secrets to the browser. See [the integration guide](docs/integrations/defcomm-identity-meeting.md).

Transactional invitations, event updates, cancellations and test messages are written to a PostgreSQL outbox in the same transaction as the event change. A separate worker sends them through the Resend Email API using stable idempotency keys. Production requires `MAIL_ENABLED=true`, a Resend sending-only API key and a sender address on a domain verified by Resend. See [email setup and operations](docs/deployment/email.md).


## Email delivery status webhooks

The Resend outbox records provider acceptance separately from final delivery. Configure the signed Resend webhook at `/v1/webhooks/resend` and set `RESEND_WEBHOOK_SECRET` to receive verified delivered, bounced, complained, delayed and failed events. See [email setup and operations](docs/deployment/email.md).
