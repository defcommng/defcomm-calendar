use crate::{AppState, config::Config, errors::ApiError};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use base64::Engine;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use rand::{
    RngCore,
    distributions::{Alphanumeric, DistString},
    rngs::OsRng,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::Row;
use uuid::Uuid;

#[derive(Clone, Copy, Debug)]
pub enum AuthKind {
    User,
    ApiKey,
}
#[derive(Clone, Debug)]
pub struct Identity {
    pub user_id: Uuid,
    pub email: String,
    pub scopes: Vec<String>,
    pub kind: AuthKind,
    pub api_key_id: Option<Uuid>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Claims {
    sub: String,
    email: String,
    exp: usize,
    iat: usize,
}

pub fn sha256(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}
pub fn random_token(prefix: &str, bytes: usize) -> String {
    let mut raw = vec![0u8; bytes];
    OsRng.fill_bytes(&mut raw);
    format!(
        "{prefix}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
    )
}
pub fn new_api_key() -> String {
    format!(
        "dc_live_{}",
        Alphanumeric.sample_string(&mut rand::thread_rng(), 48)
    )
}

pub fn issue_access_token(user_id: Uuid, email: &str, config: &Config) -> Result<String, ApiError> {
    let now = chrono::Utc::now().timestamp() as usize;
    let claims = Claims {
        sub: user_id.to_string(),
        email: email.to_owned(),
        iat: now,
        exp: now + 15 * 60,
    };
    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(config.jwt_access_secret.as_bytes()),
    )
    .map_err(|_| ApiError::internal())
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    cookie
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then(|| value.to_owned()))
}

pub async fn authenticate(headers: &HeaderMap, state: &AppState) -> Result<Identity, ApiError> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let token = bearer
        .map(str::to_owned)
        .or_else(|| cookie_value(headers, "dc_access"))
        .ok_or_else(|| ApiError::unauth("Authentication required"))?;

    if token.starts_with("dc_live_") {
        let row = sqlx::query("SELECT k.id,k.owner_id,k.scopes,u.email FROM api_keys k JOIN users u ON u.id=k.owner_id WHERE k.key_hash=$1 AND k.revoked_at IS NULL AND (k.expires_at IS NULL OR k.expires_at>now()) LIMIT 1")
            .bind(sha256(&token)).fetch_optional(&state.db).await?.ok_or_else(|| ApiError::unauth("API key is invalid or expired"))?;
        let id: Uuid = row.try_get("id").map_err(|_| ApiError::internal())?;
        let user_id: Uuid = row.try_get("owner_id").map_err(|_| ApiError::internal())?;
        let scopes: Vec<String> = row.try_get("scopes").map_err(|_| ApiError::internal())?;
        let email: String = row.try_get("email").map_err(|_| ApiError::internal())?;
        sqlx::query("UPDATE api_keys SET last_used_at=now() WHERE id=$1 AND (last_used_at IS NULL OR last_used_at < now() - interval '5 minutes')").bind(id).execute(&state.db).await?;
        return Ok(Identity {
            user_id,
            email,
            scopes,
            kind: AuthKind::ApiKey,
            api_key_id: Some(id),
        });
    }

    let claims = decode::<Claims>(
        &token,
        &DecodingKey::from_secret(state.config.jwt_access_secret.as_bytes()),
        &Validation::new(Algorithm::HS256),
    )
    .map_err(|_| ApiError::unauth("Access session is invalid or expired"))?
    .claims;
    let user_id =
        Uuid::parse_str(&claims.sub).map_err(|_| ApiError::unauth("Access session is invalid"))?;
    Ok(Identity {
        user_id,
        email: claims.email,
        scopes: vec!["*".into()],
        kind: AuthKind::User,
        api_key_id: None,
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

pub fn refresh_cookie(headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, "dc_refresh")
}
pub fn attach_session_cookies(
    mut response: Response,
    access: &str,
    refresh: &str,
    config: &Config,
) -> Response {
    let access_cookie = cookie_header("dc_access", access, 900, config);
    let refresh_cookie = cookie_header("dc_refresh", refresh, 30 * 24 * 60 * 60, config);
    if let Ok(value) = HeaderValue::from_str(&access_cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    if let Ok(value) = HeaderValue::from_str(&refresh_cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}
pub fn clear_session_cookies(mut response: Response, config: &Config) -> Response {
    for name in ["dc_access", "dc_refresh"] {
        let mut value = format!(
            "{name}=; Path=/; HttpOnly; SameSite={}; Max-Age=0",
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
    }
    response
}
fn same_site(config: &Config) -> &str {
    match config.cookie_same_site.as_str() {
        "strict" => "Strict",
        "none" => "None",
        _ => "Lax",
    }
}
fn cookie_header(name: &str, value: &str, age: i64, config: &Config) -> String {
    let mut cookie = format!(
        "{name}={value}; Path=/; HttpOnly; SameSite={}; Max-Age={age}",
        same_site(config)
    );
    if config.cookie_secure {
        cookie.push_str("; Secure");
    }
    if let Some(domain) = &config.cookie_domain {
        cookie.push_str(&format!("; Domain={domain}"));
    }
    cookie
}

pub fn user_only(identity: &Identity) -> Result<(), ApiError> {
    if !matches!(identity.kind, AuthKind::User) {
        return Err(ApiError::forbidden(
            "This action requires a signed-in user session",
        ));
    }
    Ok(())
}
