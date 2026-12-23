# SDK usage

## Install

```bash
pnpm add @defcomm/calendar-sdk
```

The package is source in `packages/sdk`; publish it under your DefComm npm scope before external consumers install it.

## Server-side JavaScript/TypeScript

```ts
import { CalendarClient } from '@defcomm/calendar-sdk';

const calendar = new CalendarClient({
  baseUrl: process.env.DEFCOMM_CALENDAR_API_URL!,
  token: process.env.DEFCOMM_CALENDAR_API_KEY!,
});

const calendars = await calendar.listCalendars();
const events = await calendar.listEvents({
  calendarId: calendars[0]!.id,
  from: new Date('2026-11-01T00:00:00.000Z'),
  to: new Date('2026-12-01T00:00:00.000Z'),
});
```

Never expose a `dc_live_` API key in browser code. The initial API key model is server-to-server. Third-party user-delegated access should be implemented through OAuth authorization-code + PKCE before public browser integrations are offered.

## React hooks

Publish the workspace packages first, then install both packages:

```bash
pnpm add @defcomm/calendar-sdk @defcomm/calendar-react
```

```tsx
import { CalendarProvider, useCalendars, useCalendarEvents } from '@defcomm/calendar-react';

function CalendarList() {
  const { calendars, loading, refresh } = useCalendars();
  // Call refresh() from an effect or a user action.
  return <button onClick={() => void refresh()}>{loading ? 'Loading…' : `${calendars.length} calendars`}</button>;
}

export function App() {
  return (
    <CalendarProvider baseUrl="https://api.calendar.example.com">
      <CalendarList />
    </CalendarProvider>
  );
}
```

For browser apps, do not pass a developer API key or expose a user bearer token. `CalendarClient` includes browser credentials by default, so use the signed-in HttpOnly cookie session when your app and API are deployed on the same site. Cross-origin third-party delegated access requires the OAuth authorization-code + PKCE flow, which is a planned phase and is not yet implemented.

## API scopes

- `calendar:read`, `calendar:write`
- `events:read`, `events:write`
- `availability:read`, `availability:write`
- `webhooks:manage`

## Webhook signature verification

The receiver must retain the exact raw request body. Do not parse and re-serialize JSON before computing the HMAC.

```ts
import crypto from 'node:crypto';

export function verifyDefCommSignature(rawBody: Buffer, header: string, secret: string) {
  const fields = Object.fromEntries(header.split(',').map(part => {
    const [key, value] = part.split('=', 2);
    return [key, value];
  }));
  const timestamp = fields.t;
  const received = fields.v1;
  if (!timestamp || !received || !/^\d+$/.test(timestamp)) return false;
  if (Math.abs(Date.now() / 1000 - Number(timestamp)) > 300) return false;

  const signed = Buffer.concat([Buffer.from(`${timestamp}.`), rawBody]);
  const expected = crypto.createHmac('sha256', secret).update(signed).digest();
  let actual: Buffer;
  try { actual = Buffer.from(received, 'hex'); } catch { return false; }
  return actual.length === expected.length && crypto.timingSafeEqual(actual, expected);
}
```

Persist processed delivery IDs (`x-defcomm-delivery`) so retries do not duplicate side effects. Always respond with a 2xx status after the event is accepted for processing.
