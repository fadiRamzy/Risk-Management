//! Application configuration from environment variables (see `.env.example`).

#[derive(Clone, Debug)]
pub struct AppConfig {
    pub database_url: String,
    pub jwt_secret: String,
    pub bind_addr: String,
    pub frontend_dir: String,
    /// Set the `Secure` flag on the session cookie (required behind HTTPS in production).
    pub cookie_secure: bool,
    /// Session lifetime in hours (clamped to 1..=72 by `from_env`).
    pub token_ttl_hours: i64,
    /// Optional single CORS origin for split deployments (empty = same-origin only).
    pub cors_origin: Option<String>,
    /// Trust X-Forwarded-For / X-Real-IP for client IP (login limiter + audit).
    /// Enable ONLY when all traffic arrives via your own trusted reverse proxy.
    pub trust_proxy_headers: bool,
    /// Fixed window (seconds) for the PostgreSQL login/password-change
    /// failure counters. Clamped to 60..=86400 by `from_env`.
    pub login_window_secs: u64,
    /// Failed logins per (IP, account) inside one window before that pair is
    /// throttled with 429. Never account-wide. Clamped to 1..=1000.
    pub login_account_ip_max_failures: u64,
    /// Failed logins per IP (all accounts) inside one window before 429.
    /// Clamped to 1..=100000.
    pub login_ip_max_failures: u64,
    /// Account-wide failures after which logins gain a progressive delay
    /// (delay only — a correct password still succeeds). Clamped to 0..=1000.
    pub login_delay_after_failures: u64,
    /// Cap for the progressive login delay, in milliseconds. Clamped to 0..=60000.
    pub login_delay_max_ms: u64,
    /// Failed current-password attempts per user inside one window before
    /// further changes are throttled with 429. Clamped to 1..=1000.
    pub password_change_max_failures: u64,
    /// PostgreSQL pool ceiling for the long-running server. Keep total
    /// app-pool connections across instances below the database's
    /// `max_connections`. Clamped to 1..=100 by `from_env`.
    pub db_max_connections: u64,
}

/// Placeholder substrings that must never be used as a JWT secret. Matched
/// case-insensitively so a copied `.env.example` value (or any other obvious
/// non-secret) fails fast at boot instead of silently signing sessions with a
/// publicly known key.
const JWT_SECRET_PLACEHOLDERS: &[&str] = &[
    "change_me",
    "changeme",
    "change-me",
    "placeholder",
    "example",
    "your_secret",
    "your-secret",
    "todo",
    "password",
    "letmein",
];

/// Validate a JWT signing secret: minimum length, placeholder rejection, and
/// rejection of a single repeated character.
pub fn validate_jwt_secret(secret: &str) -> Result<(), String> {
    if secret.len() < 32 {
        return Err("JWT_SECRET must be at least 32 characters".to_string());
    }
    if let Some(first) = secret.chars().next() {
        if secret.chars().all(|c| c == first) {
            return Err("JWT_SECRET must not be a single repeated character".to_string());
        }
    }
    let lower = secret.to_lowercase();
    if JWT_SECRET_PLACEHOLDERS.iter().any(|p| lower.contains(p)) {
        return Err(
            "JWT_SECRET looks like a placeholder; generate a real secret (openssl rand -hex 64)"
                .to_string(),
        );
    }
    Ok(())
}

/// Session TTL bounds in hours: at least 1, at most 72.
pub const TOKEN_TTL_MIN_HOURS: i64 = 1;
pub const TOKEN_TTL_MAX_HOURS: i64 = 72;

/// Clamp a configured session TTL into the supported range.
pub fn clamp_token_ttl(hours: i64) -> i64 {
    hours.clamp(TOKEN_TTL_MIN_HOURS, TOKEN_TTL_MAX_HOURS)
}

/// Clamp an unsigned configured value into its supported range.
pub fn clamp_bounded(value: u64, min: u64, max: u64) -> u64 {
    value.clamp(min, max)
}

