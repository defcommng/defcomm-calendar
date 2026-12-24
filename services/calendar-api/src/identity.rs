use crate::errors::ApiError;
use reqwest::Client;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct DefcommProfile {
    pub subject: String,
    pub name: String,
    pub email: String,
    pub avatar_url: Option<String>,
    pub role: Option<String>,
    pub is_admin: Option<bool>,
}

#[derive(Clone)]
pub struct IdentityClient {
    client: Client,
    base_url: String,
    profile_url: String,
}

impl IdentityClient {
    pub fn new(base_url: &str, profile_url: &str) -> Result<Self, String> {
        let base = reqwest::Url::parse(base_url)
            .map_err(|_| "DEFCOMM_IDENTITY_BASE_URL must be an absolute URL".to_owned())?;
        let profile = reqwest::Url::parse(profile_url)
            .map_err(|_| "DEFCOMM_IDENTITY_PROFILE_URL must be an absolute URL".to_owned())?;
        if base.scheme() != "https" || profile.scheme() != "https" {
            return Err("DefComm Identity endpoints must use HTTPS".into());
        }
        let client = Client::builder()
            .timeout(Duration::from_secs(12))
            .connect_timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| format!("Could not configure DefComm Identity client: {error}"))?;
        Ok(Self {
            client,
            base_url: base_url.trim_end_matches('/').to_owned(),
            profile_url: profile_url.to_owned(),
        })
    }

    pub async fn login(
        &self,
        email: &str,
        password: &str,
        device_token: &str,
    ) -> Result<String, ApiError> {
        // This is the DefComm Account API login contract documented by the
        // supplied Postman collection. Calendar never validates passwords
        // locally; it only exchanges them for the real upstream bearer.
        let endpoint = format!("{}/login", self.base_url);
        let response = self
            .client
            .post(&endpoint)
            .header("Accept", "application/json")
            .json(&login_payload(email, password, device_token))
            .send()
            .await
            .map_err(|error| {
                tracing::error!(error = %error, "DefComm Identity login request failed");
                ApiError::new(
                    axum::http::StatusCode::BAD_GATEWAY,
                    "IDENTITY_SERVICE_UNAVAILABLE",
                    "DefComm Identity could not be reached. Please try again.",
                )
            })?;

        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("unknown")
            .to_owned();
        let raw_body = response.text().await.map_err(|error| {
            tracing::error!(error = %error, "Could not read DefComm Identity login response");
            ApiError::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "IDENTITY_RESPONSE_INVALID",
                "DefComm Identity returned an unreadable response.",
            )
        })?;

        tracing::info!(
            http_status = status.as_u16(),
            content_type = %content_type,
            body_length = raw_body.len(),
            "DefComm Identity login response received"
        );

        let body = serde_json::from_str::<Value>(&raw_body).ok();
        if !status.is_success() {
            let status_code = status.as_u16();
            tracing::warn!(
                http_status = status_code,
                "DefComm Identity rejected the login request"
            );

            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Err(ApiError::new(
                    axum::http::StatusCode::UNAUTHORIZED,
                    "IDENTITY_CREDENTIALS_REJECTED",
                    "DefComm Identity rejected the email/password credentials. The profile-verification request was not reached.",
                ));
            }
            if status == reqwest::StatusCode::FORBIDDEN {
                return Err(ApiError::new(
                    axum::http::StatusCode::FORBIDDEN,
                    "IDENTITY_LOGIN_FORBIDDEN",
                    "DefComm Identity denied this sign-in request (HTTP 403). This is a different response from an invalid-password response.",
                ));
            }
            if status.is_redirection() {
                return Err(ApiError::new(
                    axum::http::StatusCode::BAD_GATEWAY,
                    "IDENTITY_LOGIN_REDIRECTED",
                    "DefComm Identity redirected the API login request instead of returning an API response. Check the configured account API base URL.",
                ));
            }

            let mapped = if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                axum::http::StatusCode::TOO_MANY_REQUESTS
            } else if status.is_server_error() {
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            } else {
                axum::http::StatusCode::BAD_REQUEST
            };
            let message = body
                .as_ref()
                .and_then(safe_identity_message)
                .unwrap_or_else(|| format!("DefComm sign-in was rejected (HTTP {status_code})."));
            let code = if status == reqwest::StatusCode::UNPROCESSABLE_ENTITY
                || status == reqwest::StatusCode::BAD_REQUEST
            {
                "IDENTITY_LOGIN_REQUEST_INVALID"
            } else if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                "IDENTITY_RATE_LIMITED"
            } else {
                "IDENTITY_LOGIN_REJECTED"
            };
            return Err(ApiError::new(mapped, code, message));
        }

        let body = body.ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "IDENTITY_RESPONSE_INVALID",
                "DefComm Identity returned a successful response that was not valid JSON.",
            )
        })?;
        find_token(&body).ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "IDENTITY_TOKEN_MISSING",
                "DefComm sign-in succeeded but did not return a recognized access-token field.",
            )
        })
    }

    pub async fn register(
        &self,
        name: &str,
        email: &str,
        phone: &str,
        password: &str,
    ) -> Result<Value, ApiError> {
        let response = self
            .client
            .post(format!("{}/register", self.base_url))
            .header("Accept", "application/json")
            .json(&json!({ "name": name, "email": email, "phone": phone, "password": password }))
            .send()
            .await
            .map_err(|_| {
                ApiError::new(
                    axum::http::StatusCode::BAD_GATEWAY,
                    "IDENTITY_SERVICE_UNAVAILABLE",
                    "DefComm Identity could not be reached. Please try again.",
                )
            })?;
        let status = response.status();
        let body: Value = response.json().await.map_err(|_| {
            ApiError::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "IDENTITY_RESPONSE_INVALID",
                "DefComm Identity returned an invalid response.",
            )
        })?;
        if !status.is_success() {
            let message = safe_identity_message(&body)
                .unwrap_or_else(|| "DefComm account registration was rejected".into());
            let mapped = if status == reqwest::StatusCode::CONFLICT {
                axum::http::StatusCode::CONFLICT
            } else if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                axum::http::StatusCode::TOO_MANY_REQUESTS
            } else if status.is_server_error() {
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            } else {
                axum::http::StatusCode::BAD_REQUEST
            };
            return Err(ApiError::new(
                mapped,
                "IDENTITY_REGISTRATION_REJECTED",
                message,
            ));
        }
        Ok(body)
    }

    pub async fn verify(&self, token: &str) -> Result<DefcommProfile, ApiError> {
        if token.trim().is_empty()
            || token.len() > 4096
            || token.to_ascii_lowercase().starts_with("bearer ")
        {
            return Err(ApiError::unauth("DefComm access token is invalid"));
        }

        // This deliberately mirrors DefComm Meeting Server's IdentityVerifier:
        // use the opaque, user-issued token unchanged as HTTP Bearer auth. Do
        // not decode it, replace it with a Calendar token, or use a service key.
        tracing::info!(
            profile_url = %self.profile_url,
            token_length = token.len(),
            sanctum_format = token.contains('|'),
            has_bearer_prefix = false,
            "Preparing DefComm identity profile verification"
        );

        let response = self
            .client
            .get(&self.profile_url)
            .bearer_auth(token)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|error| {
                tracing::error!(error = %error, "DefComm identity profile request failed");
                ApiError::new(
                    axum::http::StatusCode::BAD_GATEWAY,
                    "IDENTITY_SERVICE_UNAVAILABLE",
                    "DefComm Identity verification is temporarily unavailable.",
                )
            })?;

        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("unknown")
            .to_owned();
        let raw_body = response.text().await.map_err(|error| {
            tracing::error!(error = %error, "Could not read DefComm identity profile response");
            ApiError::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "IDENTITY_RESPONSE_INVALID",
                "DefComm Identity returned an unreadable profile response.",
            )
        })?;

        tracing::info!(
            http_status = status.as_u16(),
            content_type = %content_type,
            body_length = raw_body.len(),
            "DefComm identity profile response received"
        );

        if !status.is_success() {
            if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
            {
                return Err(ApiError::unauth(
                    "DefComm did not accept this access token for profile verification",
                ));
            }
            if status.is_redirection() {
                return Err(ApiError::new(
                    axum::http::StatusCode::BAD_GATEWAY,
                    "IDENTITY_PROFILE_REDIRECTED",
                    "DefComm Identity redirected profile verification. Confirm the profile endpoint and bearer authentication configuration.",
                ));
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                return Err(ApiError::new(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "IDENTITY_SERVICE_TEMPORARILY_UNAVAILABLE",
                    "DefComm Identity is temporarily unavailable. Your session has not been cleared; please retry shortly.",
                ));
            }
            return Err(ApiError::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "IDENTITY_PROFILE_REJECTED",
                format!(
                    "DefComm Identity could not verify this account session (HTTP {}).",
                    status.as_u16()
                ),
            ));
        }

        let body: Value = serde_json::from_str(&raw_body).map_err(|error| {
            tracing::error!(error = %error, content_type = %content_type, body_length = raw_body.len(), "DefComm identity response was not valid JSON");
            ApiError::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "IDENTITY_RESPONSE_INVALID",
                "DefComm Identity returned an invalid profile response."
            )
        })?;
        let user = find_user(&body).ok_or_else(|| {
            ApiError::unauth("DefComm Identity did not return an account profile")
        })?;
        // Match Meeting Server's canonical identity resolution. The opaque
        // user_enid (or its supported string data.id fallback) is the subject;
        // numeric user database IDs are never substituted.
        let subject = find_user_enid(&body)
            .or_else(|| string_field(user, &["user_enid"]))
            .filter(|value| valid_subject(value))
            .ok_or_else(|| {
                ApiError::unauth("DefComm account profile is missing its canonical user_enid")
            })?;
        let email = string_field(user, &["email"])
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !valid_email(&email) {
            return Err(ApiError::unauth(
                "DefComm account profile does not contain a valid email address",
            ));
        }
        let name = string_field(user, &["name", "full_name", "username"])
            .unwrap_or_else(|| "DefComm user".to_owned())
            .trim()
            .chars()
            .take(100)
            .collect::<String>();
        let avatar_url = string_field(
            user,
            &[
                "avatar_url",
                "avatar",
                "profile_picture",
                "profile_pic",
                "image",
            ],
        )
        .filter(|value| value.starts_with("https://") && value.len() <= 2048);
        let role = string_field(user, &["role"]);
        let is_admin = user.get("is_admin").and_then(Value::as_bool);
        tracing::info!(subject = %subject, "DefComm identity profile verified");
        Ok(DefcommProfile {
            subject,
            name,
            email,
            avatar_url,
            role,
            is_admin,
        })
    }

    pub async fn logout(&self, token: &str) {
        if token.is_empty() || token.len() > 4096 {
            return;
        }
        // Local Calendar session is revoked even if this upstream request fails.
        let _ = self
            .client
            .post(format!("{}/auth/logout", self.base_url))
            .bearer_auth(token)
            .header("Accept", "application/json")
            .json(&json!({}))
            .send()
            .await;
    }
}

