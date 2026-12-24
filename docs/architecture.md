# DefComm Calendar architecture

## Runtime boundaries

The calendar's authoritative backend is a Rust service. The Next.js app and TypeScript SDKs are clients of its versioned HTTP API; they do not own calendar business rules.

```text
Next.js Web App / External Apps / TypeScript SDKs
                         |
                  HTTPS / JSON API
                         |
               Rust Axum API Service
       Tokio | SQLx | DefComm Identity | Calendar
                         |
                    PostgreSQL
             |                    |
    Webhook Outbox          Email Outbox
             |                    |
        Rust Worker (webhooks + Resend delivery)
                         |
                External Webhooks / Resend

Rust API -- verified DefComm bearer --> DefComm Identity
Rust API -- same organizer bearer --> DefComm Meeting Server
```

## Rust service

`services/calendar-api` contains:

- Axum routing and HTTP response/error envelope.
- Tokio async runtime and graceful shutdown.
- SQLx PostgreSQL connection pool and parameterized SQL.
- DefComm Identity adapter for registration, login, profile verification and logout.
- Opaque DefComm `user_enid` mapping; no Calendar-owned human password hash or access JWT.
- HttpOnly browser session cookie with hashed local session ID and AES-256-GCM encrypted upstream bearer in PostgreSQL.
- Separate scoped `dc_live_` developer API keys.
- Scope enforcement for API keys.
- Calendar membership authorization (`owner`, `editor`, `viewer`).
- Event CRUD, attendee persistence, free/busy and weekly availability rules.
- DefComm Meet server-side room-creation adapter.
- Webhook endpoint secret encryption, outbox writes, delivery retries and HMAC signing.

The same Rust binary is deployed as two processes on a VPS:

- `calendar-api`: HTTP server.
- `calendar-api --worker`: webhook delivery worker.

The two processes share code and database schema but have separate deployment/restart/scaling controls. The worker claims webhook and email messages with `FOR UPDATE SKIP LOCKED`. For temporary Render Free QA only, `RUN_WEBHOOK_WORKER=true` starts the same worker loop inside the API process because Free does not provide a free background-worker service. That test mode is not suitable for dependable production delivery.

## Database and consistency

PostgreSQL stores minimal DefComm profile mappings needed for calendar ownership and relational joins, calendars, memberships, events, attendees, API keys, custom webhook endpoints/deliveries, email outbox rows, Resend webhook events and availability rules. It does not store human passwords, password hashes, DefComm bearer tokens or browser-session rows. Event and email-outbox mutations share one transaction. The worker processes committed webhook and email work asynchronously.

The initial SQLx migration is `packages/database/migrations/0001_initial.sql`. SQLx tracks applied migration versions in `_sqlx_migrations`. Add future schema changes as new ordered migrations rather than editing a migration already deployed to production.

## Identity and permissions

Human accounts authenticate through DefComm Identity. The browser receives only a short-lived `dc_session` HttpOnly cookie containing an authenticated-encrypted DefComm bearer and expiry; the bearer is revalidated against the DefComm profile endpoint on authenticated requests. No login/session credential is written to PostgreSQL. Third-party backend integrations may use scoped `dc_live_` Calendar API keys, hashed at rest; they are not browser credentials and cannot create a personal Meeting room because room creation requires a verified DefComm bearer. OAuth delegated-user grants and PKCE are not included. State-changing browser requests require an allowed Origin and use `SameSite=Lax` cookies.

Calendar roles:

- `owner`: complete calendar administration and sharing.
- `editor`: create and edit events and availability rules.
- `viewer`: read calendar details and events.

API key scopes include `calendar:read`, `calendar:write`, `events:read`, `events:write`, `availability:read`, `availability:write`, and `webhooks:manage`.

## Webhook delivery

The Rust API encrypts webhook signing secrets using AES-256-GCM before persistence. A separate Rust worker signs `timestamp.payload` with HMAC-SHA256, sends delivery/event headers, records response status, and retries using exponential backoff. Secrets are returned only once at endpoint creation.

Webhook destinations are resolved immediately before each delivery, non-public/reserved IP answers are rejected, and the validated addresses are pinned into the HTTP client's resolver for that request. Redirects are disabled and requests time out. Keep host/network egress restrictions as defence in depth. Public calendar event responses intentionally omit conference join URLs; keep meeting links behind authenticated event access. State-changing browser requests also pass an Origin allowlist check. Apply distributed rate limits at the ingress/API gateway; the current service does not yet implement a distributed limiter.

## DefComm Identity and Meeting adapter

DefComm Identity is the sole human-account authority. Calendar verifies the user's opaque bearer through `/api/user/profile` and maps the returned `user_enid` to its own internal relational UUID. Calendar does not create a second human identity or decode the bearer as a JWT.

Calendar owns event records and scheduling. DefComm Meeting Server owns rooms and conference lifecycle. When requested, Calendar sends the organizer's verified bearer to `POST /api/rooms`; the Meeting Server independently verifies that bearer, derives room ownership, assigns the creator as host and enforces account entitlements. Calendar never holds Meeting application secrets or signs meeting JWTs.

## Performance design

Rust/Axum/Tokio provides a low-overhead asynchronous HTTP runtime. SQLx uses a bounded connection pool and parameterized SQL; PostgreSQL indexes cover owner, membership, event range, token and delivery lookups. The webhook worker runs independently so slow external endpoints do not block calendar writes. Performance claims still require workload-specific benchmarks, query plans, connection-pool tuning and load testing.

## Explicit limitations in the current release

- `recurrence_rule` is stored but not expanded to generated occurrences and exception instances.
- Booking pages do not yet use database exclusion/locking to guarantee race-free slot reservations.
- OAuth authorization-code + PKCE and delegated external user grants are not yet implemented.
- Google Calendar and Microsoft Graph sync adapters are not yet implemented.
- iCalendar import/export and CalDAV are not yet implemented.
- Email invitations, event updates/cancellations and user-requested test messages use a transactional Resend outbox. Verified Resend delivery webhooks update delivery, bounce and complaint state. Calendar reminders beyond event invitations/updates are not yet implemented.
- Network-level outbound allow/deny policy remains required as defence in depth for webhook egress; application checks cannot replace host firewall policy.


## Invitations, attendee responses and calendar export

Calendar sharing invitations are stored separately from active `calendar_members`. The recipient must authenticate with the matching DefComm Identity email and explicitly accept before membership is granted. Event attendees are linked to an existing Calendar identity by normalized email; when an invitee first signs in, pending attendee records are linked to the verified identity. An attendee can accept, decline or tentatively accept. Accepted/tentative invitations are included in the invitee's event feed without granting access to the organizer's entire calendar. Authorized users can export a single event as iCalendar (`.ics`) or open Google Calendar/Outlook compose links.

When an event requests a DefComm Meeting link, Calendar first reads the authenticated user's subscription from the Meeting Server's `/api/billing/subscription` endpoint. It accepts an unexpired `trialing` or `active` subscription, or an unexpired `past_due` grace period. The Meeting Server still enforces entitlement again on `POST /api/rooms`; Calendar does not treat its preflight as an entitlement grant.
