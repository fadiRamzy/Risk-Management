//! Shared application state + the PostgreSQL-backed login/password-change
//! rate limiter.
//!
//! Counters live in the `login_attempts` table (migration 20261229000006) and
//! are incremented with a single atomic upsert, so limits hold across
//! restarts, concurrent requests, and multiple app instances — no external
//! infrastructure required. Resetting a counter is an UPDATE (failures = 0),
//! never a DELETE, matching the staging privilege model for `risk_app`.
//!
//! Subjects (see the migration for the full model):
//! - `ip` / `account_ip`: hard-throttled with 429 + Retry-After, but only
//!   when a trustworthy client IP is available (proxy headers trusted). An
//!   unknown/shared IP is never used as a bucket, and submitting someone's
//!   email address alone can never hard-lock that account.
//! - `account`: progressive delay only (capped), applied regardless of
//!   source IP. A correct password still succeeds after the bounded delay,
//!   and a successful login clears the counters (recovery path).
//! - `password_change`: failed current-password attempts per user; the
//!   authorized admin password reset clears it.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::{
    config::AppConfig,
    error::{ApiError, ApiResult},
};

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<AppConfig>,
}

const SUBJ_IP: &str = "ip";
const SUBJ_ACCOUNT_IP: &str = "account_ip";
const SUBJ_ACCOUNT: &str = "account";
const SUBJ_PASSWORD_CHANGE: &str = "password_change";

/// Outcome of the pre-login throttle check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginGate {
    /// Proceed; sleep `delay_ms` first when non-zero.
    Allow { delay_ms: u64 },
    /// Reject with 429 + Retry-After (per-IP or per-IP+account scope only).
    Limited {
        retry_after_secs: u64,
        reason: &'static str,
    },
}

/// Progressive delay ladder: no delay until failures exceed `delay_after`,
/// then 250ms doubling per extra failure, capped at `max_ms`.
pub fn progressive_delay_ms(failures: u64, delay_after: u64, max_ms: u64) -> u64 {
    if max_ms == 0 || failures <= delay_after {
        return 0;
    }
    let steps = (failures - delay_after - 1).min(16) as u32;
    250u64.checked_shl(steps).unwrap_or(u64::MAX).min(max_ms)
}

/// Whether `ip` may key IP-scoped buckets. The literal "unknown" (no trusted
/// proxy headers) is never a shared bucket.
fn ip_has_bucket(ip: &str) -> bool {
    !ip.is_empty() && ip != "unknown"
}

fn account_ip_key(ip: &str, email: &str) -> String {
    format!("{ip}|{}", email.to_lowercase())
}

/// Effective counter state inside the current fixed window.
struct Counter {
    failures: u64,
    /// Window start when the window is still active.
    window_start: Option<DateTime<Utc>>,
}

impl AppState {
    pub fn new(pool: PgPool, config: AppConfig) -> Self {
        Self {
            pool,
            config: Arc::new(config),
        }
    }

    fn window(&self) -> chrono::Duration {
        chrono::Duration::seconds(self.config.login_window_secs as i64)
    }

    fn retry_after_secs(&self, window_start: DateTime<Utc>) -> u64 {
        let remaining = (window_start + self.window() - Utc::now()).num_seconds();
        remaining.max(1) as u64
    }

    async fn counter(&self, subject_type: &str, subject_key: &str) -> ApiResult<Counter> {
        let row = sqlx::query(
            "SELECT failures, window_start FROM login_attempts \
             WHERE subject_type = $1 AND subject_key = $2",
        )
        .bind(subject_type)
        .bind(subject_key)
        .fetch_optional(&self.pool)
        .await
        .map_err(ApiError::from)?;
        match row {
            None => Ok(Counter {
                failures: 0,
                window_start: None,
            }),
            Some(row) => {
                let window_start: DateTime<Utc> =
                    row.try_get("window_start").map_err(ApiError::from)?;
                if window_start + self.window() <= Utc::now() {
                    // Expired window: counts as zero until the next failure
                    // atomically reopens it.
                    Ok(Counter {
                        failures: 0,
                        window_start: None,
                    })
                } else {
                    let failures: i32 = row.try_get("failures").map_err(ApiError::from)?;
                    Ok(Counter {
                        failures: failures.max(0) as u64,
                        window_start: Some(window_start),
                    })
                }
            }
        }
    }