fn login_payload(email: &str, password: &str, device_token: &str) -> Value {
    json!({
        "email": email,
        "password": password,
        "device_type": "new",
        "device_token": device_token,
        "fcm_token": ""
    })
}

fn valid_subject(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && trimmed.len() <= 256 && !trimmed.chars().any(char::is_control)
}

fn valid_email(value: &str) -> bool {
    value.len() <= 254
        && value.split('@').count() == 2
        && value.contains('.')
        && !value.starts_with('@')
        && !value.ends_with('@')
}

fn string_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value.get(*key).and_then(|field| {
            field
                .as_str()
                .map(str::to_owned)
                .or_else(|| field.is_number().then(|| field.to_string()))
        })
    })
}

fn has_user_id(value: &Value) -> bool {
    ["id", "user_id", "uuid", "uid", "user_enid"]
        .iter()
        .any(|key| value.get(*key).is_some())
}

fn is_profile_object(value: &Value) -> bool {
    value.is_object() && has_user_id(value) && value.get("email").and_then(Value::as_str).is_some()
}

fn find_user(value: &Value) -> Option<&Value> {
    if !value.is_object() {
        return None;
    }
    // Prefer an actual nested account/profile record over an envelope's own
    // `data.id`. Some DefComm responses include an ENID on `data` and the
    // profile fields under `data.user`.
    for key in ["user", "profile", "account"] {
        if let Some(candidate) = value.get(key) {
            if is_profile_object(candidate) {
                return Some(candidate);
            }
            if let Some(found) = find_user(candidate) {
                return Some(found);
            }
        }
    }
    for key in ["data", "result"] {
        if let Some(candidate) = value.get(key) {
            if let Some(found) = find_user(candidate) {
                return Some(found);
            }
            if is_profile_object(candidate) {
                return Some(candidate);
            }
        }
    }
    is_profile_object(value).then_some(value)
}

