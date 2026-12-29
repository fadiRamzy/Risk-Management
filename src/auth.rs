//! Authentication: Argon2id password hashing, JWT sessions in an HttpOnly cookie
//! (Bearer token also accepted for API clients), and the `AuthUser` extractor.
//! Authorization decisions live in `authz.rs` / `tickets.rs`; this module only
//! establishes *who* the caller is. No e-mail integration of any kind.

use argon2::{
    password_hash::{rand_core::OsRng, PasswordHasher, PasswordVerifier, SaltString},
    Argon2, PasswordHash,
};
use axum::{
    extract::{FromRequestParts, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::{
    audit,
    authz::{GeoScope, Role},
    error::{ApiError, ApiResult},
    state::{client_ip, AppState, LoginGate},
};

pub const SESSION_COOKIE: &str = "risk_session";
pub const MIN_PASSWORD_LEN: usize = 10;

/// Valid-format Argon2id hash of a random dummy password. Verified (and discarded)
/// on the unknown-user login path so response timing does not reveal whether an
/// email account exists. The dummy password itself is never issued to anyone.
const DUMMY_PASSWORD_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$xhBIjX7eiXkjVFbQClbvPg$1E4GsgxoWGm/vaJXgGrIJu0bEfZ8SKI2B332r6FZTJw";

// ---------------------------------------------------------------- passwords
pub fn hash_password(password: &str) -> ApiResult<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| ApiError::internal("password hashing failed"))
}

pub fn verify_password(password: &str, stored_hash: &str) -> bool {
    let parsed = match PasswordHash::new(stored_hash) {
        Ok(p) => p,
        Err(_) => return false,
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn assert_password_policy(password: &str) -> ApiResult<()> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(ApiError::bad_request(format!(
            "password must be at least {MIN_PASSWORD_LEN} characters"
        )));
    }
    Ok(())
}

/// Minimal e-mail-as-username validation (this is an identifier, not a mailbox).
pub fn validate_email(email: &str) -> ApiResult<String> {
    let cleaned = email.trim().to_lowercase();
    let ok = cleaned.len() >= 5
        && cleaned.len() <= 254
        && cleaned.contains('@')
        && cleaned
            .rsplit('@')
            .next()
            .is_some_and(|domain| domain.contains('.') && !domain.starts_with('.'))
        && !cleaned.contains(char::is_whitespace);
    if !ok {
        return Err(ApiError::bad_request("invalid email address"));
    }
    Ok(cleaned)
}

// ---------------------------------------------------------------- JWT session
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub email: String,
    pub role: String,
    pub tv: i64,
    pub exp: usize,
    pub iat: usize,
    pub jti: String,
}

pub fn issue_token(
    state: &AppState,
    user_id: Uuid,
    email: &str,
    role: Role,
    token_version: i32,
) -> ApiResult<String> {
    let now = Utc::now().timestamp();
    let claims = Claims {
        sub: user_id.to_string(),
        email: email.to_string(),
        role: role.as_str().to_string(),
        tv: token_version as i64,
        exp: (now + state.config.token_ttl_hours * 3600) as usize,
        iat: now as usize,
        jti: Uuid::new_v4().to_string(),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(state.config.jwt_secret.as_bytes()),
    )
    .map_err(|_| ApiError::internal("failed to issue session token"))
}

fn verify_token(state: &AppState, token: &str) -> ApiResult<Claims> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = true;
    decode::<Claims>(
        token,
        &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
        &validation,
    )
    .map(|data| data.claims)
    .map_err(|_| ApiError::unauthorized("invalid or expired session"))
}

pub fn session_cookie_header(state: &AppState, token: &str) -> HeaderValue {
    let max_age = state.config.token_ttl_hours * 3600;
    let mut value =
        format!("{SESSION_COOKIE}={token}; HttpOnly; Path=/; SameSite=Lax; Max-Age={max_age}");
    if state.config.cookie_secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value)
        .unwrap_or_else(|_| HeaderValue::from_static("risk_session=; HttpOnly; Path=/"))
}

pub fn clear_cookie_header(state: &AppState) -> HeaderValue {
    let mut value = format!("{SESSION_COOKIE}=; HttpOnly; Path=/; SameSite=Lax; Max-Age=0");
    if state.config.cookie_secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value)
        .unwrap_or_else(|_| HeaderValue::from_static("risk_session=; HttpOnly; Path=/; Max-Age=0"))
}

