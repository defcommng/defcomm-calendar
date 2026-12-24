# DefComm Calendar quickstart

## Prerequisites

- Node.js 22.16 or newer and npm
- pnpm 12.21.0 (the `./dc` command can bootstrap it without Corepack)
- Rust toolchain from `rust-toolchain.toml`
- Docker Engine/Desktop with Compose v2
- Registry access for npm and crates.io on first bootstrap

## Start locally

```bash
./dc bootstrap
./dc doctor
./dc dev
```

The control script creates/updates a private `.env`, generates the database and encryption keys once, creates missing dependency lockfiles and installs the locked dependencies. It never overwrites existing non-placeholder secrets. Keep `.env` out of Git.

Open `http://localhost:3000`; the Rust API is at `http://localhost:4100`. PostgreSQL is published on localhost port 5433 to avoid conflicts with a local PostgreSQL instance.

## Use your DefComm account

Calendar sign-in and registration are delegated to DefComm Identity (`https://backend.defcomm.ng/api`). Use an existing DefComm account. Calendar does not maintain a separate password or issue its own user JWT. The same DefComm bearer is used server-to-server when Calendar asks the Meeting Server to create a personal room. Room creation is disabled by default (`MEETING_CREATION_ENABLED=false`); enable it only when you intentionally want local events to create real rooms on the configured DefComm Meeting Server and consume the organizer's Meeting entitlement.

## Configure email locally

Email delivery is disabled by default. To test Resend, set `MAIL_ENABLED=true`, `RESEND_API_KEY` to a Resend sending-only key, and `MAIL_FROM_EMAIL` to a sender on your verified Resend domain in `.env`, then restart the API and worker. See [email configuration](deployment/email.md).

## Useful controls

```bash
./dc test
./dc health
./dc logs
./dc backup:local
./dc down
```

`./dc down` stops containers without deleting the PostgreSQL volume.
