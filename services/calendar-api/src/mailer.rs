use crate::{AppState, config::MailConfig, errors::ApiError};
use axum::http::HeaderMap;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use reqwest::Client;
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::{Postgres, Transaction, types::Json as SqlJson};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone)]
pub struct Mailer {
    client: Client,
    api_key: String,
    from: String,
    reply_to: Option<String>,
}

#[derive(Debug)]
struct SendFailure {
    retryable: bool,
    /// True when Resend may have accepted the request but Calendar did not
    /// receive or persist a definitive result. Such rows must never be
    /// manually resent outside the provider idempotency retention window.
    outcome_uncertain: bool,
    message: String,
}

impl Mailer {
    pub fn new(config: &MailConfig, client: Client) -> Result<Option<Self>, String> {
        if !config.enabled {
            return Ok(None);
        }
        let api_key = config
            .resend_api_key
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| "RESEND_API_KEY is required when MAIL_ENABLED=true".to_owned())?;
        if api_key.len() > 512 || api_key.chars().any(char::is_control) {
            return Err("RESEND_API_KEY has an invalid format".into());
        }
        let from = format!(
            "{} <{}>",
            clean_header_value(&config.from_name, 100),
            config.from_email
        );
        let reply_to = config.reply_to.clone();
        Ok(Some(Self {
            client,
            api_key: api_key.to_owned(),
            from,
            reply_to,
        }))
    }

    async fn send(&self, row: &EmailRow) -> Result<String, SendFailure> {
        let (subject, text_body, html_body) = render_template(&row.template_key, &row.payload.0)
            .map_err(|message| SendFailure {
                retryable: false,
                outcome_uncertain: false,
                message,
            })?;
        let mut payload = json!({
            "from": self.from,
            "to": [row.recipient_email],
            "subject": clean_header_value(&subject, 180),
            "text": text_body,
            "html": html_body
        });
        if let Some(reply_to) = &self.reply_to {
            payload["reply_to"] = json!(reply_to);
        }

        // Resend retains idempotency keys for 24 hours. The outbox uses a
        // deterministic unique key and retries well inside that window.
        let response = self.client.post("https://api.resend.com/emails")
            .bearer_auth(&self.api_key)
            .header("Idempotency-Key", &row.idempotency_key)
            .header("Accept", "application/json")
            .json(&payload)
            .send().await
            .map_err(|_| SendFailure {
                retryable: true,
                outcome_uncertain: true,
                message: "Could not confirm the Resend API result; the same idempotency key will be used for a bounded safe retry.".into(),
            })?;

        let status = response.status();
        if !status.is_success() {
            let retryable =
                status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            let message = match status.as_u16() {
                401 | 403 => "Resend rejected the API key. Check that it is an active sending-only key.".to_owned(),
                422 => "Resend rejected the sender or message. Check that the sender domain is verified and the message fields are valid.".to_owned(),
                429 => "Resend rate limit reached; the email will be retried with the same idempotency key.".to_owned(),
                500..=599 => "Resend is temporarily unavailable; the email will be retried with the same idempotency key.".to_owned(),
                code => format!("Resend rejected the email request (HTTP {code})."),
            };
            return Err(SendFailure {
                retryable,
                outcome_uncertain: status.is_server_error(),
                message,
            });
        }
        let body: Value = response.json().await.map_err(|_| SendFailure {
            retryable: true,
            outcome_uncertain: true,
            message: "Resend may have accepted the message but returned an unreadable response; retrying only with the same idempotency key.".into(),
        })?;
        body.get("id").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| SendFailure {
            retryable: true,
            outcome_uncertain: true,
            message: "Resend may have accepted the message but did not return an email ID; retrying only with the same idempotency key.".into(),
        })
    }
}

#[derive(sqlx::FromRow)]
struct EmailRow {
    id: Uuid,
    recipient_email: String,
    template_key: String,
    payload: SqlJson<Value>,
    attempts: i32,
    idempotency_key: String,
}