/// Validate the optional single CORS origin. Credentialed CORS must never
/// use a wildcard, and an origin is exactly one `scheme://host[:port]` —
/// anything else (commas, whitespace, paths, bare `*`) is a boot error so a
/// misconfiguration cannot silently weaken the policy.
pub fn validate_cors_origin(raw: &str) -> Result<Option<String>, String> {
    let origin = raw.trim();
    if origin.is_empty() {
        return Ok(None);
    }
    let bad = |why: &str| Err(format!("invalid CORS_ORIGIN {raw:?}: {why}"));
    if origin == "*" {
        return Err(
            "CORS_ORIGIN must be a single exact origin, not '*' (credentialed CORS forbids wildcards)"
                .to_string(),
        );
    }
    if origin.contains(',') || origin.chars().any(char::is_whitespace) {
        return bad("expected exactly one origin");
    }
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .ok_or_else(|| {
            format!("invalid CORS_ORIGIN {raw:?}: must start with http:// or https://")
        })?;
    if rest.is_empty() || rest.contains('/') {
        return bad("expected scheme://host[:port] with no path");
    }
    Ok(Some(origin.to_string()))
}

/// Read an unsigned env var, falling back to `default` (with a warning) when
/// unparsable and clamping into `min..=max` when out of range.
fn bounded_env(name: &str, default: u64, min: u64, max: u64) -> u64 {
    match std::env::var(name) {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(v) => {
                let clamped = clamp_bounded(v, min, max);
                if clamped != v {
                    eprintln!("warning: {name}={v} is outside {min}..={max}; using {clamped}");
                }
                clamped
            }
            Err(_) => {
                eprintln!("warning: {name}={raw:?} is not a number; using default {default}");
                default
            }
        },
        Err(_) => default,
    }
}

