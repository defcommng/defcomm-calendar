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
- `identity.rs`: DefComm Identity registration/login/profile/logout adapter.
- `auth.rs`: opaque `user_enid` mapping, encrypted upstream sessions, HttpOnly cookie and scoped Calendar API keys.
- `routes.rs`: auth, calendars, memberships, events, free/busy, availability, API keys and webhooks.
- `webhooks.rs`: customer webhook outbox, secret encryption, public-DNS validation/pinning and delivery worker.
- `mailer.rs`: transactional Resend outbox, idempotent retries and Svix-verified delivery callbacks.
- `meet.rs`: personal DefComm Meeting room creation using the authenticated organizer's DefComm bearer.
