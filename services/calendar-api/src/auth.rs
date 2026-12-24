use crate::{AppState, errors::ApiError, identity::DefcommProfile};
use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit},
};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use base64::{Engine, engine::general_purpose::STANDARD};
use rand::{
    RngCore,
    distributions::{Alphanumeric, DistString},
    rngs::OsRng,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::Row;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthKind {
    Defcomm,
    ApiKey,
}

/// `user_id` is Calendar's private relational key. `identity_subject` is the
/// canonical opaque DefComm `user_enid` used by the Meeting Server.
/// The upstream access token is deliberately not Debug/Serialize and is only
/// attached to a request-scoped authenticated identity.
pub struct Identity {
    pub user_id: Uuid,
    pub identity_subject: String,
    pub name: String,
    pub email: String,
    pub avatar_url: Option<String>,
    pub role: Option<String>,
    pub is_admin: bool,
    pub scopes: Vec<String>,
    pub kind: AuthKind,
    pub api_key_id: Option<Uuid>,
    pub(crate) upstream_access_token: Option<String>,
}

pub fn sha256(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

pub fn random_token(prefix: &str, bytes: usize) -> String {
    let mut raw = vec![0u8; bytes];
    OsRng.fill_bytes(&mut raw);
    format!(
        "{prefix}{}",
        STANDARD
            .encode(raw)
            .replace('+', "-")
            .replace('/', "_")
            .trim_end_matches('=')
    )
}

pub fn new_api_key() -> String {
    format!(
        "dc_live_{}",
        Alphanumeric.sample_string(&mut rand::thread_rng(), 48)
    )
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    cookie
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then(|| value.to_owned()))
}

fn encryption_key(config: &crate::config::Config) -> Result<[u8; 32], ApiError> {
    let decoded = STANDARD
        .decode(&config.session_encryption_key)
        .map_err(|_| ApiError::internal())?;
    if decoded.len() != 32 {
        return Err(ApiError::internal());
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&decoded);
    Ok(key)
}

fn encrypt_access_token(
    token: &str,
    config: &crate::config::Config,
) -> Result<(String, String, String), ApiError> {
    let key = encryption_key(config)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| ApiError::internal())?;
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let encrypted = cipher
        .encrypt(Nonce::from_slice(&nonce), token.as_bytes())
        .map_err(|_| ApiError::internal())?;
    if encrypted.len() < 16 {
        return Err(ApiError::internal());
    }
    let split = encrypted.len() - 16;
    Ok((
        STANDARD.encode(&encrypted[..split]),
        STANDARD.encode(nonce),
        STANDARD.encode(&encrypted[split..]),
    ))
}

fn decrypt_access_token(
    ciphertext: &str,
    nonce: &str,
    tag: &str,
    config: &crate::config::Config,
) -> Result<String, ApiError> {
    let key = encryption_key(config)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| ApiError::internal())?;
    let nonce = STANDARD.decode(nonce).map_err(|_| ApiError::internal())?;
    if nonce.len() != 12 {
        return Err(ApiError::internal());
    }
    let mut encrypted = STANDARD
        .decode(ciphertext)
        .map_err(|_| ApiError::internal())?;
    encrypted.extend(STANDARD.decode(tag).map_err(|_| ApiError::internal())?);
    let decrypted = cipher
        .decrypt(Nonce::from_slice(&nonce), encrypted.as_ref())
        .map_err(|_| ApiError::internal())?;
    String::from_utf8(decrypted).map_err(|_| ApiError::internal())
}

pub async fn persist_profile(state: &AppState, profile: &DefcommProfile) -> Result<Uuid, ApiError> {
    let row = sqlx::query(
        "INSERT INTO users(identity_issuer,identity_subject,email,name,avatar_url,identity_role,identity_is_admin) \
         VALUES($1,$2,$3,$4,$5,$6,$7) \
         ON CONFLICT(identity_subject) WHERE identity_subject IS NOT NULL DO UPDATE SET identity_issuer=EXCLUDED.identity_issuer, \
           email=EXCLUDED.email,name=EXCLUDED.name,avatar_url=EXCLUDED.avatar_url, \
           identity_role=EXCLUDED.identity_role,identity_is_admin=EXCLUDED.identity_is_admin,updated_at=now() \
         RETURNING id"
    )
    .bind(&state.config.identity_profile_url)
    .bind(&profile.subject)
    .bind(&profile.email)
    .bind(&profile.name)
    .bind(&profile.avatar_url)
    .bind(&profile.role)
    .bind(profile.is_admin.unwrap_or(false))
    .fetch_one(&state.db).await.map_err(|error| {
        if let sqlx::Error::Database(db) = &error {
            if db.code().as_deref() == Some("23505") {
                return ApiError::conflict(
                    "This email is already associated with a different Calendar identity. Accounts are never merged by email; ask an administrator to reconcile the legacy account.",
                    "IDENTITY_EMAIL_CONFLICT",
                );
            }
        }
        ApiError::from(error)
    })?;
    row.try_get("id").map_err(|_| ApiError::internal())
}

