use std::env;

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub host: String,
    pub port: u16,
    pub web_origins: Vec<String>,
    pub jwt_access_secret: String,
    pub webhook_encryption_key: String,
    pub cookie_domain: Option<String>,
    pub cookie_secure: bool,
    pub cookie_same_site: String,
    pub meet_base_url: Option<String>,
    pub meet_management_token: Option<String>,
    pub meet_join_base_url: String,
    pub environment: String,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let _ = dotenvy::dotenv();
        let get = |key: &str| env::var(key).map_err(|_| format!("{key} is required"));
        let database_url = get("DATABASE_URL")?;
        let jwt_access_secret = get("JWT_ACCESS_SECRET")?;
        if jwt_access_secret.len() < 32 {
            return Err("JWT_ACCESS_SECRET must be at least 32 characters".into());
        }
        let webhook_encryption_key = get("WEBHOOK_ENCRYPTION_KEY")?;
        if webhook_encryption_key.len() < 32 {
            return Err("WEBHOOK_ENCRYPTION_KEY must be at least 32 characters".into());
        }
        let cookie_secure = env::var("COOKIE_SECURE").unwrap_or_else(|_| "false".into()) == "true";
        let cookie_same_site = env::var("COOKIE_SAME_SITE")
            .unwrap_or_else(|_| "lax".into())
            .to_ascii_lowercase();
        if !["lax", "strict", "none"].contains(&cookie_same_site.as_str()) {
            return Err("COOKIE_SAME_SITE must be lax, strict, or none".into());
        }
        let environment = env::var("APP_ENV")
            .or_else(|_| env::var("NODE_ENV"))
            .unwrap_or_else(|_| "development".into());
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
        if environment == "production" {
            if web_origins.is_empty() || web_origins.iter().any(|origin| !origin.starts_with("https://")) {
                return Err("WEB_ORIGIN must contain one or more HTTPS origins in production".into());
            }
            if cookie_same_site == "none" && !cookie_secure {
                return Err("COOKIE_SECURE=true is required when COOKIE_SAME_SITE=none".into());
            }
        }
        Ok(Self {
            database_url,
            host: env::var("API_HOST").unwrap_or_else(|_| "0.0.0.0".into()),
            // Hosting platforms such as Render provide PORT; honor it before the local API_PORT.
            port: env::var("PORT")
                .or_else(|_| env::var("API_PORT"))
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(4100),
            web_origins,
            jwt_access_secret,
            webhook_encryption_key,
            cookie_domain: env::var("COOKIE_DOMAIN").ok().filter(|v| !v.is_empty()),
            cookie_secure,
            cookie_same_site,
            meet_base_url: env::var("DEFCOMM_MEET_BASE_URL")
                .ok()
                .filter(|v| !v.is_empty()),
            meet_management_token: env::var("DEFCOMM_MEET_MANAGEMENT_TOKEN")
                .ok()
                .filter(|v| !v.is_empty()),
            meet_join_base_url: env::var("DEFCOMM_MEET_JOIN_BASE_URL")
                .unwrap_or_else(|_| "https://meet.defcomm.ng".into()),
            environment,
        })
    }
}