fn find_user_enid(value: &Value) -> Option<String> {
    if !value.is_object() {
        return None;
    }
    if let Some(enid) = string_field(value, &["user_enid"]).filter(|value| valid_subject(value)) {
        return Some(enid);
    }
    // The observed DefComm profile response may expose the opaque ENID as
    // data.id. A numeric data.id is intentionally rejected.
    if let Some(id) = value
        .get("data")
        .and_then(|data| data.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| valid_subject(value))
    {
        return Some(id.to_owned());
    }
    for key in ["data", "result", "user", "profile", "account"] {
        if let Some(candidate) = value.get(key) {
            if let Some(enid) = find_user_enid(candidate) {
                return Some(enid);
            }
        }
    }
    None
}

fn find_token(value: &Value) -> Option<String> {
    if !value.is_object() {
        return None;
    }
    for key in [
        "token",
        "access_token",
        "accessToken",
        "auth_token",
        "api_token",
    ] {
        if let Some(token) = value
            .get(key)
            .and_then(Value::as_str)
            .filter(|token| !token.trim().is_empty() && token.len() <= 4096)
        {
            return Some(token.to_owned());
        }
    }
    for key in ["data", "result", "auth", "tokens"] {
        if let Some(candidate) = value.get(key) {
            if let Some(token) = find_token(candidate) {
                return Some(token);
            }
        }
    }
    None
}