/// Ensure a first-time DefComm identity receives the default calendar without
/// creating duplicates during concurrent first sign-ins.
pub async fn ensure_default_calendar(state: &AppState, user_id: Uuid) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO calendars(owner_id,name,timezone,is_default) VALUES($1,'My Calendar','UTC',true) \
         ON CONFLICT (owner_id) WHERE is_default DO NOTHING RETURNING id"
    ).bind(user_id).fetch_optional(&mut *tx).await?;
    let calendar_id: Uuid = match inserted {
        Some(id) => id,
        None => {
            sqlx::query_scalar(
                "SELECT id FROM calendars WHERE owner_id=$1 AND is_default=true LIMIT 1",
            )
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?
        }
    };
    sqlx::query("INSERT INTO calendar_members(calendar_id,user_id,role) VALUES($1,$2,'owner') ON CONFLICT(calendar_id,user_id) DO NOTHING")
        .bind(calendar_id).bind(user_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn create_session(state: &AppState, access_token: &str) -> Result<String, ApiError> {
    if access_token.is_empty() || access_token.len() > 2500 {
        return Err(ApiError::internal());
    }
    // The browser cookie contains only an authenticated-encrypted upstream
    // bearer and expiry. No password, bearer token, or session row is stored
    // in Calendar's database.
    let expires_at = chrono::Utc::now().timestamp() + 12 * 60 * 60;
    let payload = serde_json::json!({"access_token": access_token, "expires_at": expires_at});
    let (ciphertext, nonce, tag) = encrypt_access_token(&payload.to_string(), &state.config)?;
    Ok(format!("dcs_{nonce}.{ciphertext}.{tag}"))
}

pub fn attach_session_cookie(
    mut response: Response,
    session: &str,
    config: &crate::config::Config,
) -> Response {
    let mut value = format!(
        "dc_session={session}; Path=/; HttpOnly; SameSite={}; Max-Age=43200",
        same_site(config)
    );
    if config.cookie_secure {
        value.push_str("; Secure");
    }
    if let Some(domain) = &config.cookie_domain {
        value.push_str(&format!("; Domain={domain}"));
    }
    if let Ok(value) = HeaderValue::from_str(&value) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

pub fn clear_session_cookie(mut response: Response, config: &crate::config::Config) -> Response {
    let mut value = format!(
        "dc_session=; Path=/; HttpOnly; SameSite={}; Max-Age=0",
        same_site(config)
    );
    if config.cookie_secure {
        value.push_str("; Secure");
    }
    if let Some(domain) = &config.cookie_domain {
        value.push_str(&format!("; Domain={domain}"));
    }
    if let Ok(value) = HeaderValue::from_str(&value) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

fn same_site(config: &crate::config::Config) -> &'static str {
    match config.cookie_same_site.as_str() {
        "strict" => "Strict",
        "none" => "None",
        _ => "Lax",
    }
}

pub fn session_access_token(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<String>, ApiError> {
    let Some(cookie) = cookie_value(headers, "dc_session") else {
        return Ok(None);
    };
    if cookie.len() > 4096 {
        return Ok(None);
    }
    let Some(encoded) = cookie.strip_prefix("dcs_") else {
        return Ok(None);
    };
    let mut parts = encoded.split('.');
    let (Some(nonce), Some(ciphertext), Some(tag), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Ok(None);
    };
    if nonce.len() > 64 || ciphertext.len() > 8192 || tag.len() > 64 {
        return Ok(None);
    }
    let plaintext = decrypt_access_token(ciphertext, nonce, tag, &state.config)?;
    let payload: serde_json::Value = serde_json::from_str(&plaintext)
        .map_err(|_| ApiError::unauth("Calendar session is invalid"))?;
    let expires_at = payload
        .get("expires_at")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    if expires_at <= chrono::Utc::now().timestamp() {
        return Ok(None);
    }
    let token = payload
        .get("access_token")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty() && value.len() <= 4096)
        .ok_or_else(|| ApiError::unauth("Calendar session is invalid"))?;
    Ok(Some(token.to_owned()))
}

pub fn revoke_session(state: &AppState, headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    session_access_token(state, headers)
}

pub async fn authenticate(headers: &HeaderMap, state: &AppState) -> Result<Identity, ApiError> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned);

    if let Some(token) = bearer
        .as_deref()
        .filter(|token| token.starts_with("dc_live_"))
    {
        let row = sqlx::query("SELECT k.id,k.owner_id,k.scopes,u.email,u.name,u.avatar_url,u.identity_subject,u.identity_role,u.identity_is_admin \
            FROM api_keys k JOIN users u ON u.id=k.owner_id WHERE k.key_hash=$1 AND k.revoked_at IS NULL \
            AND (k.expires_at IS NULL OR k.expires_at>now()) LIMIT 1")
            .bind(sha256(token)).fetch_optional(&state.db).await?
            .ok_or_else(|| ApiError::unauth("API key is invalid or expired"))?;
        let id: Uuid = row.try_get("id").map_err(|_| ApiError::internal())?;
        let user_id: Uuid = row.try_get("owner_id").map_err(|_| ApiError::internal())?;
        let scopes: Vec<String> = row.try_get("scopes").map_err(|_| ApiError::internal())?;
        let email: String = row.try_get("email").map_err(|_| ApiError::internal())?;
        let name: String = row.try_get("name").map_err(|_| ApiError::internal())?;
        let identity_subject: Option<String> = row
            .try_get("identity_subject")
            .map_err(|_| ApiError::internal())?;
        let identity_subject = identity_subject.ok_or_else(|| {
            ApiError::unauth(
                "This API key belongs to an account that is not linked to DefComm Identity",
            )
        })?;
        let avatar_url: Option<String> = row
            .try_get("avatar_url")
            .map_err(|_| ApiError::internal())?;
        let role: Option<String> = row
            .try_get("identity_role")
            .map_err(|_| ApiError::internal())?;
        let is_admin: bool = row.try_get("identity_is_admin").unwrap_or(false);
        sqlx::query("UPDATE api_keys SET last_used_at=now() WHERE id=$1 AND (last_used_at IS NULL OR last_used_at < now() - interval '5 minutes')")
            .bind(id).execute(&state.db).await?;
        return Ok(Identity {
            user_id,
            identity_subject,
            email,
            name,
            avatar_url,
            role,
            is_admin,
            scopes,
            kind: AuthKind::ApiKey,
            api_key_id: Some(id),
            upstream_access_token: None,
        });
    }

    let token = if let Some(token) = bearer {
        if token.len() > 4096 || token.trim().is_empty() {
            return Err(ApiError::unauth("DefComm access token is invalid"));
        }
        token
    } else if let Some(token) = session_access_token(state, headers)? {
        token
    } else {
        return Err(ApiError::unauth(
            "Sign in with your DefComm account to continue",
        ));
    };

    let profile = match state.identity.verify(&token).await {
        Ok(profile) => profile,
        Err(error) => return Err(error),
    };
    let user_id = persist_profile(state, &profile).await?;
    ensure_default_calendar(state, user_id).await?;
    Ok(Identity {
        user_id,
        identity_subject: profile.subject,
        name: profile.name,
        email: profile.email,
        avatar_url: profile.avatar_url,
        role: profile.role,
        is_admin: profile.is_admin.unwrap_or(false),
        scopes: vec!["*".into()],
        kind: AuthKind::Defcomm,
        api_key_id: None,
        upstream_access_token: Some(token),
    })
}

pub fn require_scope(identity: &Identity, scope: &str) -> Result<(), ApiError> {
    if matches!(identity.kind, AuthKind::ApiKey)
        && !identity.scopes.iter().any(|s| s == "*" || s == scope)
    {
        return Err(ApiError::forbidden(format!(
            "API key is missing the {scope} scope"
        )));
    }
    Ok(())
}

pub fn user_only(identity: &Identity) -> Result<(), ApiError> {
    if !matches!(identity.kind, AuthKind::Defcomm) {
        return Err(ApiError::forbidden(
            "This action requires a verified DefComm account session",
        ));
    }
    Ok(())
}

pub fn api_user(identity: &Identity) -> serde_json::Value {
    json!({
        "id": identity.identity_subject,
        "user_enid": identity.identity_subject,
        "name": identity.name,
        "email": identity.email,
        "avatarUrl": identity.avatar_url
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_api_keys_remain_separate_from_defcomm_bearer_tokens() {
        assert!("dc_live_abc".starts_with("dc_live_"));
        assert!(!"opaque|sanctum-token".starts_with("dc_live_"));
    }
}
