use crate::{AppState, errors::ApiError};
use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::Utc;
use hmac::{Hmac, Mac};
use rand::{RngCore, rngs::OsRng};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use url::Url;
use uuid::Uuid;

pub async fn enqueue(
    tx: &mut Transaction<'_, Postgres>,
    owner_id: Uuid,
    event_type: &str,
    data: Value,
) -> Result<(), ApiError> {
    let payload = json!({
        "id": Uuid::new_v4(),
        "type": event_type,
        "createdAt": Utc::now(),
        "data": data
    });
    sqlx::query(
        "INSERT INTO webhook_deliveries (endpoint_id,event_type,payload) \
         SELECT id,$2,$3 FROM webhook_endpoints WHERE owner_id=$1 AND is_active=true AND event_types @> ARRAY[$2]::text[]"
    ).bind(owner_id).bind(event_type).bind(payload).execute(&mut **tx).await?;
    Ok(())
}

pub fn validate_webhook_url(raw: &str, production: bool) -> Result<String, ApiError> {
    let url = Url::parse(raw)
        .map_err(|_| ApiError::bad("Webhook URL must be an absolute URL", "INVALID_WEBHOOK_URL"))?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(ApiError::bad(
            "Webhook URL must not contain credentials or a fragment",
            "INVALID_WEBHOOK_URL",
        ));
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let local = !production && matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1");
    if url.scheme() != "https" && !(local && url.scheme() == "http") {
        return Err(ApiError::bad(
            "Webhook URLs must use HTTPS",
            "INVALID_WEBHOOK_URL",
        ));
    }
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        if !local {
            return Err(ApiError::bad(
                "Local webhook destinations are not allowed",
                "INVALID_WEBHOOK_URL",
            ));
        }
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_non_public_ip(ip) && !local {
            return Err(ApiError::bad(
                "Private or reserved network webhook destinations are not allowed",
                "INVALID_WEBHOOK_URL",
            ));
        }
    }
    if host.ends_with(".internal") || host.ends_with(".home.arpa") {
        return Err(ApiError::bad(
            "Private network webhook destinations are not allowed",
            "INVALID_WEBHOOK_URL",
        ));
    }
    Ok(url.to_string())
}

fn is_non_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip == Ipv4Addr::BROADCAST
                || a == 0
                || (a == 100 && (64..=127).contains(&b)) // carrier-grade NAT
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 0 && c == 2) // documentation
                || (a == 192 && b == 88 && c == 99) // deprecated 6to4 relay
                || (a == 198 && (b == 18 || b == 19)) // benchmarking
                || (a == 198 && b == 51 && c == 100) // documentation
                || (a == 203 && b == 0 && c == 113) // documentation
                || a >= 224 // multicast and reserved
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return is_non_public_ip(IpAddr::V4(mapped));
            }
            let segments = ip.segments();
            ip.is_loopback()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (segments[0] == 0x2001 && segments[1] == 0x0db8) // documentation
        }
    }
}

async fn webhook_client(
    endpoint_url: &str,
    allow_localhost: bool,
) -> Result<reqwest::Client, String> {
    let url = Url::parse(endpoint_url).map_err(|_| "Stored webhook URL is invalid".to_string())?;
    let host = url
        .host_str()
        .ok_or_else(|| "Webhook URL has no host".to_string())?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| "Webhook URL has no port".to_string())?;
    let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|error| format!("Webhook DNS lookup failed: {error}"))?
        .collect();
    let local_development_target =
        allow_localhost && matches!(host, "localhost" | "127.0.0.1" | "::1");
    if addresses.is_empty()
        || addresses.iter().any(|address| {
            is_non_public_ip(address.ip())
                && !(local_development_target && address.ip().is_loopback())
        })
    {
        return Err("Webhook DNS resolved to a private or reserved network address".into());
    }
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        // Pin the validated DNS answers to the connection to mitigate DNS rebinding.
        .resolve_to_addrs(host, &addresses)
        .build()
        .map_err(|error| format!("Unable to create webhook HTTP client: {error}"))
}

