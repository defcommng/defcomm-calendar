use base64::Engine;
use std::env;

#[derive(Clone)]
pub struct MailConfig {
    pub enabled: bool,
    pub resend_api_key: Option<String>,
    pub resend_webhook_secret: Option<String>,
    pub from_email: String,
    pub from_name: String,
    pub reply_to: Option<String>,
}

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub host: String,
    pub port: u16,
    pub web_origins: Vec<String>,
    pub webhook_encryption_key: String,
    pub session_encryption_key: String,
    pub cookie_domain: Option<String>,
    pub cookie_secure: bool,
    pub cookie_same_site: String,
    pub identity_base_url: String,
    pub identity_profile_url: String,
    pub meet_base_url: String,
    pub meet_join_base_url: String,
    pub meeting_creation_enabled: bool,
    pub calendar_web_base_url: String,
    pub mail: MailConfig,
    pub environment: String,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let _ = dotenvy::dotenv();
        let get = |key: &str| env::var(key).map_err(|_| format!("{key} is required"));
        let database_url = get("DATABASE_URL")?;
        let webhook_encryption_key = get("WEBHOOK_ENCRYPTION_KEY")?;
        if webhook_encryption_key.len() < 32 {
            return Err("WEBHOOK_ENCRYPTION_KEY must be at least 32 characters".into());
        }
        let session_encryption_key = get("SESSION_ENCRYPTION_KEY")?;
        let decoded_session_key = base64::engine::general_purpose::STANDARD
            .decode(&session_encryption_key)
            .map_err(|_| {
                "SESSION_ENCRYPTION_KEY must be a base64-encoded 32-byte key".to_owned()
            })?;
        if decoded_session_key.len() != 32 {
            return Err("SESSION_ENCRYPTION_KEY must decode to exactly 32 bytes".into());
        }

        let environment = env::var("APP_ENV")
            .or_else(|_| env::var("NODE_ENV"))
            .unwrap_or_else(|_| "development".into())
            .to_ascii_lowercase();
        let cookie_secure = env::var("COOKIE_SECURE")
            .unwrap_or_else(|_| "false".into())
            .eq_ignore_ascii_case("true");
        let cookie_same_site = env::var("COOKIE_SAME_SITE")
            .unwrap_or_else(|_| "lax".into())
            .to_ascii_lowercase();
        if !["lax", "strict", "none"].contains(&cookie_same_site.as_str()) {
            return Err("COOKIE_SAME_SITE must be lax, strict, or none".into());
        }
        if environment == "production" && !cookie_secure {
            return Err("COOKIE_SECURE=true is required in production".into());
        }
        if cookie_same_site == "none" && !cookie_secure {
            return Err("COOKIE_SECURE=true is required when COOKIE_SAME_SITE=none".into());
        }

        let web_origins: Vec<String> = env::var("WEB_ORIGIN")
            .unwrap_or_else(|_| "http://localhost:3000".into())
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .collect();
        for origin in &web_origins {
            let parsed = reqwest::Url::parse(origin)
                .map_err(|_| "WEB_ORIGIN must contain valid absolute origins".to_owned())?;
            if parsed.origin().ascii_serialization() != *origin || parsed.path() != "/" {
                return Err(
                    "WEB_ORIGIN values must be bare origins without a path, query or fragment"
                        .into(),
                );
            }
            if environment == "production" && parsed.scheme() != "https" {
                return Err("WEB_ORIGIN must contain HTTPS origins in production".into());
            }
        }
        if web_origins.is_empty() {
            return Err("WEB_ORIGIN must contain at least one allowed origin".into());
        }

        // These are the actual DefComm production endpoints confirmed by the
        // Meeting Server's identity-verification configuration and logs.
        let identity_base_url = env::var("DEFCOMM_IDENTITY_BASE_URL")
            .unwrap_or_else(|_| "https://backend.defcomm.ng/api".into());
        let identity_profile_url = env::var("DEFCOMM_IDENTITY_PROFILE_URL")
            .unwrap_or_else(|_| "https://backend.defcomm.ng/api/user/profile".into());
        let identity_base = reqwest::Url::parse(&identity_base_url)
            .map_err(|_| "DEFCOMM_IDENTITY_BASE_URL must be an absolute URL".to_owned())?;
        let identity_profile = reqwest::Url::parse(&identity_profile_url)
            .map_err(|_| "DEFCOMM_IDENTITY_PROFILE_URL must be an absolute URL".to_owned())?;
        if identity_base.scheme() != "https" || identity_profile.scheme() != "https" {
            return Err("DefComm Identity endpoints must use HTTPS".into());
        }
        if identity_base.path().trim_end_matches('/') != "/api" {
            return Err(
                "DEFCOMM_IDENTITY_BASE_URL must be the DefComm account API /api base".into(),
            );
        }
        if identity_base.origin() != identity_profile.origin()
            || identity_profile.path() != "/api/user/profile"
            || identity_base.query().is_some()
            || identity_profile.query().is_some()
            || identity_base.fragment().is_some()
            || identity_profile.fragment().is_some()
            || !identity_base.username().is_empty()
            || identity_base.password().is_some()
            || !identity_profile.username().is_empty()
            || identity_profile.password().is_some()
        {
            return Err("DEFCOMM_IDENTITY_PROFILE_URL must be /api/user/profile on the configured DefComm Identity origin".into());
        }
        if environment == "production"
            && (identity_base.host_str() != Some("backend.defcomm.ng")
                || identity_profile.host_str() != Some("backend.defcomm.ng"))
        {
            return Err(
                "Production DefComm bearer verification is restricted to backend.defcomm.ng".into(),
            );
        }

        let meet_base_url = env::var("DEFCOMM_MEET_BASE_URL")
            .unwrap_or_else(|_| "https://meetingsdk.defcomm.ng/api".into());
        let meet_join_base_url = env::var("DEFCOMM_MEET_JOIN_BASE_URL")
            .unwrap_or_else(|_| "https://meet.defcomm.ng".into());
        let calendar_web_base_url =
            env::var("CALENDAR_WEB_BASE_URL").unwrap_or_else(|_| web_origins[0].clone());
        let meeting_creation_enabled = match env::var("MEETING_CREATION_ENABLED") {
            Ok(value) if value.eq_ignore_ascii_case("true") => true,
            Ok(value) if value.eq_ignore_ascii_case("false") => false,
            Ok(_) => return Err("MEETING_CREATION_ENABLED must be true or false".into()),
            Err(_) => false,
        };
        let meet_base = reqwest::Url::parse(&meet_base_url)
            .map_err(|_| "DEFCOMM_MEET_BASE_URL must be an absolute URL".to_owned())?;
        let meet_join_base = reqwest::Url::parse(&meet_join_base_url)
            .map_err(|_| "DEFCOMM_MEET_JOIN_BASE_URL must be an absolute URL".to_owned())?;
        let calendar_web_base = reqwest::Url::parse(&calendar_web_base_url)
            .map_err(|_| "CALENDAR_WEB_BASE_URL must be an absolute URL".to_owned())?;
        for (key, parsed) in [
            ("DEFCOMM_MEET_BASE_URL", &meet_base),
            ("DEFCOMM_MEET_JOIN_BASE_URL", &meet_join_base),
            ("CALENDAR_WEB_BASE_URL", &calendar_web_base),
        ] {
            if environment == "production" && parsed.scheme() != "https" {
                return Err(format!("{key} must use HTTPS in production"));
            }
            if !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.query().is_some()
                || parsed.fragment().is_some()
            {
                return Err(format!(
                    "{key} must not contain credentials, a query or a URL fragment"
                ));
            }
        }
        if meet_base.path().trim_end_matches('/') != "/api" {
            return Err(
                "DEFCOMM_MEET_BASE_URL must be the DefComm Meeting Server /api base".into(),
            );
        }
        if meet_join_base.path() != "/" {
            return Err("DEFCOMM_MEET_JOIN_BASE_URL must be a bare origin without a path".into());
        }
        let calendar_web_origin = calendar_web_base.origin().ascii_serialization();
        if calendar_web_origin.as_str() != calendar_web_base_url.trim_end_matches('/')
            || calendar_web_base.path() != "/"
        {
            return Err("CALENDAR_WEB_BASE_URL must be a bare web origin without a path".into());
        }
        if environment == "production" {
            if meet_base.host_str() != Some("meetingsdk.defcomm.ng") {
                return Err(
                    "Production meeting API credentials are restricted to meetingsdk.defcomm.ng"
                        .into(),
                );
            }
            if meet_join_base.host_str() != Some("meet.defcomm.ng") {
                return Err(
                    "Production meeting join links are restricted to meet.defcomm.ng".into(),
                );
            }
            if !web_origins
                .iter()
                .any(|origin| origin == &calendar_web_origin)
            {
                return Err(
                    "CALENDAR_WEB_BASE_URL must match one of the configured WEB_ORIGIN values"
                        .into(),
                );
            }
        }

        let mail_enabled = env::var("MAIL_ENABLED")
            .unwrap_or_else(|_| "false".into())
            .eq_ignore_ascii_case("true");
        let resend_api_key = env::var("RESEND_API_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let resend_webhook_secret = env::var("RESEND_WEBHOOK_SECRET")
            .ok()
            .filter(|value| !value.trim().is_empty());
        if resend_webhook_secret.as_ref().is_some_and(|value| {
            !value.starts_with("whsec_") || value.len() > 512 || value.chars().any(char::is_control)
        }) {
            return Err(
                "RESEND_WEBHOOK_SECRET must be a valid Resend webhook signing secret".into(),
            );
        }
        let mail_from_email =
            env::var("MAIL_FROM_EMAIL").unwrap_or_else(|_| "meetingsdk@defcomm.ng".into());
        let mail_from_name =
            env::var("MAIL_FROM_NAME").unwrap_or_else(|_| "DefComm Calendar".into());
        let mail_reply_to = env::var("MAIL_REPLY_TO")
            .ok()
            .filter(|value| !value.trim().is_empty());
        if mail_enabled {
            if resend_api_key.is_none() {
                return Err("MAIL_ENABLED=true requires RESEND_API_KEY".into());
            }
            if resend_api_key
                .as_ref()
                .is_some_and(|key| key.len() > 512 || key.chars().any(char::is_control))
            {
                return Err("RESEND_API_KEY has an invalid format".into());
            }
            if !valid_email(&mail_from_email)
                || mail_reply_to
                    .as_ref()
                    .is_some_and(|value| !valid_email(value))
            {
                return Err(
                    "MAIL_FROM_EMAIL and MAIL_REPLY_TO must be valid email addresses".into(),
                );
            }
            if mail_from_name
                .chars()
                .any(|character| character == '\r' || character == '\n' || character.is_control())
            {
                return Err("MAIL_FROM_NAME must not contain control characters".into());
            }
        } else if environment == "production" {
            return Err(
                "MAIL_ENABLED=true and a Resend sending API key are required in production".into(),
            );
        }

        let cookie_domain = env::var("COOKIE_DOMAIN")
            .ok()
            .filter(|value| !value.trim().is_empty());
        if cookie_domain.as_ref().is_some_and(|domain| {
            domain.len() > 253
                || domain.starts_with('.')
                || domain.ends_with('.')
                || !domain
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
        }) {
            return Err(
                "COOKIE_DOMAIN must be a valid bare DNS suffix without a leading dot, path or port"
                    .into(),
            );
        }

        Ok(Self {
            database_url,
            host: env::var("API_HOST").unwrap_or_else(|_| "0.0.0.0".into()),
            port: env::var("PORT")
                .ok()
                .or_else(|| env::var("API_PORT").ok())
                .and_then(|v| v.parse().ok())
                .unwrap_or(4100),
            web_origins,
            webhook_encryption_key,
            session_encryption_key,
            cookie_domain,
            cookie_secure,
            cookie_same_site,
            identity_base_url: identity_base_url.trim_end_matches('/').to_owned(),
            identity_profile_url,
            meet_base_url: meet_base_url.trim_end_matches('/').to_owned(),
            meet_join_base_url: meet_join_base_url.trim_end_matches('/').to_owned(),
            meeting_creation_enabled,
            calendar_web_base_url: calendar_web_base_url.trim_end_matches('/').to_owned(),
            mail: MailConfig {
                enabled: mail_enabled,
                resend_api_key,
                resend_webhook_secret,
                from_email: mail_from_email,
                from_name: mail_from_name,
                reply_to: mail_reply_to,
            },
            environment,
        })
    }
}

fn valid_email(value: &str) -> bool {
    value.len() <= 254
        && value.split('@').count() == 2
        && value.contains('.')
        && !value.starts_with('@')
        && !value.ends_with('@')
        && !value.chars().any(char::is_control)
}