    /// Atomically increment a counter (single upsert; concurrent increments
    /// serialize on the row, so no failure is ever lost). Returns the new
    /// in-window failure count.
    async fn record_failure(&self, subject_type: &str, subject_key: &str) -> ApiResult<u64> {
        let row = sqlx::query(
            "INSERT INTO login_attempts (subject_type, subject_key, failures, window_start, updated_at) \
             VALUES ($1, $2, 1, now(), now()) \
             ON CONFLICT (subject_type, subject_key) DO UPDATE SET \
               failures = CASE WHEN login_attempts.window_start <= now() - make_interval(secs => $3) \
                               THEN 1 ELSE login_attempts.failures + 1 END, \
               window_start = CASE WHEN login_attempts.window_start <= now() - make_interval(secs => $3) \
                                   THEN now() ELSE login_attempts.window_start END, \
               updated_at = now() \
             RETURNING failures",
        )
        .bind(subject_type)
        .bind(subject_key)
        .bind(self.config.login_window_secs as f64)
        .fetch_one(&self.pool)
        .await
        .map_err(ApiError::from)?;
        let failures: i32 = row.try_get("failures").map_err(ApiError::from)?;
        Ok(failures.max(0) as u64)
    }

    /// Reset counters by UPDATE (never DELETE — see migration 000006).
    /// Best-effort: failures are logged without subject keys (emails/IPs).
    async fn reset_subjects(&self, subjects: &[(&str, String)]) {
        for (subject_type, subject_key) in subjects {
            let res = sqlx::query(
                "UPDATE login_attempts SET failures = 0, window_start = now(), updated_at = now() \
                 WHERE subject_type = $1 AND subject_key = $2",
            )
            .bind(subject_type)
            .bind(subject_key)
            .execute(&self.pool)
            .await;
            if let Err(err) = res {
                tracing::error!(subject_type = %subject_type, error = %err, "rate limiter counter reset failed");
            }
        }
    }

    fn login_subjects(&self, ip: &str, email: &str) -> Vec<(&'static str, String)> {
        let mut subjects = vec![(SUBJ_ACCOUNT, email.to_lowercase())];
        if ip_has_bucket(ip) {
            subjects.push((SUBJ_IP, ip.to_string()));
            subjects.push((SUBJ_ACCOUNT_IP, account_ip_key(ip, email)));
        }
        subjects
    }

    /// Pre-login check: hard 429 only for per-IP / per-(IP,account) scopes;
    /// otherwise a possible progressive delay from account-wide failures.
    pub async fn login_gate(&self, ip: &str, email: &str) -> ApiResult<LoginGate> {
        let known = ip_has_bucket(ip);
        let account_ip = if known {
            self.counter(SUBJ_ACCOUNT_IP, &account_ip_key(ip, email))
                .await?
        } else {
            Counter {
                failures: 0,
                window_start: None,
            }
        };
        if let Some(window_start) = account_ip.window_start {
            if account_ip.failures >= self.config.login_account_ip_max_failures {
                return Ok(LoginGate::Limited {
                    retry_after_secs: self.retry_after_secs(window_start),
                    reason: "account_ip",
                });
            }
        }
        if known {
            let ip_counter = self.counter(SUBJ_IP, ip).await?;
            if let Some(window_start) = ip_counter.window_start {
                if ip_counter.failures >= self.config.login_ip_max_failures {
                    return Ok(LoginGate::Limited {
                        retry_after_secs: self.retry_after_secs(window_start),
                        reason: "ip",
                    });
                }
            }
        }
        let account = self.counter(SUBJ_ACCOUNT, &email.to_lowercase()).await?;
        let failures = account.failures.max(account_ip.failures);
        let delay_ms = progressive_delay_ms(
            failures,
            self.config.login_delay_after_failures,
            self.config.login_delay_max_ms,
        );
        Ok(LoginGate::Allow { delay_ms })
    }

    /// Record one failed login against every applicable subject.
    pub async fn record_login_failure(&self, ip: &str, email: &str) -> ApiResult<()> {
        for (subject_type, subject_key) in self.login_subjects(ip, email) {
            self.record_failure(subject_type, &subject_key).await?;
        }
        Ok(())
    }

    /// A successful login clears this IP's and the account's failure history:
    /// legitimate authentication is the recovery path from throttling.
    pub async fn clear_login_failures(&self, ip: &str, email: &str) {
        let subjects = self.login_subjects(ip, email);
        self.reset_subjects(&subjects).await;
    }

    /// Clear the account-wide login counter (admin password reset recovery).
    pub async fn clear_account_failures(&self, email: &str) {
        self.reset_subjects(&[(SUBJ_ACCOUNT, email.to_lowercase())])
            .await;
    }

    /// Seconds to wait before another password-change attempt is allowed,
    /// or None when the user is below the failure threshold.
    pub async fn password_change_retry_after(&self, user_id: Uuid) -> ApiResult<Option<u64>> {
        let counter = self
            .counter(SUBJ_PASSWORD_CHANGE, &user_id.to_string())
            .await?;
        match counter.window_start {
            Some(window_start) if counter.failures >= self.config.password_change_max_failures => {
                Ok(Some(self.retry_after_secs(window_start)))
            }
            _ => Ok(None),
        }
    }

