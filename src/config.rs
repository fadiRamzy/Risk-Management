//! Application configuration from environment variables (see `.env.example`).

#[derive(Clone, Debug)]
pub struct AppConfig {
    pub database_url: String,
    pub jwt_secret: String,
    pub bind_addr: String,
    pub frontend_dir: String,
    /// Set the `Secure` flag on the session cookie (required behind HTTPS in production).
    pub cookie_secure: bool,
    /// Session lifetime in hours.
    pub token_ttl_hours: i64,
    /// Optional single CORS origin for split deployments (empty = same-origin only).
    pub cors_origin: Option<String>,
    /// Trust X-Forwarded-For / X-Real-IP for client IP (login limiter + audit).
    /// Enable ONLY when all traffic arrives via your own trusted reverse proxy.
    pub trust_proxy_headers: bool,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let database_url =
            std::env::var("DATABASE_URL").expect("DATABASE_URL is required (see .env.example)");
        let jwt_secret = std::env::var("JWT_SECRET")
            .expect("JWT_SECRET is required (generate: openssl rand -hex 64)");
        assert!(
            jwt_secret.len() >= 32,
            "JWT_SECRET must be at least 32 characters"
        );
        Self {
            database_url,
            jwt_secret,
            bind_addr: std::env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".to_string()),
            frontend_dir: std::env::var("FRONTEND_DIR")
                .unwrap_or_else(|_| "./frontend".to_string()),
            cookie_secure: std::env::var("COOKIE_SECURE")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
            token_ttl_hours: std::env::var("TOKEN_TTL_HOURS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(12),
            cors_origin: std::env::var("CORS_ORIGIN")
                .ok()
                .filter(|v| !v.trim().is_empty()),
            trust_proxy_headers: std::env::var("TRUST_PROXY_HEADERS")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
        }
    }
}