fn token_from_headers(headers: &HeaderMap) -> Option<String> {
    if let Some(v) = headers.get(axum::http::header::AUTHORIZATION) {
        if let Ok(s) = v.to_str() {
            if let Some(tok) = s.strip_prefix("Bearer ") {
                return Some(tok.trim().to_string());
            }
        }
    }
    if let Some(v) = headers.get(axum::http::header::COOKIE) {
        if let Ok(s) = v.to_str() {
            for part in s.split(';') {
                let part = part.trim();
                if let Some(tok) = part.strip_prefix(&format!("{SESSION_COOKIE}=")) {
                    return Some(tok.trim().to_string());
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------- AuthUser
#[derive(Clone, Debug)]
pub struct AuthUser {
    pub id: Uuid,
    pub email: String,
    pub full_name: String,
    pub role: Role,
    pub scope_mode: String,
    pub token_version: i32,
    /// True when an administrator issued the current password and the user
    /// must change it before accessing any application functionality.
    pub must_change_password: bool,
}

impl AuthUser {
    pub fn is_officer(&self) -> bool {
        self.role.is_officer()
    }
    pub fn is_management(&self) -> bool {
        self.role.is_management()
    }
    pub fn is_national(&self) -> bool {
        self.scope_mode == "national"
    }
    pub fn public_json(&self) -> Value {
        json!({
            "id": self.id,
            "email": self.email,
            "full_name": self.full_name,
            "role": self.role.as_str(),
            "scope_mode": self.scope_mode,
            "is_officer": self.is_officer(),
            "is_management": self.is_management(),
            "must_change_password": self.must_change_password,
        })
    }
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = token_from_headers(&parts.headers)
            .ok_or_else(|| ApiError::unauthorized("authentication required"))?;
        let claims = verify_token(state, &token)?;
        let user_id: Uuid = claims
            .sub
            .parse()
            .map_err(|_| ApiError::unauthorized("invalid session"))?;

        let row = sqlx::query(
            "SELECT id, email, full_name, role, scope_mode, is_active, token_version, \
             must_change_password FROM users WHERE id = $1",
        )
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::unauthorized("account no longer exists"))?;

        let is_active: bool = row.try_get("is_active").map_err(ApiError::from)?;
        let token_version: i32 = row.try_get("token_version").map_err(ApiError::from)?;
        if !is_active || claims.tv != token_version as i64 {
            return Err(ApiError::unauthorized("session has been revoked"));
        }
        let role_str: String = row.try_get("role").map_err(ApiError::from)?;
        let role = Role::parse(&role_str).ok_or_else(|| ApiError::internal("corrupt user role"))?;

        let must_change_password: bool = row
            .try_get("must_change_password")
            .map_err(ApiError::from)?;
        if must_change_password && !must_change_allows_path(parts.uri.path()) {
            return Err(ApiError::password_change_required(
                "password change required before using the platform",
            ));
        }

        Ok(AuthUser {
            id: user_id,
            email: row.try_get("email").map_err(ApiError::from)?,
            full_name: row.try_get("full_name").map_err(ApiError::from)?,
            role,
            scope_mode: row.try_get("scope_mode").map_err(ApiError::from)?,
            token_version,
            must_change_password,
        })
    }
}

/// Paths a must-change-password session may still use: inspect identity,
/// sign out, or complete the mandatory change. Everything else (including
/// user administration and all ticket/report functionality) is rejected
/// server-side by the extractor above.
pub fn must_change_allows_path(path: &str) -> bool {
    matches!(
        path,
        "/api/auth/change-password" | "/api/auth/logout" | "/api/auth/me"
    )
}

/// Load a user's geographic scopes (used for management visibility checks).
pub async fn load_user_scopes(pool: &sqlx::PgPool, user_id: Uuid) -> ApiResult<Vec<GeoScope>> {
    let rows = sqlx::query(
        "SELECT governorate_id, region_id, branch_id FROM user_scopes WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    let mut scopes = Vec::with_capacity(rows.len());
    for row in &rows {
        scopes.push(GeoScope {
            governorate_id: row.try_get("governorate_id").map_err(ApiError::from)?,
            region_id: row.try_get("region_id").map_err(ApiError::from)?,
            branch_id: row.try_get("branch_id").map_err(ApiError::from)?,
        });
    }
    Ok(scopes)
}

// ---------------------------------------------------------------- handlers
#[derive(Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> ApiResult<Response> {
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    let email = req.email.trim().to_lowercase();
    if email.is_empty() || req.password.is_empty() {
        return Err(ApiError::bad_request("email and password are required"));
    }
    // PostgreSQL-backed throttling: hard 429 only for per-IP scopes (never a
    // shared "unknown" bucket, never account-wide from email submissions);
    // account-wide failures add a bounded progressive delay instead.
    match state.login_gate(&ip, &email).await? {
        LoginGate::Limited {
            retry_after_secs,
            reason,
        } => {
            audit::record_best_effort(
                &state.pool,
                None,
                "auth_login_rate_limited",
                "user",
                "",
                json!({ "email": email, "reason": reason }),
                &ip,
            )
            .await;
            return Err(ApiError::too_many_requests_retry_after(
                "too many failed attempts; try again later",
                retry_after_secs,
            ));
        }
        LoginGate::Allow { delay_ms } if delay_ms > 0 => {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        }
        LoginGate::Allow { .. } => {}
    }

    let row = sqlx::query(
        "SELECT id, email, full_name, password_hash, role, scope_mode, is_active, \
         token_version, must_change_password FROM users WHERE lower(email) = $1",
    )
    .bind(&email)
    .fetch_optional(&state.pool)
    .await
    .map_err(ApiError::from)?;

    async fn record_login_failure(state: &AppState, ip: &str, email: &str, user_id: Option<Uuid>) {
        if let Err(err) = state.record_login_failure(ip, email).await {
            tracing::error!(error = %err, "login failure counter update failed");
        }
        audit::record_best_effort(
            &state.pool,
            user_id,
            "auth_login_failed",
            "user",
            "",
            json!({ "email": email }),
            ip,
        )
        .await;
    }

    let row = match row {
        Some(r) => r,
        None => {
            // Constant-work path: verify against a dummy hash so timing does not
            // reveal whether the account exists. Result intentionally discarded.
            let _ = verify_password(&req.password, DUMMY_PASSWORD_HASH);
            record_login_failure(&state, &ip, &email, None).await;
            return Err(ApiError::unauthorized("invalid email or password"));
        }
    };
    let user_id: Uuid = row.try_get("id").map_err(ApiError::from)?;
    let is_active: bool = row.try_get("is_active").map_err(ApiError::from)?;
    let stored_hash: String = row.try_get("password_hash").map_err(ApiError::from)?;
    if !is_active || !verify_password(&req.password, &stored_hash) {
        record_login_failure(&state, &ip, &email, Some(user_id)).await;
        return Err(ApiError::unauthorized("invalid email or password"));
    }

    // Successful authentication clears the failure history for this
    // account/IP pair: the recovery path out of any throttle/delay.
    state.clear_login_failures(&ip, &email).await;
    let role_str: String = row.try_get("role").map_err(ApiError::from)?;
    let role = Role::parse(&role_str).ok_or_else(|| ApiError::internal("corrupt user role"))?;
    let token_version: i32 = row.try_get("token_version").map_err(ApiError::from)?;
    let user_email: String = row.try_get("email").map_err(ApiError::from)?;
    let token = issue_token(&state, user_id, &user_email, role, token_version)?;

    audit::record_best_effort(
        &state.pool,
        Some(user_id),
        "auth_login",
        "user",
        &user_id.to_string(),
        json!({}),
        &ip,
    )
    .await;

    let user = AuthUser {
        id: user_id,
        email: user_email,
        full_name: row.try_get("full_name").map_err(ApiError::from)?,
        role,
        scope_mode: row.try_get("scope_mode").map_err(ApiError::from)?,
        token_version,
        must_change_password: row
            .try_get("must_change_password")
            .map_err(ApiError::from)?,
    };
    let mut response = (
        StatusCode::OK,
        Json(json!({ "token": token, "user": user.public_json() })),
    )
        .into_response();
    response.headers_mut().append(
        axum::http::header::SET_COOKIE,
        session_cookie_header(&state, &token),
    );
    Ok(response)
}

pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
) -> ApiResult<Response> {
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    // Logout revokes ALL sessions for this user (stateless JWTs are otherwise
    // valid until expiry): bump token_version so every issued token dies here.
    let _ = sqlx::query("UPDATE users SET token_version = token_version + 1 WHERE id = $1")
        .bind(user.id)
        .execute(&state.pool)
        .await;
    audit::record_best_effort(
        &state.pool,
        Some(user.id),
        "auth_logout",
        "user",
        &user.id.to_string(),
        json!({}),
        &ip,
    )
    .await;
    let mut response = Json(json!({ "ok": true })).into_response();
    response
        .headers_mut()
        .append(axum::http::header::SET_COOKIE, clear_cookie_header(&state));
    Ok(response)
}

pub async fn me(user: AuthUser) -> Json<Value> {
    Json(user.public_json())
}

#[derive(Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

pub async fn change_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(req): Json<ChangePasswordRequest>,
) -> ApiResult<Response> {
    assert_password_policy(&req.new_password)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    let row = sqlx::query("SELECT password_hash FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_optional(&state.pool)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::not_found("user not found"))?;
    let stored: String = row.try_get("password_hash").map_err(ApiError::from)?;
    if let Some(retry_after_secs) = state.password_change_retry_after(user.id).await? {
        audit::record_best_effort(
            &state.pool,
            Some(user.id),
            "auth_password_change_rate_limited",
            "user",
            &user.id.to_string(),
            json!({}),
            &ip,
        )
        .await;
        return Err(ApiError::too_many_requests_retry_after(
            "too many failed attempts; try again later",
            retry_after_secs,
        ));
    }
    if !verify_password(&req.current_password, &stored) {
        if let Err(err) = state.record_password_change_failure(user.id).await {
            tracing::error!(error = %err, "password-change failure counter update failed");
        }
        // Failed current-password attempts are audited (details stay empty:
        // never record the attempted password itself).
        audit::record_best_effort(
            &state.pool,
            Some(user.id),
            "auth_password_change_failed",
            "user",
            &user.id.to_string(),
            json!({}),
            &ip,
        )
        .await;
        return Err(ApiError::unauthorized("current password is incorrect"));
    }
    if req.new_password == req.current_password {
        return Err(ApiError::bad_request(
            "new password must be different from the current password",
        ));
    }
    let new_hash = hash_password(&req.new_password)?;
    sqlx::query(
        "UPDATE users SET password_hash = $1, token_version = token_version + 1, \
         must_change_password = FALSE WHERE id = $2",
    )
    .bind(&new_hash)
    .bind(user.id)
    .execute(&state.pool)
    .await
    .map_err(ApiError::from)?;
    state.clear_password_change_failures(user.id).await;
    audit::record_best_effort(
        &state.pool,
        Some(user.id),
        "auth_password_changed",
        "user",
        &user.id.to_string(),
        json!({}),
        &ip,
    )
    .await;

    let mut response = Json(json!({
        "ok": true,
        "message": "password changed; please sign in again"
    }))
    .into_response();
    response
        .headers_mut()
        .append(axum::http::header::SET_COOKIE, clear_cookie_header(&state));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_roundtrip() {
        let hash = hash_password("correct horse battery staple").expect("hash");
        assert!(verify_password("correct horse battery staple", &hash));
        assert!(!verify_password("wrong password value", &hash));
        assert!(!verify_password(
            "correct horse battery staple",
            "not-a-real-hash"
        ));
    }

    #[test]
    fn must_change_allowlist_is_exactly_the_completion_paths() {
        assert!(must_change_allows_path("/api/auth/change-password"));
        assert!(must_change_allows_path("/api/auth/logout"));
        assert!(must_change_allows_path("/api/auth/me"));
        assert!(!must_change_allows_path("/api/tickets"));
        assert!(!must_change_allows_path("/api/users"));
        assert!(!must_change_allows_path("/api/audit-logs"));
        assert!(!must_change_allows_path("/api/auth/change-password/extra"));
        assert!(!must_change_allows_path("/api/auth/me/"));
        assert!(!must_change_allows_path(""));
    }

    #[test]
    fn password_policy_and_email_validation() {
        assert!(assert_password_policy("short").is_err());
        assert!(assert_password_policy("long-enough-password").is_ok());
        assert_eq!(
            validate_email("  User@Cash-EG.org ").expect("email"),
            "user@cash-eg.org"
        );
        assert!(validate_email("not-an-email").is_err());
        assert!(validate_email("a@b").is_err());
    }
}