fn safe_identity_message(value: &Value) -> Option<String> {
    let message = value.get("message")?.as_str()?.trim();
    if message.is_empty() {
        return None;
    }
    Some(
        message
            .chars()
            .filter(|ch| !ch.is_control() || *ch == ' ')
            .take(300)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_subject_uses_opaque_defcomm_enid_not_numeric_database_id() {
        let body = json!({"data":{"user_enid":"1DEbVPgkLyON7aD2B3s1G4","user":{"id":114,"name":"User","email":"u@example.com"}}});
        let user = find_user(&body).unwrap();
        assert_eq!(
            find_user_enid(&body).as_deref(),
            Some("1DEbVPgkLyON7aD2B3s1G4")
        );
        assert_eq!(string_field(user, &["name"]).as_deref(), Some("User"));
    }

    #[test]
    fn numeric_database_id_is_not_accepted_as_enid() {
        let body = json!({"data":{"id":114,"user":{"id":114,"email":"u@example.com"}}});
        assert!(find_user_enid(&body).is_none());
    }

    #[test]
    fn token_extraction_supports_common_identity_envelopes() {
        let body = json!({"data":{"access_token":"opaque-token"}});
        assert_eq!(find_token(&body).as_deref(), Some("opaque-token"));
    }

    #[test]
    fn login_payload_matches_defcomm_account_api_contract() {
        let body = login_payload("user@example.com", "secret", "calendar-device-123");
        assert_eq!(body["email"], "user@example.com");
        assert_eq!(body["password"], "secret");
        assert_eq!(body["device_type"], "new");
        assert_eq!(body["device_token"], "calendar-device-123");
        assert_eq!(body["fcm_token"], "");
    }
}
