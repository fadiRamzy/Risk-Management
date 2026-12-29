//! Uniform JSON API errors: `{ "error": { "code": "...", "message": "..." } }`.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

#[derive(Debug)]
pub enum ApiError {
    BadRequest(String),
    Unauthorized(String),
    Forbidden(String),
    NotFound(String),
    Conflict(String),
    TooManyRequests(String, Option<u64>),
    PasswordChangeRequired(String),
    Internal(String),
}

impl ApiError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        ApiError::BadRequest(msg.into())
    }
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        ApiError::Unauthorized(msg.into())
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        ApiError::Forbidden(msg.into())
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        ApiError::NotFound(msg.into())
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        ApiError::Conflict(msg.into())
    }
    pub fn too_many_requests(msg: impl Into<String>) -> Self {
        ApiError::TooManyRequests(msg.into(), None)
    }
    /// 429 with a `Retry-After` header (seconds until the client may retry).
    pub fn too_many_requests_retry_after(msg: impl Into<String>, retry_after_secs: u64) -> Self {
        ApiError::TooManyRequests(msg.into(), Some(retry_after_secs.max(1)))
    }
    pub fn password_change_required(msg: impl Into<String>) -> Self {
        ApiError::PasswordChangeRequired(msg.into())
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        ApiError::Internal(msg.into())
    }

    fn code(&self) -> &'static str {
        match self {
            ApiError::BadRequest(_) => "bad_request",
            ApiError::Unauthorized(_) => "unauthorized",
            ApiError::Forbidden(_) => "forbidden",
            ApiError::NotFound(_) => "not_found",
            ApiError::Conflict(_) => "conflict",
            ApiError::TooManyRequests(_, _) => "too_many_requests",
            ApiError::PasswordChangeRequired(_) => "password_change_required",
            ApiError::Internal(_) => "internal_error",
        }
    }

    fn status(&self) -> StatusCode {
        match self {
            ApiError::BadRequest(_) => StatusCode::BAD_REQUEST,
            ApiError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            ApiError::Forbidden(_) => StatusCode::FORBIDDEN,
            ApiError::NotFound(_) => StatusCode::NOT_FOUND,
            ApiError::Conflict(_) => StatusCode::CONFLICT,
            ApiError::TooManyRequests(_, _) => StatusCode::TOO_MANY_REQUESTS,
            ApiError::PasswordChangeRequired(_) => StatusCode::FORBIDDEN,
            ApiError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn message(&self) -> &str {
        match self {
            ApiError::BadRequest(m)
            | ApiError::Unauthorized(m)
            | ApiError::Forbidden(m)
            | ApiError::NotFound(m)
            | ApiError::Conflict(m)
            | ApiError::TooManyRequests(m, _)
            | ApiError::PasswordChangeRequired(m)
            | ApiError::Internal(m) => m,
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let retry_after = match &self {
            ApiError::TooManyRequests(_, secs) => *secs,
            _ => None,
        };
        let body = json!({ "error": { "code": self.code(), "message": self.message() } });
        let mut response = (status, Json(body)).into_response();
        if let Some(secs) = retry_after {
            if let Ok(value) = axum::http::HeaderValue::from_str(&secs.to_string()) {
                response
                    .headers_mut()
                    .insert(axum::http::header::RETRY_AFTER, value);
            }
        }
        response
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        match &err {
            sqlx::Error::RowNotFound => ApiError::NotFound("record not found".into()),
            sqlx::Error::Database(db) => match db.code().as_deref() {
                Some("23505") => {
                    ApiError::Conflict("a record with the same unique value already exists".into())
                }
                Some("23503") => ApiError::BadRequest("referenced record does not exist".into()),
                Some("23514") => {
                    ApiError::BadRequest("value violates a database constraint".into())
                }
                _ => {
                    tracing::error!(error = %err, "database error");
                    ApiError::Internal("database error".into())
                }
            },
            _ => {
                tracing::error!(error = %err, "database error");
                ApiError::Internal("database error".into())
            }
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(err: serde_json::Error) -> Self {
        ApiError::BadRequest(format!("invalid JSON value: {err}"))
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// Fetch a single required row or map the absence to a 404.
pub trait OkOrNotFound<T> {
    fn ok_or_not_found(self, what: &str) -> ApiResult<T>;
}

impl<T> OkOrNotFound<T> for Option<T> {
    fn ok_or_not_found(self, what: &str) -> ApiResult<T> {
        self.ok_or_else(|| ApiError::NotFound(format!("{what} not found")))
    }
}
