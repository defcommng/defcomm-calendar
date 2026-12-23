# Quick start

## Requirements

- Rust 1.100 or newer and Cargo.
- PostgreSQL 18, or Docker Compose.
- Node.js 22.16+ and pnpm 12+ for the Next.js client.

## Docker (recommended)

```bash
cp .env.example .env
openssl rand -hex 32       # paste into JWT_ACCESS_SECRET
openssl rand -base64 32    # paste into WEBHOOK_ENCRYPTION_KEY
# Set POSTGRES_PASSWORD to a strong password.
docker compose up --build
```

This starts PostgreSQL, the Rust API, the webhook worker, and the Next.js web app together.

## Open the app and API

Web: `http://localhost:3000`

API: `http://localhost:4100`

Health check: `http://localhost:4100/health`

Set `NEXT_PUBLIC_API_URL` in `.env` if the browser should use an API address other than `http://localhost:4100`.

## Run automated checks

```bash
pnpm install
pnpm test
```

## Run Rust processes directly

Set `services/calendar-api/.env` based on `services/calendar-api/.env.example`.

```bash
cd services/calendar-api
cargo run
```

Second terminal:

```bash
cd services/calendar-api
cargo run -- --worker
```

The API applies the initial idempotent schema at startup. In production, use a one-shot migration job before rolling out API and worker replicas.