fn encryption_key(config: &crate::config::Config) -> [u8; 32] {
    if let Ok(decoded) = STANDARD.decode(&config.webhook_encryption_key) {
        if decoded.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&decoded);
            return key;
        }
    }
    let digest = Sha256::digest(config.webhook_encryption_key.as_bytes());
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    key
}

pub fn encrypt_secret(
    secret: &str,
    config: &crate::config::Config,
) -> Result<(String, String, String), ApiError> {
    let key = encryption_key(config);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| ApiError::internal())?;
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let encrypted = cipher
        .encrypt(Nonce::from_slice(&nonce), secret.as_bytes())
        .map_err(|_| ApiError::internal())?;
    if encrypted.len() < 16 {
        return Err(ApiError::internal());
    }
    let split = encrypted.len() - 16;
    let ciphertext = STANDARD.encode(&encrypted[..split]);
    let tag = STANDARD.encode(&encrypted[split..]);
    Ok((ciphertext, STANDARD.encode(nonce), tag))
}

fn decrypt_secret(
    ciphertext: &str,
    iv: &str,
    tag: &str,
    config: &crate::config::Config,
) -> Result<String, ApiError> {
    let key = encryption_key(config);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| ApiError::internal())?;
    let nonce = STANDARD.decode(iv).map_err(|_| ApiError::internal())?;
    if nonce.len() != 12 {
        return Err(ApiError::internal());
    }
    let mut encrypted = STANDARD
        .decode(ciphertext)
        .map_err(|_| ApiError::internal())?;
    encrypted.extend(STANDARD.decode(tag).map_err(|_| ApiError::internal())?);
    let plain = cipher
        .decrypt(Nonce::from_slice(&nonce), encrypted.as_ref())
        .map_err(|_| ApiError::internal())?;
    String::from_utf8(plain).map_err(|_| ApiError::internal())
}

#[derive(sqlx::FromRow)]
struct DeliveryRow {
    id: Uuid,
    event_type: String,
    payload: sqlx::types::Json<Value>,
    attempts: i32,
    endpoint_url: String,
    secret_ciphertext: String,
    secret_iv: String,
    secret_tag: String,
}