/// Inserts invitations/updates/cancellations into the same transaction as the
/// event mutation. The unique idempotency key prevents duplicate enqueueing.
pub async fn enqueue_for_attendees(
    tx: &mut Transaction<'_, Postgres>,
    owner_id: Uuid,
    event_id: Uuid,
    template_key: &str,
    version: &str,
    payload: Value,
    delay_seconds: i32,
) -> Result<(), ApiError> {
    // Serialize sends for each organizer and apply a bounded daily recipient
    // quota. This limits abuse if an API key or account is compromised while
    // still allowing ordinary team/calendar invitation volumes.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
        .bind(owner_id)
        .execute(&mut **tx)
        .await?;
    let already_queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM email_outbox WHERE owner_id=$1 AND created_at >= now()-interval '24 hours'"
    ).bind(owner_id).fetch_one(&mut **tx).await?;
    let requested: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event_attendees WHERE event_id=$1")
            .bind(event_id)
            .fetch_one(&mut **tx)
            .await?;
    if already_queued.saturating_add(requested) > 1000 {
        return Err(ApiError::new(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "EVENT_EMAIL_DAILY_LIMIT",
            "This account has reached the daily event email limit. Try again later or contact support if you need a higher verified sending limit.",
        ));
    }

    sqlx::query(
        "INSERT INTO email_outbox(owner_id,event_id,idempotency_key,recipient_email,recipient_name,template_key,payload,next_attempt_at) \
         SELECT $1,$2,('event:' || $2::text || ':' || $4 || ':' || encode(digest(lower(a.email),'sha256'),'hex')),lower(a.email),a.name,$3,$5,now()+($6::int * interval '1 second') \
         FROM event_attendees a WHERE a.event_id=$2 \
         ON CONFLICT(idempotency_key) DO NOTHING"
    )
    .bind(owner_id)
    .bind(event_id)
    .bind(template_key)
    .bind(version)
    .bind(SqlJson(payload))
    .bind(delay_seconds.clamp(0, 300))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn enqueue_calendar_invitation(
    tx: &mut Transaction<'_, Postgres>,
    owner_id: Uuid,
    recipient_email: &str,
    payload: Value,
) -> Result<(), ApiError> {
    let email = recipient_email.trim().to_ascii_lowercase();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
        .bind(owner_id)
        .execute(&mut **tx)
        .await?;
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM email_outbox WHERE owner_id=$1 AND created_at>=now()-interval '24 hours'")
        .bind(owner_id).fetch_one(&mut **tx).await?;
    if queued >= 1000 {
        return Err(ApiError::new(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "CALENDAR_INVITATION_DAILY_LIMIT",
            "This account has reached the daily invitation email limit. Try again later.",
        ));
    }
    let key = format!(
        "calendar-invite:{}:{}",
        payload
            .get("calendarUrl")
            .and_then(Value::as_str)
            .unwrap_or(""),
        email
    );
    sqlx::query("INSERT INTO email_outbox(owner_id,event_id,idempotency_key,recipient_email,recipient_name,template_key,payload) VALUES($1,NULL,$2,$3,NULL,'calendar_invitation',$4) ON CONFLICT(idempotency_key) DO NOTHING")
        .bind(owner_id).bind(key).bind(email).bind(SqlJson(payload)).execute(&mut **tx).await?;
    Ok(())
}