impl AppConfig {
    pub fn from_env() -> Self {
        let database_url =
            std::env::var("DATABASE_URL").expect("DATABASE_URL is required (see .env.example)");
        assert!(
            !database_url.trim().is_empty(),
            "DATABASE_URL must not be empty"
        );
        let jwt_secret = std::env::var("JWT_SECRET")
            .expect("JWT_SECRET is required (generate: openssl rand -hex 64)");
        validate_jwt_secret(&jwt_secret).expect("invalid JWT_SECRET");
        let token_ttl_hours = match std::env::var("TOKEN_TTL_HOURS") {
            Ok(raw) => match raw.trim().parse::<i64>() {
                Ok(v) => {
                    let clamped = clamp_token_ttl(v);
                    if clamped != v {
                        eprintln!(
                            "warning: TOKEN_TTL_HOURS={v} is outside {TOKEN_TTL_MIN_HOURS}..={TOKEN_TTL_MAX_HOURS}; using {clamped}"
                        );
                    }
                    clamped
                }
                Err(_) => {
                    eprintln!("warning: TOKEN_TTL_HOURS={raw:?} is not a number; using default 12");
                    12
                }
            },
            Err(_) => 12,
        };
        Self {
            database_url,
            jwt_secret,
            bind_addr: std::env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".to_string()),
            frontend_dir: std::env::var("FRONTEND_DIR")
                .unwrap_or_else(|_| "./frontend".to_string()),
            cookie_secure: std::env::var("COOKIE_SECURE")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
            token_ttl_hours,
            cors_origin: validate_cors_origin(&std::env::var("CORS_ORIGIN").unwrap_or_default())
                .expect("invalid CORS_ORIGIN"),
            trust_proxy_headers: std::env::var("TRUST_PROXY_HEADERS")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
            login_window_secs: bounded_env("LOGIN_WINDOW_SECS", 900, 60, 86_400),
            login_account_ip_max_failures: bounded_env(
                "LOGIN_ACCOUNT_IP_MAX_FAILURES",
                10,
                1,
                1_000,
            ),
            login_ip_max_failures: bounded_env("LOGIN_IP_MAX_FAILURES", 50, 1, 100_000),
            login_delay_after_failures: bounded_env("LOGIN_DELAY_AFTER_FAILURES", 5, 0, 1_000),
            login_delay_max_ms: bounded_env("LOGIN_DELAY_MAX_MS", 3_000, 0, 60_000),
            password_change_max_failures: bounded_env("PASSWORD_CHANGE_MAX_FAILURES", 5, 1, 1_000),
            db_max_connections: bounded_env("DB_MAX_CONNECTIONS", 10, 1, 100),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jwt_secret_rejects_short_values() {
        assert!(validate_jwt_secret("short").is_err());
        assert!(validate_jwt_secret("").is_err());
        assert!(validate_jwt_secret("0123456789abcdef0123456789abcde").is_err());
        // 31 chars
    }

    #[test]
    fn jwt_secret_rejects_placeholders_and_degenerate_values() {
        // The exact value shipped in .env.example must be rejected if copied verbatim.
        assert!(validate_jwt_secret("CHANGE_ME_WITH_openssl_rand_hex_64_OUTPUT").is_err());
        assert!(validate_jwt_secret("please-change_me-now-0123456789abcdef0123").is_err());
        assert!(validate_jwt_secret("xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx").is_err());
        assert!(validate_jwt_secret("your-secret-here-your-secret-here-00").is_err());
    }

    #[test]
    fn jwt_secret_accepts_random_hex() {
        let hex64 = "9f2c41ab77d04e5c8b31a6d2f0e594c7b8a1d3e6f5024938174655a0b1c2d3e4f50a";
        assert_eq!(hex64.len(), 68);
        assert!(validate_jwt_secret(hex64).is_ok());
        // CI test secrets must keep passing validation.
        assert!(validate_jwt_secret("ci-integration-secret-not-a-real-secret").is_ok());
        assert!(validate_jwt_secret("e2e-secret-not-a-real-secret-0123456789abcdef").is_ok());
    }

    #[test]
    fn cors_origin_validation() {
        assert_eq!(validate_cors_origin("").unwrap(), None);
        assert_eq!(validate_cors_origin("   ").unwrap(), None);
        assert_eq!(
            validate_cors_origin("https://app.example.com").unwrap(),
            Some("https://app.example.com".to_string())
        );
        assert_eq!(
            validate_cors_origin("http://localhost:8080").unwrap(),
            Some("http://localhost:8080".to_string())
        );
        // Wildcard and multi-origin values are boot errors, never silently used.
        assert!(validate_cors_origin("*").is_err());
        assert!(validate_cors_origin("https://a.com,https://b.com").is_err());
        assert!(validate_cors_origin("https://a.com https://b.com").is_err());
        assert!(validate_cors_origin("example.com").is_err());
        assert!(validate_cors_origin("https://a.com/path").is_err());
        assert!(validate_cors_origin("ftp://a.com").is_err());
    }

    #[test]
    fn bounded_values_are_clamped() {
        assert_eq!(clamp_bounded(0, 60, 86_400), 60);
        assert_eq!(clamp_bounded(900, 60, 86_400), 900);
        assert_eq!(clamp_bounded(999_999, 60, 86_400), 86_400);
        assert_eq!(clamp_bounded(0, 0, 1_000), 0);
        assert_eq!(clamp_bounded(10_000, 1, 1_000), 1_000);
    }

    #[test]
    fn token_ttl_is_clamped() {
        assert_eq!(clamp_token_ttl(-5), TOKEN_TTL_MIN_HOURS);
        assert_eq!(clamp_token_ttl(0), TOKEN_TTL_MIN_HOURS);
        assert_eq!(clamp_token_ttl(1), 1);
        assert_eq!(clamp_token_ttl(12), 12);
        assert_eq!(clamp_token_ttl(72), 72);
        assert_eq!(clamp_token_ttl(9999), TOKEN_TTL_MAX_HOURS);
    }
}