fn signature(secret: &str, timestamp: i64, body: &str) -> Result<String, ApiError> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes())
        .map_err(|_| ApiError::internal())?;
    mac.update(format!("{timestamp}.{body}").as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

async fn deliver_one(state: &AppState, row: DeliveryRow) {
    let secret = match decrypt_secret(
        &row.secret_ciphertext,
        &row.secret_iv,
        &row.secret_tag,
        &state.config,
    ) {
        Ok(secret) => secret,
        Err(error) => {
            let _ = sqlx::query(
                "UPDATE webhook_deliveries SET status='dead',last_error=$2 WHERE id=$1",
            )
            .bind(row.id)
            .bind(error.message)
            .execute(&state.db)
            .await;
            return;
        }
    };
    let body = row.payload.0.to_string();
    let timestamp = Utc::now().timestamp();
    let sig = match signature(&secret, timestamp, &body) {
        Ok(v) => v,
        Err(_) => return,
    };
    let response: Result<reqwest::Response, String> =
        match webhook_client(&row.endpoint_url, state.config.environment != "production").await {
            Ok(client) => client
                .post(&row.endpoint_url)
                .header("content-type", "application/json")
                .header("x-defcomm-event", &row.event_type)
                .header("x-defcomm-delivery", row.id.to_string())
                .header("idempotency-key", row.id.to_string())
                .header("user-agent", "DefComm-Calendar-Webhooks/0.3")
                .header("x-defcomm-signature", format!("t={timestamp},v1={sig}"))
                .body(body)
                .send()
                .await
                .map_err(|error| error.to_string()),
            Err(error) => Err(error),
        };

    match response {
        Ok(response) if response.status().is_success() => {
            let status = response.status().as_u16() as i32;
            let _ = sqlx::query("UPDATE webhook_deliveries SET status='delivered',last_status_code=$2,last_error=NULL,delivered_at=now() WHERE id=$1")
                .bind(row.id).bind(status).execute(&state.db).await;
        }
        Ok(response) => {
            let status = response.status().as_u16() as i32;
            let tries = row.attempts;
            let delay = retry_delay(tries);
            let next_status = if tries >= 8 { "dead" } else { "retrying" };
            let _ = sqlx::query("UPDATE webhook_deliveries SET status=$2::webhook_delivery_status,last_status_code=$3,last_error=$4,next_attempt_at=now()+($5::int * interval '1 second') WHERE id=$1")
                .bind(row.id).bind(next_status).bind(status).bind(format!("Receiver returned HTTP {}", status)).bind(delay).execute(&state.db).await;
        }
        Err(error) => {
            let tries = row.attempts;
            let delay = retry_delay(tries);
            let next_status = if tries >= 8 { "dead" } else { "retrying" };
            let message = error.chars().take(900).collect::<String>();
            let _ = sqlx::query("UPDATE webhook_deliveries SET status=$2::webhook_delivery_status,last_error=$3,next_attempt_at=now()+($4::int * interval '1 second') WHERE id=$1")
                .bind(row.id).bind(next_status).bind(message).bind(delay).execute(&state.db).await;
        }
    }
}

fn retry_delay(attempts: i32) -> i32 {
    let exponent = attempts.clamp(1, 8) as u32;
    (15_i32.saturating_mul(2_i32.pow(exponent - 1))).min(6 * 60 * 60)
}

async fn claim_batch(state: &AppState) -> Result<Vec<DeliveryRow>, ApiError> {
    let rows = sqlx::query_as::<_, DeliveryRow>(
        "WITH picked AS ( \
           SELECT d.id FROM webhook_deliveries d \
           JOIN webhook_endpoints e ON e.id=d.endpoint_id \
           WHERE d.status IN ('pending','retrying') AND d.next_attempt_at<=now() AND e.is_active=true \
           ORDER BY d.next_attempt_at,d.created_at LIMIT 25 FOR UPDATE OF d SKIP LOCKED \
         ) \
         UPDATE webhook_deliveries d SET status='retrying',attempts=d.attempts+1,next_attempt_at=now()+interval '2 minutes' \
         FROM picked p,webhook_endpoints e \
         WHERE d.id=p.id AND e.id=d.endpoint_id \
         RETURNING d.id,d.event_type,d.payload,d.attempts,e.url AS endpoint_url,e.secret_ciphertext,e.secret_iv,e.secret_tag"
    ).fetch_all(&state.db).await?;
    Ok(rows)
}

pub async fn run_worker(state: AppState) {
    tracing::info!("DefComm Calendar webhook worker started");
    loop {
        match claim_batch(&state).await {
            Ok(rows) if rows.is_empty() => {
                tokio::time::sleep(std::time::Duration::from_millis(1200)).await
            }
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
                tracing::error!(error = %error.message, "could not claim webhook deliveries");
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_schedule_is_bounded_and_increases() {
        assert_eq!(retry_delay(1), 15);
        assert_eq!(retry_delay(2), 30);
        assert!(retry_delay(8) > retry_delay(7));
    }

    #[test]
    fn rejects_private_literal_webhook_hosts_in_production() {
        assert!(validate_webhook_url("https://127.0.0.1/hook", true).is_err());
        assert!(validate_webhook_url("https://10.1.2.3/hook", true).is_err());
    }

    #[test]
    fn accepts_https_webhook_urls() {
        assert!(validate_webhook_url("https://hooks.example.com/calendar", true).is_ok());
    }
}

#[cfg(test)]
mod webhook_ip_tests {
    use super::*;

    #[test]
    fn blocks_private_and_reserved_addresses() {
        for address in [
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "127.0.0.1",
            "169.254.1.2",
            "100.64.0.1",
            "198.18.0.1",
            "224.0.0.1",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
        ] {
            let ip = address.parse::<IpAddr>().expect("valid test IP");
            assert!(is_non_public_ip(ip), "{address} should be blocked");
        }
    }

    #[test]
    fn allows_public_addresses() {
        for address in ["1.1.1.1", "8.8.8.8", "2606:4700:4700::1111"] {
            let ip = address.parse::<IpAddr>().expect("valid test IP");
            assert!(!is_non_public_ip(ip), "{address} should be allowed");
        }
    }
}
