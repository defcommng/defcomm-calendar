# Development guide

## One-time setup

Install Node.js 22.16+ (including npm), Rust 1.100+, and Docker Engine with the Compose v2 plugin. Corepack is optional; the control script can invoke the pinned pnpm version through npm when needed. From the repository root:

```bash
./dc bootstrap
```

The command creates a private root `.env`, generates random local database, webhook-encryption and session-encryption secrets, synchronizes pnpm and Cargo lockfiles, installs JavaScript dependencies and fetches Rust dependencies. If a Rust manifest changed, local bootstrap/dev/test refreshes only the required Cargo lock resolution before building. Review and commit the generated `pnpm-lock.yaml` and `services/calendar-api/Cargo.lock`; never commit `.env`.

If you need to run the steps separately:

```bash
./dc setup
./dc lock
./dc install
./dc doctor
```

`./dc lock` needs access to the npm and crates.io registries. The control script checks that Cargo.lock matches Cargo.toml rather than merely checking that the file exists. Local `./dc dev`, `./dc test`, `./dc install` and `./dc build` can refresh a stale Cargo lockfile automatically; inspect and commit that change. Production deployment and CI remain strict and use `--locked`, so they never mutate the dependency graph during a release build.

## DefComm integrations and email

The API defaults to the confirmed DefComm Identity and Meeting Server URLs. Browser login/register are delegated to `https://backend.defcomm.ng/api`; no local password or Calendar user JWT is created. Personal meeting rooms are requested through `https://meetingsdk.defcomm.ng/api/rooms` with the verified organizer bearer. `MEETING_CREATION_ENABLED` defaults to `false` to prevent accidental room creation against the live Meeting Server from a development or Render environment; set it to `true` deliberately when testing that integration.

Email delivery is disabled for local development until configured. To exercise Resend, set `MAIL_ENABLED=true`, `RESEND_API_KEY` to a Resend sending-only API key, `MAIL_FROM_EMAIL` to an address on a Resend-verified domain, and optionally `RESEND_WEBHOOK_SECRET` after registering the Resend webhook. See [email operations](deployment/email.md).

## Start development

```bash
./dc dev
```

This starts the PostgreSQL container and runs the API, webhook worker and Next.js development server as local processes. The web app has hot reload. Use Ctrl+C to stop all three processes; the PostgreSQL container and its data volume remain available.

- Web: `http://localhost:3000`
- API: `http://localhost:4100`
- Health: `http://localhost:4100/health`

For a containerized, production-like local run instead:

```bash
./dc up
./dc logs
./dc health
./dc down
```

`./dc down` stops containers but deliberately keeps the named database volume. To delete local database data, use `docker compose -f docker-compose.yml -f docker-compose.local.yml down --volumes` only when that data is no longer needed.

## Central control commands

| Command | Purpose |
|---|---|
| `./dc bootstrap` | First-time setup, lockfiles and dependency installation |
| `./dc doctor` | Check tools, configuration and lockfiles |
| `./dc dev` | Native hot-reload development with Docker Postgres |
| `./dc up` / `./dc down` | Start/stop the full local Docker stack |
| `./dc test` | Rust checks/tests/Clippy, TypeScript typechecks and builds |
| `./dc build` | Release builds for packages and Rust API |
| `./dc status` / `./dc logs` | Inspect local and production Docker services and local logs |
| `./dc logs:prod [service]` | Follow production service logs on the VPS |
| `./dc deploy:render` | Trigger Render API and web deploy hooks from exported shell variables |
| `./dc backup:local` | Create a local compressed PostgreSQL dump |

Direct `cargo` and `pnpm` commands are still available for focused package work. The control command is a convenience/orchestration layer, not a replacement for either tool.

## Workspace rules

- Keep API domain logic in `services/calendar-api` (Rust). Do not add another Node API server.
- Keep browser UI and Next.js route handlers in `apps/web`.
- Keep public SDKs in `packages/sdk` and `packages/react-sdk`; version and publish each package independently.
- Add database changes as new numbered SQLx migrations. Never rewrite a migration that has already shipped.
- Add tests for authorization boundaries, tenant isolation, time-zone behavior, transaction behavior and webhook delivery changes.
- Update `docs/openapi.yaml` and the generated web copy at `apps/web/public/openapi.yaml` together when the public API changes.
- Keep secrets in environment variables; never put them into frontend `NEXT_PUBLIC_*` variables.

## Build validation

Run:

```bash
./dc test
```

The equivalent individual checks are:

```bash
cargo check --locked --manifest-path services/calendar-api/Cargo.toml
cargo test --locked --manifest-path services/calendar-api/Cargo.toml
cargo clippy --locked --manifest-path services/calendar-api/Cargo.toml --all-targets
pnpm -r --if-present typecheck
pnpm -r --if-present build
```

A green local build is necessary, but not sufficient, for production approval. Complete the Render smoke test and the production deployment checklist too.
