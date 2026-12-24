# Transactional email configuration and operations

## Provider

DefComm Calendar sends transactional mail through the Resend Email API over HTTPS. The API is used instead of raw SMTP so the durable outbox can attach the same provider idempotency key to each retry. The Resend API retains idempotency keys for 24 hours; Calendar bounds retries and recovers abandoned worker leases within that window.

Create a **sending-only** Resend API key, restricted to the verified sender domain. Do not use a full-access Resend key unless another service explicitly requires it. The key is server-side only. Do not use a `NEXT_PUBLIC_` variable, frontend runtime config, or browser storage. This Calendar implementation uses Resend's HTTPS Email API, not SMTP; the Meeting Server's separate SMTP billing mailer is not reused by Calendar.

Verify the sending domain in Resend and configure the DNS records Resend provides before using the production sender. The default sender is `meetingsdk@defcomm.ng`; use it only after `defcomm.ng` is verified and authorized in the Resend account.

## Environment variables

```env
MAIL_ENABLED=true
RESEND_API_KEY=re_your_sending_only_key
MAIL_FROM_EMAIL=meetingsdk@defcomm.ng
MAIL_FROM_NAME="DefComm Calendar"
MAIL_REPLY_TO=
# Optional until you create the Resend webhook in the Resend dashboard/API.
RESEND_WEBHOOK_SECRET=whsec_...
```

For local development, leave `MAIL_ENABLED=false` until a verified sender and key are configured. The email outbox remains durable; the test-email endpoint returns `EMAIL_NOT_CONFIGURED` when delivery is disabled. Production startup fails closed unless `MAIL_ENABLED=true` and `RESEND_API_KEY` are set. A configured key alone is not proof of inbox delivery: verify the sender domain, send a test message, and confirm a provider message ID and the delivered callback in Resend.

On Render, configure `RESEND_API_KEY` as a private secret on the API service, set `MAIL_ENABLED=true`, and set `MAIL_FROM_EMAIL` to an address on the Resend-verified domain. Do the same on the VPS by placing the values in the protected API/worker environment file. Never bake the key into the Docker image or commit it.

## Delivery-status webhook

Configure a Resend webhook targeting `https://YOUR_API_DOMAIN/v1/webhooks/resend` and subscribe to `email.sent`, `email.delivered`, `email.delivery_delayed`, `email.bounced`, `email.complained`, `email.failed`, and `email.suppressed`. Copy the webhook's `whsec_...` signing secret into the API/worker environment as `RESEND_WEBHOOK_SECRET` and restart both processes. The handler verifies the Svix signature against the exact raw request bytes, rejects timestamps outside a five-minute window, and records each `svix-id` once. The same webhook secret must be configured on the API and worker environment, although only the API receives webhook requests.

`email_outbox.status='sent'` means Resend accepted the API request. `providerStatus='delivered'` is set only after a verified `email.delivered` callback. Bounce, complaint, delay, failure and suppression events are recorded separately from the queue's retry state. The event journal is idempotent and provider timestamps prevent older webhook retries from overwriting newer delivery status. Protect the database and delivery-history endpoint because event payloads contain recipient information.

## What sends email

- Event invitation when attendees are added at event creation.
- Event update notification when an event is edited.
- Event cancellation notification when an event is cancelled or deleted.
- A user-requested test email to the email address verified from the current DefComm profile.

When a meeting is attached to an event, the invitation is delayed briefly so the trusted Meeting Server join URL can be inserted before delivery. The attendee email contains the event time, timezone, location/details, Calendar link and (when ready) DefComm Meeting link.

## Queue and retries

Event changes and email-outbox inserts share a PostgreSQL transaction, so an event cannot commit while silently losing its invitation enqueue. Each organizer is protected by a transaction-scoped quota lock and a 1,000-recipient rolling 24-hour event-email limit; the separate test-email route is limited to three messages per account every ten minutes. `FOR UPDATE SKIP LOCKED` lets multiple workers claim disjoint batches. Each outbox row has a stable unique idempotency key (event, event revision and hashed recipient). Resend receives that same key on every automatic retry. Retryable rate-limit/network/provider failures use bounded backoff; permanent sender/authentication/request errors go directly to dead-letter status. Expired worker leases and ambiguous network/5xx outcomes are retried only with the same idempotency key while safely inside the provider idempotency window. Each row records `outcome_uncertain`; once the bounded retry window is exhausted, uncertain rows are dead-lettered and the user-facing retry endpoint refuses to resend them. Check Resend by recipient/time or contact support before resolving an uncertain delivery. Definitive rejections such as authentication, sender validation and rate limiting remain distinguishable from an unknown acceptance outcome.

A `sent` row means Resend accepted the email request and returned a provider message ID; it does not prove the recipient's mailbox accepted or displayed the message. After configuring the verified delivery webhook, `providerStatus` reports downstream events such as delivered, bounced or complained. Use `providerMessageId` in `GET /v1/email/deliveries` to locate the message in Resend.

## Testing

1. Sign into Calendar with a real DefComm account whose profile email you can access.
2. Click **Test email** in the Calendar toolbar.
3. Confirm the UI reports it queued.
4. Call `GET /v1/email/deliveries` or inspect the user's delivery history; wait for status `sent` and a provider message ID.
5. Check the inbox and spam folder, then inspect the same message ID in Resend if delivery did not complete.
6. In Resend test mode, use the documented `delivered@resend.dev`, `bounced@resend.dev` and `complained@resend.dev` test recipients to exercise the delivery-status webhook without affecting your domain reputation.
7. Create a test event with a separate attendee address and verify the invite and meeting link.

The test endpoint is limited to three test messages per account every ten minutes and always sends to the authenticated DefComm profile email, not an arbitrary address.

## Operations and recovery

Check API and worker logs for `transactional email worker`, `could not claim transactional email outbox rows`, or Resend response status. The user's delivery list exposes status, attempts, last error and provider message ID. A retry endpoint is available only for dead rows whose delivery outcome is known not to have been accepted. A permitted manual retry receives a fresh provider idempotency key; uncertain outcomes retain their original key and cannot be manually resent by the user. Support must inspect the Resend dashboard before any manual resolution. The delivery-event journal stores only the provider message ID and bounded delivery-reason fields, not the entire webhook payload or arbitrary recipient metadata.

Resend idempotency keys are retained for 24 hours. Calendar's automatic retry and stale-worker recovery are bounded inside that window. Do not manually reset `dead` rows with an uncertain outcome after the retention window; first inspect Resend logs by the stored provider ID or timestamp and recipient.