    pub async fn record_password_change_failure(&self, user_id: Uuid) -> ApiResult<()> {
        self.record_failure(SUBJ_PASSWORD_CHANGE, &user_id.to_string())
            .await?;
        Ok(())
    }

    pub async fn clear_password_change_failures(&self, user_id: Uuid) {
        self.reset_subjects(&[(SUBJ_PASSWORD_CHANGE, user_id.to_string())])
            .await;
    }
}

/// Client IP for rate-limiting/audit. Proxy headers are honored ONLY when
/// `trust_proxy_headers` is enabled (i.e. deployed behind a trusted proxy that
/// strips/sets them); otherwise returns "unknown" so direct clients cannot spoof.
pub fn client_ip(headers: &axum::http::HeaderMap, trust_proxy_headers: bool) -> String {
    if !trust_proxy_headers {
        return "unknown".to_string();
    }
    if let Some(v) = headers.get("x-forwarded-for") {
        if let Ok(s) = v.to_str() {
            // Take the LAST entry: proxies that append (rather than overwrite)
            // put the address they actually observed last, while the first
            // entry is whatever the client claimed. With an overwriting
            // proxy there is exactly one entry, so this is equivalent.
            if let Some(last) = s.rsplit(',').next() {
                let ip = last.trim();
                if !ip.is_empty() {
                    return ip.chars().take(64).collect();
                }
            }
        }
    }
    if let Some(v) = headers.get("x-real-ip") {
        if let Ok(s) = v.to_str() {
            let ip = s.trim();
            if !ip.is_empty() {
                return ip.chars().take(64).collect();
            }
        }
    }
    "unknown".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progressive_delay_ladder() {
        // No delay at/below the threshold, then doubling from 250ms, capped.
        assert_eq!(progressive_delay_ms(0, 5, 3_000), 0);
        assert_eq!(progressive_delay_ms(5, 5, 3_000), 0);
        assert_eq!(progressive_delay_ms(6, 5, 3_000), 250);
        assert_eq!(progressive_delay_ms(7, 5, 3_000), 500);
        assert_eq!(progressive_delay_ms(8, 5, 3_000), 1_000);
        assert_eq!(progressive_delay_ms(9, 5, 3_000), 2_000);
        assert_eq!(progressive_delay_ms(10, 5, 3_000), 3_000);
        assert_eq!(progressive_delay_ms(500, 5, 3_000), 3_000);
        // Disabled cap and zero threshold behave sensibly.
        assert_eq!(progressive_delay_ms(50, 5, 0), 0);
        assert_eq!(progressive_delay_ms(1, 0, 3_000), 250);
        assert_eq!(progressive_delay_ms(0, 0, 3_000), 0);
    }

    #[test]
    fn unknown_ip_has_no_bucket() {
        assert!(!ip_has_bucket("unknown"));
        assert!(!ip_has_bucket(""));
        assert!(ip_has_bucket("203.0.113.7"));
        assert!(ip_has_bucket("2001:db8::1"));
    }

    #[test]
    fn client_ip_trust_rules() {
        use axum::http::{HeaderMap, HeaderValue};
        let headers = |pairs: &[(&str, &str)]| {
            let mut map = HeaderMap::new();
            for (k, v) in pairs {
                map.insert(
                    axum::http::HeaderName::from_bytes(k.as_bytes()).expect("header name"),
                    HeaderValue::from_str(v).expect("header value"),
                );
            }
            map
        };
        // Untrusted: proxy headers ignored entirely.
        let h = headers(&[("x-forwarded-for", "203.0.113.7")]);
        assert_eq!(client_ip(&h, false), "unknown");
        // Trusted + single entry.
        assert_eq!(client_ip(&h, true), "203.0.113.7");
        // Trusted + chain: last entry wins (first is client-spoofable).
        let h = headers(&[("x-forwarded-for", "198.51.100.9, 203.0.113.7, 192.0.2.1")]);
        assert_eq!(client_ip(&h, true), "192.0.2.1");
        // Trusted + X-Real-IP fallback and whitespace trimming.
        let h = headers(&[("x-real-ip", "  203.0.113.9 ")]);
        assert_eq!(client_ip(&h, true), "203.0.113.9");
        // Trusted but empty XFF entries fall back to X-Real-IP, then unknown.
        let h = headers(&[("x-forwarded-for", " , "), ("x-real-ip", "203.0.113.10")]);
        assert_eq!(client_ip(&h, true), "203.0.113.10");
        let h = headers(&[]);
        assert_eq!(client_ip(&h, true), "unknown");
    }

    #[test]
    fn account_ip_key_is_lowercased() {
        assert_eq!(
            account_ip_key("203.0.113.7", "User@Cash-EG.org"),
            "203.0.113.7|user@cash-eg.org"
        );
    }
}
