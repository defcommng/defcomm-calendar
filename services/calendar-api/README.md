# DefComm Calendar Rust service

The Rust package contains both the HTTP API and the separate webhook worker process.

For the coordinated local setup use the repository control command:

```bash
./dc bootstrap
./dc dev
```

Focused Rust checks: `cargo fmt --manifest-path services/calendar-api/Cargo.toml -- --check`, `cargo check --locked --manifest-path services/calendar-api/Cargo.toml`, `cargo test --locked --manifest-path services/calendar-api/Cargo.toml`, and `cargo run --manifest-path services/calendar-api/Cargo.toml -- --worker`.

This crate owns the authoritative backend. Do not reintroduce domain logic in a Node API. The web app and SDKs call the versioned REST contract documented in `../../docs/openapi.yaml`.

Core modules:

- `main.rs`: configuration, PostgreSQL pool, SQLx migrations, Axum server and worker process selection.
- `config.rs`: validated environment configuration and hosted-platform port handling.
- `auth.rs`: user/API-key auth, scope checks, JWT and browser cookie helpers.
- `routes.rs`: auth, calendars, memberships, events, free/busy, availability, API keys and webhooks.
- `webhooks.rs`: transactional outbox, secret encryption, public-DNS validation/pinning and delivery worker.
- `meet.rs`: optional server-to-server DefComm Meet room creation.
