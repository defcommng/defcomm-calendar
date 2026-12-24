# DefComm Identity and Meeting Server integration

## Identity authority

DefComm Calendar does not register or authenticate a separate human account. The canonical provider is DefComm Identity:

- Base API: `https://backend.defcomm.ng/api`
- Sign in: `POST /login`
- Register: `POST /register`
- Profile verification: `GET /user/profile`
- Logout: `POST /auth/logout`

Calendar forwards registration and password login to DefComm Identity without creating local credentials. Password login uses the account API payload (`email`, `password`, `device_type: "new"`, `device_token`, and `fcm_token`). The returned opaque bearer is verified by calling the same profile endpoint used by the Meeting Server.

Calendar also supports a bearer handoff for a user who is already authenticated by another trusted DefComm product: call `POST /v1/auth/login` with `Authorization: Bearer <DefComm access token>` and an empty JSON object. Calendar sends that exact opaque token to `GET https://backend.defcomm.ng/api/user/profile` as `Authorization: Bearer <token>`, just as Meeting Server does. A successful profile verification is required before Calendar creates its own encrypted HttpOnly session. The upstream bearer is never returned to browser JavaScript or stored in PostgreSQL. Calendar does not decode the bearer as a JWT, derive an identity from email, accept a client-supplied user ID, or issue its own user JWT.

Calendar keeps a local UUID only for relational database joins. The unique mapping is `users.identity_subject`. Accounts are never merged by email.

## Browser session security

The browser receives only an AES-256-GCM authenticated-encrypted `dc_session` HttpOnly cookie with `Path=/`, `SameSite=Lax` and `Secure` in production. The cookie contains the upstream DefComm bearer and a 12-hour expiry; the browser JavaScript cannot read it. Calendar does not store passwords, password hashes, bearer tokens, refresh tokens, login-attempt records or browser-session rows in PostgreSQL. `SESSION_ENCRYPTION_KEY` must be a base64-encoded 32-byte key. Rotating it invalidates existing browser cookies and requires users to sign in again.

Every authenticated request revalidates the bearer against `/user/profile`. An upstream 401 rejects the request; an Identity service outage returns a retryable upstream error. Logout calls DefComm logout and clears the browser cookie. Calendar keeps only a minimal local profile mapping (`user_enid`, name and email) to associate calendars and events with the canonical account.

For server-to-server developer usage, send the actual DefComm bearer in `Authorization: Bearer ...`. Calendar API keys are a separate scoped integration credential and cannot create a personal DefComm Meeting on behalf of a user.

## Personal DefComm Meeting creation

Calendar uses the user's personal room endpoint:

```http
POST https://meetingsdk.defcomm.ng/api/rooms
Authorization: Bearer <DEFCOMM_IDENTITY_ACCESS_TOKEN>
Accept: application/json
Content-Type: application/json

{
  "name": "Planning session",
  "description": "Calendar event details",
  "is_private": true
}
```

The Meeting Server independently verifies the same bearer against DefComm Identity, derives room ownership from the authenticated `user_enid`, applies the account's Meeting entitlement, and assigns the creator as host. Calendar stores `room_code`, room ID and the trusted join URL `https://meet.defcomm.ng/join?roomCode={room_code}`. The organizer's ENID remains the participant identity.

Do not use `/api/app/rooms` for this personal-calendar flow. Do not create a second Meeting application for each Calendar user, do not store Meeting API secrets in Calendar, and do not sign room JWTs in Calendar. The Meeting Server is the authority for room credentials, host permissions, admission, capacity and billing enforcement.

## Ambiguous room creation

The Meeting Server create endpoint is not treated as idempotent. Calendar adds a unique `[defcomm-calendar-event:<uuid>]` marker to the room description. If the POST times out or returns a 5xx, Calendar queries the authenticated organizer's `GET /api/me/rooms` and accepts exactly one room with that marker. If zero or multiple rooms match, the event is set to `needs_reconciliation`; Calendar does not blindly issue another create request. The event organizer can call `POST /v1/events/{id}/meeting/reconcile` (or use **Check meeting again** in the Calendar UI). This endpoint only searches the organizer's own `GET /api/me/rooms` result for the exact marker; it never creates a second room. It also recovers a room if the Meeting Server succeeded but Calendar's local write failed.

## Configuration

```env
DEFCOMM_IDENTITY_BASE_URL=https://backend.defcomm.ng/api
DEFCOMM_IDENTITY_PROFILE_URL=https://backend.defcomm.ng/api/user/profile
DEFCOMM_MEET_BASE_URL=https://meetingsdk.defcomm.ng/api
DEFCOMM_MEET_JOIN_BASE_URL=https://meet.defcomm.ng
MEETING_CREATION_ENABLED=true
```

These values are server-side configuration, not `NEXT_PUBLIC_` variables.


## Environment safety switch

`MEETING_CREATION_ENABLED` defaults to `false`. Keep it false on temporary Render QA because the configured Identity and Meeting endpoints are the live DefComm services; enabling it can create real Meeting rooms and consume the account owner's current Meeting entitlement. Set it to `true` only in an environment explicitly approved to create real rooms. The normal production VPS enables it after the DefComm account and Meeting entitlements are ready.


### Existing DefComm bearer handoff

```http
POST /v1/auth/login
Authorization: Bearer <DEFCOMM_IDENTITY_ACCESS_TOKEN>
Content-Type: application/json

{}
```

The token is verified upstream before any local Calendar session is issued. A Calendar API key (`dc_live_...`) is not a DefComm user bearer and is rejected by this route.

When a signed-in DefComm product embeds or launches Calendar, it must pass its already-authenticated access token from its in-memory session to the Calendar auth provider. The web client exposes `loginWithDefcommToken(accessToken)` for this integration:

```tsx
const { loginWithDefcommToken } = useAuth();
await loginWithDefcommToken(defcommSession.accessToken);
```

`defcommSession.accessToken` above must come from the trusted host product's active DefComm session; Calendar cannot read another website's cookies or browser storage automatically. Do not put the bearer in a URL, query string, log, or persistent browser storage. The method sends it only in the HTTPS `Authorization` header, and the Calendar API verifies it against `/user/profile` before issuing its own HttpOnly cookie. The standalone email/password form remains a separate token-exchange path through DefComm's documented `POST /login` endpoint.
