//! Shared application state + a small in-process login rate limiter.
//! The limiter is best-effort for a single instance; production deployments should
//! also rate-limit at the reverse proxy (see docs/ARCHITECTURE_AND_INTEGRATION_PLAN.md).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use sqlx::PgPool;

use crate::config::AppConfig;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<AppConfig>,
    login_attempts: Arc<Mutex<HashMap<String, (u32, Instant)>>>,
}

const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);
const LOGIN_MAX_FAILURES: u32 = 10;

impl AppState {
    pub fn new(pool: PgPool, config: AppConfig) -> Self {
        Self {
            pool,
            config: Arc::new(config),
            login_attempts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Returns false when this ip+email pair is temporarily blocked.
    pub fn login_allowed(&self, ip: &str, email: &str) -> bool {
        let key = format!("{ip}|{}", email.to_lowercase());
        let guard = self
            .login_attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match guard.get(&key) {
            Some((count, since))
                if *count >= LOGIN_MAX_FAILURES && since.elapsed() < LOGIN_WINDOW =>
            {
                false
            }
            _ => true,
        }
    }

    pub fn login_failed(&self, ip: &str, email: &str) {
        let key = format!("{ip}|{}", email.to_lowercase());
        let mut guard = self
            .login_attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(key).or_insert((0, Instant::now()));
        if entry.1.elapsed() >= LOGIN_WINDOW {
            *entry = (0, Instant::now());
        }
        entry.0 += 1;
    }

    pub fn login_succeeded(&self, ip: &str, email: &str) {
        let key = format!("{ip}|{}", email.to_lowercase());
        self.login_attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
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
            if let Some(first) = s.split(',').next() {
                return first.trim().chars().take(64).collect();
            }
        }
    }
    if let Some(v) = headers.get("x-real-ip") {
        if let Ok(s) = v.to_str() {
            return s.trim().chars().take(64).collect();
        }
    }
    "unknown".to_string()
}
