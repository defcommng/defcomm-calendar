# DefComm Calendar architecture

## Runtime boundaries

The calendar's authoritative backend is a Rust service. The Next.js app and TypeScript SDKs are clients of its versioned HTTP API; they do not own calendar business rules.

```text
Next.js Web App / External Apps / TypeScript SDKs
                         |
                  HTTPS / JSON API
                         |
               Rust Axum API Service
        Tokio | SQLx | Auth | Calendar Domain
                         |
                    PostgreSQL
                         |
          Transactional Webhook Outbox
                         |
              Rust Webhook Worker
                         |
                  External Hooks

Rust API -- server-side adapter --> DefComm Meet Management API
```

## Rust service

`services/calendar-api` contains:

- Axum routing and HTTP response/error envelope.
- Tokio async runtime and graceful shutdown.
- SQLx PostgreSQL connection pool and parameterized SQL.
- Argon2id password hashing, short-lived signed access JWTs, and opaque rotating refresh sessions.
- Browser cookie and bearer/API-key authentication.
- Scope enforcement for API keys.
- Calendar membership authorization (`owner`, `editor`, `viewer`).
- Event CRUD, attendee persistence, free/busy and weekly availability rules.
- DefComm Meet server-side room-creation adapter.
- Webhook endpoint secret encryption, outbox writes, delivery retries and HMAC signing.

The same Rust binary is deployed as two processes on a VPS:

- `calendar-api`: HTTP server.
- `calendar-api --worker`: webhook delivery worker.

The two processes share code and database schema but have separate deployment/restart/scaling controls. The worker claims messages with `FOR UPDATE SKIP LOCKED`. For temporary Render Free QA only, `RUN_WEBHOOK_WORKER=true` starts the same worker loop inside the API process because Free does not provide a free background-worker service. That test mode is not suitable for dependable production delivery.

## Database and consistency

PostgreSQL stores users, refresh tokens, calendars, memberships, events, attendees, API keys, webhook endpoints, deliveries and availability rules. Calendar/event mutations and their webhook outbox inserts use one SQL transaction. The delivery worker processes committed outbox records asynchronously.

The initial SQLx migration is `packages/database/migrations/0001_initial.sql`. SQLx tracks applied migration versions in `_sqlx_migrations`. Add future schema changes as new ordered migrations rather than editing a migration already deployed to production.

## Identity and permissions

A user browser session authenticates through an HttpOnly access cookie. Third-party backend integrations use `dc_live_` API keys, hashed at rest and limited by scope. API keys are not intended for browser bundles. OAuth delegated-user grants and PKCE are planned but not included in this first release. For browser sessions, keep `SameSite=Lax` unless a reviewed CSRF and cross-site cookie design is implemented.

Calendar roles:

- `owner`: complete calendar administration and sharing.
- `editor`: create and edit events and availability rules.
- `viewer`: read calendar details and events.

API key scopes include `calendar:read`, `calendar:write`, `events:read`, `events:write`, `availability:read`, `availability:write`, and `webhooks:manage`.

## Webhook delivery

The Rust API encrypts webhook signing secrets using AES-256-GCM before persistence. A separate Rust worker signs `timestamp.payload` with HMAC-SHA256, sends delivery/event headers, records response status, and retries using exponential backoff. Secrets are returned only once at endpoint creation.

Webhook destinations are resolved immediately before each delivery, non-public/reserved IP answers are rejected, and the validated addresses are pinned into the HTTP client's resolver for that request. Redirects are disabled and requests time out. Keep host/network egress restrictions as defence in depth. Public calendar event responses intentionally omit conference join URLs; keep meeting links behind authenticated event access. State-changing browser requests also pass an Origin allowlist check. Apply distributed rate limits at the ingress/API gateway; the current service does not yet implement a distributed limiter.

## DefComm Meet adapter

Calendar owns event records and scheduling. Meet owns rooms and conference lifecycle. When requested, the Rust API creates a private Meet room with a server-side management token and stores its returned join URL on the event. Calendar remains usable without Meet.

## Performance design

Rust/Axum/Tokio provides a low-overhead asynchronous HTTP runtime. SQLx uses a bounded connection pool and parameterized SQL; PostgreSQL indexes cover owner, membership, event range, token and delivery lookups. The webhook worker runs independently so slow external endpoints do not block calendar writes. Performance claims still require workload-specific benchmarks, query plans, connection-pool tuning and load testing.

## Explicit limitations in the current release

- `recurrence_rule` is stored but not expanded to generated occurrences and exception instances.
- Booking pages do not yet use database exclusion/locking to guarantee race-free slot reservations.
- OAuth authorization-code + PKCE and delegated external user grants are not yet implemented.
- Google Calendar and Microsoft Graph sync adapters are not yet implemented.
- iCalendar import/export and CalDAV are not yet implemented.
- Invitation/reminder email delivery and mobile push scheduling are not yet implemented.
- Network-level outbound allow/deny policy remains required as defence in depth for webhook egress; application checks cannot replace host firewall policy.