pub async fn enqueue_test_email(
    tx: &mut Transaction<'_, Postgres>,
    owner_id: Uuid,
    email: &str,
    name: &str,
) -> Result<Uuid, ApiError> {
    let id = Uuid::new_v4();
    let payload = json!({"name": name, "queuedAt": Utc::now().to_rfc3339()});
    sqlx::query(
        "INSERT INTO email_outbox(id,owner_id,event_id,idempotency_key,recipient_email,recipient_name,template_key,payload) \
         VALUES($1,$2,NULL,$3,$4,$5,'email_test',$6)"
    )
    .bind(id)
    .bind(owner_id)
    .bind(format!("email-test:{id}"))
    .bind(email.to_ascii_lowercase())
    .bind(name)
    .bind(SqlJson(payload))
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

fn json_string(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn render_template(template: &str, payload: &Value) -> Result<(String, String, String), String> {
    let title = if template == "calendar_invitation" {
        json_string(payload, "calendarName")
    } else {
        json_string(payload, "title")
    };
    let description = json_string(payload, "description");
    let location = json_string(payload, "location");
    let start = json_string(payload, "startsAt");
    let end = json_string(payload, "endsAt");
    let timezone = json_string(payload, "timezone");
    let organizer = json_string(payload, "organizerName");
    let meeting_url = json_string(payload, "meetingUrl");
    let calendar_url = json_string(payload, "calendarUrl");
    let app_name = "DefComm Calendar";

    let (subject, heading, intro) = match template {
        "event_invitation" => (
            format!("Invitation: {title}"),
            "You're invited".to_owned(),
            format!("{organizer} invited you to an event."),
        ),
        "event_updated" => (
            format!("Updated event: {title}"),
            "Event updated".to_owned(),
            format!("The details for {title} have changed."),
        ),
        "event_cancelled" => (
            format!("Cancelled: {title}"),
            "Event cancelled".to_owned(),
            format!("The event {title} has been cancelled."),
        ),
        "calendar_invitation" => (
            format!(
                "You're invited to {} on DefComm Calendar",
                json_string(payload, "calendarName")
            ),
            "Calendar invitation".to_owned(),
            format!(
                "{} invited you to access the {} calendar as a {}.",
                json_string(payload, "inviterName"),
                json_string(payload, "calendarName"),
                json_string(payload, "role")
            ),
        ),
        "email_test" => (
            "DefComm Calendar email delivery test".to_owned(),
            "Email delivery is connected".to_owned(),
            format!(
                "Hello {}, this test confirms that DefComm Calendar can submit transactional email through Resend.",
                json_string(payload, "name")
            ),
        ),
        _ => return Err("Unknown email template".into()),
    };

    if template == "email_test" {
        let text = format!(
            "{heading}\n\n{intro}\n\nThis message was requested from your signed-in DefComm Calendar account."
        );
        let html = format!(
            "<!doctype html><html><body style=\"font-family:Arial,sans-serif;color:#20242b\"><h1>{}</h1><p>{}</p><p>This message was requested from your signed-in DefComm Calendar account.</p></body></html>",
            escape_html(&heading),
            escape_html(&intro)
        );
        return Ok((subject, text, html));
    }

    let mut details = Vec::new();
    if !start.is_empty() {
        details.push(format!(
            "When: {start}{}",
            if timezone.is_empty() {
                String::new()
            } else {
                format!(" ({timezone})")
            }
        ));
    }
    if !end.is_empty() {
        details.push(format!(
            "Until: {end}{}",
            if timezone.is_empty() {
                String::new()
            } else {
                format!(" ({timezone})")
            }
        ));
    }
    if !location.is_empty() {
        details.push(format!("Location: {location}"));
    }
    if !description.is_empty() {
        details.push(format!("Details: {description}"));
    }
    if !meeting_url.is_empty() {
        details.push(format!("Join the meeting: {meeting_url}"));
    }
    if !calendar_url.is_empty() {
        details.push(format!(
            "Open your calendar or accept the invitation: {calendar_url}"
        ));
    }

    let text = format!(
        "{heading}\n\n{intro}\n\nEvent: {title}\n{}\n\n— {app_name}",
        details.join("\n")
    );
    let mut html_details = String::new();
    if !start.is_empty() {
        html_details.push_str(&format!(
            "<p><strong>When:</strong> {}</p>",
            escape_html(&start)
        ));
    }
    if !end.is_empty() {
        html_details.push_str(&format!(
            "<p><strong>Until:</strong> {}</p>",
            escape_html(&end)
        ));
    }
    if !timezone.is_empty() {
        html_details.push_str(&format!(
            "<p><strong>Timezone:</strong> {}</p>",
            escape_html(&timezone)
        ));
    }
    if !location.is_empty() {
        html_details.push_str(&format!(
            "<p><strong>Location:</strong> {}</p>",
            escape_html(&location)
        ));
    }
    if !description.is_empty() {
        html_details.push_str(&format!("<p>{}</p>", escape_html(&description)));
    }
    if !meeting_url.is_empty() {
        // The Meeting URL is generated by the trusted Meeting Server, but still
        // validate the scheme before placing it in an href.
        if meeting_url.starts_with("https://") && meeting_url.len() <= 2048 {
            let safe_url = escape_html(&meeting_url);
            html_details.push_str(&format!(
                "<p><a href=\"{safe_url}\">Join DefComm Meeting</a></p>"
            ));
        }
    }
    if !calendar_url.is_empty()
        && calendar_url.starts_with("https://")
        && calendar_url.len() <= 2048
    {
        let safe_url = escape_html(&calendar_url);
        let link_label = if template == "calendar_invitation" {
            "Review calendar invitation"
        } else {
            "Open DefComm Calendar"
        };
        html_details.push_str(&format!("<p><a href=\"{safe_url}\">{link_label}</a></p>"));
    }
    let footer = if template == "calendar_invitation" {
        "You're receiving this because someone invited this email address to a shared DefComm Calendar."
    } else {
        "You're receiving this because your email address was added to a DefComm Calendar event."
    };
    let html = format!(
        "<!doctype html><html><body style=\"margin:0;background:#f4f6f8;padding:32px;font-family:Arial,sans-serif;color:#20242b\"><table role=\"presentation\" style=\"max-width:620px;margin:auto;background:#fff;border-radius:12px;padding:28px;width:100%\"><tr><td><p style=\"font-weight:700;color:#3e552c\">{app_name}</p><h1 style=\"font-size:24px\">{}</h1><p>{}</p><h2 style=\"font-size:18px\">{}</h2>{}<hr style=\"border:0;border-top:1px solid #e7eaee;margin:24px 0\"><p style=\"font-size:12px;color:#68717d\">{}</p></td></tr></table></body></html>",
        escape_html(&heading),
        escape_html(&intro),
        escape_html(&title),
        html_details,
        escape_html(footer)
    );
    Ok((subject, text, html))
}

fn escape_html(value: &str) -> String {
    value
        .chars()
        .map(|ch| match ch {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            '\'' => "&#39;".to_owned(),
            _ => ch.to_string(),
        })
        .collect()
}

fn clean_header_value(value: &str, max_chars: usize) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

async fn claim_batch(state: &AppState) -> Result<Vec<EmailRow>, ApiError> {
    // Recover expired Resend API requests while still inside its idempotency
    // retention window. Older ambiguous requests are dead-lettered for review.
    sqlx::query("UPDATE email_outbox SET \
        status=CASE WHEN locked_until > now()-interval '23 hours' THEN 'retrying'::email_delivery_status ELSE 'dead'::email_delivery_status END, \
        next_attempt_at=now(),locked_until=NULL, \
        last_error=CASE WHEN locked_until > now()-interval '23 hours' THEN 'Recovered an expired worker lease; retrying with the same Resend idempotency key.' ELSE 'Delivery outcome is uncertain and the Resend idempotency retention window may have expired. Check Resend logs before manually retrying.' END, \
        updated_at=now() WHERE status='sending' AND locked_until < now()")
        .execute(&state.db).await?;
    let rows = sqlx::query_as::<_, EmailRow>(
        "WITH picked AS ( \
           SELECT id FROM email_outbox \
           WHERE status IN ('pending','retrying') AND next_attempt_at<=now() \
           ORDER BY next_attempt_at,created_at LIMIT 20 FOR UPDATE SKIP LOCKED \
         ) \
         UPDATE email_outbox e SET status='sending',attempts=e.attempts+1,locked_until=now()+interval '5 minutes',updated_at=now() \
         FROM picked p WHERE e.id=p.id \
         RETURNING e.id,e.recipient_email,e.template_key,e.payload,e.attempts,e.idempotency_key"
    ).fetch_all(&state.db).await?;
    Ok(rows)
}

fn retry_delay(attempts: i32) -> i32 {
    const DELAYS: [i32; 7] = [30, 60, 120, 300, 600, 1800, 3600];
    DELAYS
        .get((attempts - 1).clamp(0, 6) as usize)
        .copied()
        .unwrap_or(3600)
}

async fn deliver_one(state: &AppState, row: EmailRow) {
    let result = match &state.mailer {
        Some(mailer) => mailer.send(&row).await,
        None => Err(SendFailure {
            retryable: false,
            outcome_uncertain: false,
            message: "MAIL_ENABLED is false; configure Resend before enabling delivery".into(),
        }),
    };
    match result {
        Ok(provider_id) => {
            let _ = sqlx::query("UPDATE email_outbox e SET status='sent',outcome_uncertain=false,provider_message_id=$2,provider_status=COALESCE((SELECT CASE event_type WHEN 'email.delivered' THEN 'delivered' WHEN 'email.delivery_delayed' THEN 'delivery_delayed' WHEN 'email.bounced' THEN 'bounced' WHEN 'email.complained' THEN 'complained' WHEN 'email.failed' THEN 'failed' WHEN 'email.suppressed' THEN 'suppressed' WHEN 'email.sent' THEN 'accepted' END FROM resend_webhook_events r WHERE r.email_id=$2 AND event_type IN ('email.sent','email.delivered','email.delivery_delayed','email.bounced','email.complained','email.failed','email.suppressed') ORDER BY occurred_at DESC LIMIT 1),'accepted'),provider_event_at=(SELECT max(occurred_at) FROM resend_webhook_events WHERE email_id=$2 AND event_type IN ('email.sent','email.delivered','email.delivery_delayed','email.bounced','email.complained','email.failed','email.suppressed')),provider_delivered_at=(SELECT max(occurred_at) FROM resend_webhook_events WHERE email_id=$2 AND event_type='email.delivered'),provider_failure_reason=(SELECT COALESCE(payload->'data'->'bounce'->>'message',payload->'data'->'failed'->>'reason',payload->'data'->>'reason') FROM resend_webhook_events WHERE email_id=$2 AND event_type IN ('email.bounced','email.complained','email.failed','email.suppressed') ORDER BY occurred_at DESC LIMIT 1),locked_until=NULL,last_error=NULL,sent_at=now(),updated_at=now() WHERE e.id=$1")
                .bind(row.id).bind(provider_id).execute(&state.db).await;
        }
        Err(error) => {
            let safe_error = error
                .message
                .chars()
                .filter(|ch| !ch.is_control())
                .take(900)
                .collect::<String>();
            let next_status = if !error.retryable || row.attempts >= 8 {
                "dead"
            } else {
                "retrying"
            };
            let delay = retry_delay(row.attempts);
            let _ = sqlx::query("UPDATE email_outbox SET status=$2::email_delivery_status,outcome_uncertain=$5,locked_until=NULL,last_error=$3,next_attempt_at=now()+($4::int * interval '1 second'),updated_at=now() WHERE id=$1")
                .bind(row.id).bind(next_status).bind(safe_error).bind(delay).bind(error.outcome_uncertain).execute(&state.db).await;
        }
    }
}

pub async fn run_worker(state: AppState) {
    if state.mailer.is_none() {
        tracing::info!(
            "Calendar email worker is idle: MAIL_ENABLED=false; outbox rows remain durable and queued"
        );
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    }
    tracing::info!("DefComm Calendar transactional email worker started");
    loop {
        match claim_batch(&state).await {
            Ok(rows) if rows.is_empty() => tokio::time::sleep(Duration::from_millis(1200)).await,
            Ok(rows) => {
                let mut tasks = Vec::with_capacity(rows.len());
                for row in rows {
                    let cloned = state.clone();
                    tasks.push(tokio::spawn(async move {
                        deliver_one(&cloned, row).await;
                    }));
                }
                for task in tasks {
                    let _ = task.await;
                }
            }
            Err(error) => {
                tracing::error!(error = %error.message, "could not claim transactional email outbox rows");
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    }
}

type HmacSha256 = Hmac<Sha256>;

fn verify_resend_signature(
    headers: &HeaderMap,
    raw_body: &[u8],
    secret: &str,
) -> Result<String, ApiError> {
    let secret = secret.strip_prefix("whsec_").ok_or_else(|| {
        ApiError::bad(
            "Resend webhook signing secret is invalid",
            "INVALID_WEBHOOK_SECRET",
        )
    })?;
    let key = STANDARD.decode(secret).map_err(|_| {
        ApiError::bad(
            "Resend webhook signing secret is invalid",
            "INVALID_WEBHOOK_SECRET",
        )
    })?;
    if key.len() < 16 {
        return Err(ApiError::bad(
            "Resend webhook signing secret is invalid",
            "INVALID_WEBHOOK_SECRET",
        ));
    }
    let header_value = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
    };
    let event_id = header_value("svix-id")
        .filter(|value| {
            !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        })
        .ok_or_else(|| ApiError::bad("Resend webhook is missing its event ID", "INVALID_WEBHOOK"))?
        .to_owned();
    let timestamp_text = header_value("svix-timestamp")
        .ok_or_else(|| ApiError::bad("Resend webhook timestamp is missing", "INVALID_WEBHOOK"))?;
    let timestamp = timestamp_text
        .parse::<i64>()
        .map_err(|_| ApiError::bad("Resend webhook timestamp is invalid", "INVALID_WEBHOOK"))?;
    let now = Utc::now().timestamp();
    if timestamp.abs_diff(now) > 300 {
        return Err(ApiError::new(
            axum::http::StatusCode::UNAUTHORIZED,
            "WEBHOOK_TIMESTAMP_EXPIRED",
            "Resend webhook timestamp is outside the accepted five-minute window",
        ));
    }
    let signatures = header_value("svix-signature")
        .ok_or_else(|| ApiError::bad("Resend webhook signature is missing", "INVALID_WEBHOOK"))?;
    // Svix signs the exact header timestamp string, not a normalized integer.
    let signed_content = format!("{event_id}.{timestamp_text}.");
    let mut message = Vec::with_capacity(signed_content.len() + raw_body.len());
    message.extend_from_slice(signed_content.as_bytes());
    message.extend_from_slice(raw_body);
    let valid = signatures
        .split_whitespace()
        .filter_map(|candidate| candidate.strip_prefix("v1,"))
        .filter_map(|encoded| STANDARD.decode(encoded).ok())
        .any(|signature| {
            let Ok(mut mac) = HmacSha256::new_from_slice(&key) else {
                return false;
            };
            mac.update(&message);
            mac.verify_slice(&signature).is_ok()
        });
    if !valid {
        return Err(ApiError::new(
            axum::http::StatusCode::UNAUTHORIZED,
            "INVALID_WEBHOOK_SIGNATURE",
            "Resend webhook signature verification failed",
        ));
    }
    Ok(event_id)
}

fn sanitize_resend_event_payload(
    event_type: &str,
    occurred_at: DateTime<Utc>,
    email_id: Option<&str>,
    payload: &Value,
) -> Value {
    let sanitize_reason = |value: Option<&Value>| {
        value.and_then(Value::as_str).map(|text| {
            text.chars()
                .filter(|ch| !ch.is_control())
                .take(500)
                .collect::<String>()
        })
    };
    let bounce_message = sanitize_reason(payload.pointer("/data/bounce/message"));
    let failed_reason = sanitize_reason(payload.pointer("/data/failed/reason"));
    let generic_reason = sanitize_reason(payload.pointer("/data/reason"));
    json!({
        "type": event_type,
        "created_at": occurred_at.to_rfc3339(),
        "data": {
            "email_id": email_id,
            "bounce": bounce_message.map(|message| json!({"message": message})),
            "failed": failed_reason.map(|reason| json!({"reason": reason})),
            "reason": generic_reason
        }
    })
}

/// Verifies Resend's Svix signature against the exact raw body and records
/// every event idempotently. Delivery-state updates are ordered by provider
/// event time so delayed/replayed older events cannot overwrite newer states.
pub async fn process_resend_webhook(
    state: &AppState,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<bool, ApiError> {
    if raw_body.is_empty() || raw_body.len() > 512 * 1024 {
        return Err(ApiError::bad(
            "Resend webhook body is empty or too large",
            "INVALID_WEBHOOK",
        ));
    }
    let secret = state
        .config
        .mail
        .resend_webhook_secret
        .as_deref()
        .ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "EMAIL_WEBHOOK_NOT_CONFIGURED",
                "Resend delivery webhook verification is not configured on this deployment",
            )
        })?;
    let event_id = verify_resend_signature(headers, raw_body, secret)?;
    let payload: Value = serde_json::from_slice(raw_body)
        .map_err(|_| ApiError::bad("Resend webhook JSON is invalid", "INVALID_WEBHOOK"))?;
    let event_type = payload
        .get("type")
        .and_then(Value::as_str)
        .filter(|value| value.len() <= 100)
        .ok_or_else(|| ApiError::bad("Resend webhook event type is missing", "INVALID_WEBHOOK"))?;
    let occurred_at = payload
        .get("created_at")
        .and_then(Value::as_str)
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.with_timezone(&Utc))
        .ok_or_else(|| {
            ApiError::bad(
                "Resend webhook event timestamp is invalid",
                "INVALID_WEBHOOK",
            )
        })?;
    let email_id = payload
        .pointer("/data/email_id")
        .and_then(Value::as_str)
        .or_else(|| payload.pointer("/data/id").and_then(Value::as_str))
        .filter(|value| !value.is_empty() && value.len() <= 256);
    // Keep the delivery journal useful without persisting provider recipient
    // lists, tags, headers or arbitrary metadata that can contain extra PII.
    let safe_payload = sanitize_resend_event_payload(event_type, occurred_at, email_id, &payload);
    let mut tx = state.db.begin().await?;
    let inserted: Option<String> = sqlx::query_scalar(
        "INSERT INTO resend_webhook_events(svix_id,event_type,email_id,occurred_at,payload) VALUES($1,$2,$3,$4,$5) ON CONFLICT(svix_id) DO NOTHING RETURNING svix_id"
    ).bind(&event_id).bind(event_type).bind(email_id).bind(occurred_at).bind(SqlJson(safe_payload))
        .fetch_optional(&mut *tx).await?;
    if inserted.is_none() {
        tx.commit().await?;
        return Ok(false);
    }
    let provider_status = match event_type {
        "email.sent" => Some("accepted"),
        "email.delivered" => Some("delivered"),
        "email.delivery_delayed" => Some("delivery_delayed"),
        "email.bounced" => Some("bounced"),
        "email.complained" => Some("complained"),
        "email.failed" => Some("failed"),
        "email.suppressed" => Some("suppressed"),
        _ => None,
    };
    if let (Some(email_id), Some(provider_status)) = (email_id, provider_status) {
        let failure_reason = payload
            .pointer("/data/bounce/message")
            .and_then(Value::as_str)
            .or_else(|| {
                payload
                    .pointer("/data/failed/reason")
                    .and_then(Value::as_str)
            })
            .or_else(|| payload.pointer("/data/reason").and_then(Value::as_str))
            .map(|value| {
                value
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .take(500)
                    .collect::<String>()
            });
        sqlx::query(
            "UPDATE email_outbox SET provider_status=$2,provider_event_at=$3,provider_delivered_at=CASE WHEN $2='delivered' THEN $3 ELSE provider_delivered_at END,provider_failure_reason=CASE WHEN $4::text IS NOT NULL THEN $4 ELSE provider_failure_reason END,updated_at=now() WHERE provider_message_id=$1 AND (provider_event_at IS NULL OR provider_event_at<=$3)"
        ).bind(email_id).bind(provider_status).bind(occurred_at).bind(failure_reason)
            .execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_template_escapes_untrusted_event_data() {
        let payload = json!({"title":"<script>alert(1)</script>","organizerName":"A & B","startsAt":"2026-12-23T10:00:00Z"});
        let (_, _, html) = render_template("event_invitation", &payload).unwrap();
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("A &amp; B"));
    }

    #[test]
    fn resend_webhook_journal_does_not_retain_recipient_or_extra_metadata() {
        let payload = json!({
            "type": "email.bounced",
            "created_at": "2026-12-23T10:00:00Z",
            "data": {
                "email_id": "re_123",
                "to": ["private@example.com"],
                "tags": [{"name": "customer-id", "value": "secret"}],
                "bounce": {"message": "bad\naddress"}
            }
        });
        let when = DateTime::parse_from_rfc3339("2026-12-23T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let safe = sanitize_resend_event_payload("email.bounced", when, Some("re_123"), &payload);
        assert_eq!(safe["data"]["email_id"], "re_123");
        assert_eq!(safe["data"]["bounce"]["message"], "badaddress");
        assert!(safe.pointer("/data/to").is_none());
        assert!(safe.pointer("/data/tags").is_none());
        assert!(!safe.to_string().contains("private@example.com"));
    }

    #[test]
    fn retry_backoff_is_bounded() {
        assert_eq!(retry_delay(1), 30);
        assert_eq!(retry_delay(2), 60);
        assert_eq!(retry_delay(99), 3600);
    }

    #[test]
    fn verifies_resend_webhook_signature_over_exact_raw_body() {
        let secret_bytes = b"a test signing secret with enough entropy";
        let secret = format!("whsec_{}", STANDARD.encode(secret_bytes));
        let event_id = "msg_test_event_123";
        let timestamp = Utc::now().timestamp().to_string();
        let body = br#"{"type":"email.delivered","created_at":"2026-12-23T12:00:00Z","data":{"email_id":"re_test"}}"#;
        let signed = [event_id, ".", &timestamp, "."].concat();
        let mut mac = HmacSha256::new_from_slice(secret_bytes).unwrap();
        mac.update(signed.as_bytes());
        mac.update(body);
        let signature = STANDARD.encode(mac.finalize().into_bytes());
        let mut headers = HeaderMap::new();
        headers.insert("svix-id", event_id.parse().unwrap());
        headers.insert("svix-timestamp", timestamp.parse().unwrap());
        headers.insert("svix-signature", format!("v1,{signature}").parse().unwrap());
        assert_eq!(
            verify_resend_signature(&headers, body, &secret).unwrap(),
            event_id
        );
        assert!(verify_resend_signature(&headers, br#"{"tampered":true}"#, &secret).is_err());
    }

    #[test]
    fn rejects_resend_webhook_with_missing_signature_headers() {
        let headers = HeaderMap::new();
        assert!(
            verify_resend_signature(&headers, b"{}", "whsec_aGVsbG93b3JsZGhlbGxvd29ybGQ=").is_err()
        );
    }
}
