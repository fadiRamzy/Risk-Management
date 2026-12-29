//! Audit log + ticket activity writers. Ticket actions call these inside the same
//! transaction as the ticket update, so history can never diverge from state.
//!
//! Read access (`list_audit_logs`) is restricted to the Risk Department
//! Manager. Audit rows are append-only at the database layer (see migrations
//! 20261229000003/000004); nothing in this module updates or deletes them.

use axum::{
    extract::{Query, State},
    Json,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use crate::{
    auth::AuthUser,
    error::{ApiError, ApiResult},
    geo::require_department_manager,
    state::AppState,
};

async fn insert_audit(
    conn: &mut PgConnection,
    user_id: Option<Uuid>,
    action: &str,
    entity_type: &str,
    entity_id: &str,
    details: &Value,
    ip: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_logs (user_id, action, entity_type, entity_id, details, ip_address) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(user_id)
    .bind(action)
    .bind(entity_type)
    .bind(entity_id)
    .bind(details.clone())
    .bind(ip)
    .execute(conn)
    .await?;
    Ok(())
}

/// Write an audit row on its own connection (auth events, user administration).
pub async fn record(
    pool: &PgPool,
    user_id: Option<Uuid>,
    action: &str,
    entity_type: &str,
    entity_id: &str,
    details: Value,
    ip: &str,
) -> Result<(), sqlx::Error> {
    let mut conn = pool.acquire().await?;
    insert_audit(
        &mut conn,
        user_id,
        action,
        entity_type,
        entity_id,
        &details,
        ip,
    )
    .await
}

/// Write an audit row on its own connection, logging (but never propagating)
/// a failure. Used for best-effort auth/administration events where the
/// operation itself must not fail because its audit row could not be written.
/// The log line carries only action/entity_type and the DB error — never the
/// details payload, credentials, or personal data.
pub async fn record_best_effort(
    pool: &PgPool,
    user_id: Option<Uuid>,
    action: &str,
    entity_type: &str,
    entity_id: &str,
    details: Value,
    ip: &str,
) {
    if let Err(err) = record(pool, user_id, action, entity_type, entity_id, details, ip).await {
        tracing::error!(
            audit_action = %action,
            audit_entity_type = %entity_type,
            error = %err,
            "best-effort audit write failed"
        );
    }
}

/// Write an audit row inside an existing transaction.
pub async fn record_conn(
    conn: &mut PgConnection,
    user_id: Option<Uuid>,
    action: &str,
    entity_type: &str,
    entity_id: &str,
    details: &Value,
    ip: &str,
) -> Result<(), sqlx::Error> {
    insert_audit(conn, user_id, action, entity_type, entity_id, details, ip).await
}

/// Append a chronological ticket activity row (inside the caller's transaction).
pub async fn ticket_activity(
    conn: &mut PgConnection,
    ticket_id: Uuid,
    actor_id: Uuid,
    action: &str,
    details: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO ticket_activities (ticket_id, actor_id, action, details) VALUES ($1, $2, $3, $4)",
    )
    .bind(ticket_id)
    .bind(actor_id)
    .bind(action)
    .bind(details.clone())
    .execute(conn)
    .await?;
    Ok(())
}

// ------------------------------------------------------------------ reading
//
// Department-manager-only, read-only access to the append-only audit trail.
// Filters are exact-match; pagination is keyset on (created_at, id) DESC so
// pages are stable while new rows arrive. The `details` payload is passed
// through `sanitize_details` so a future writer bug can never leak passwords,
// tokens, secrets, or hashes through this endpoint.

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    [
        "password",
        "passwd",
        "token",
        "secret",
        "hash",
        "authorization",
        "cookie",
        "credential",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Recursively drop keys that look like credentials/secrets from an audit
/// `details` payload before it leaves the server.
fn sanitize_details(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let kept = map
                .iter()
                .filter(|(k, _)| !is_sensitive_key(k))
                .map(|(k, v)| (k.clone(), sanitize_details(v)))
                .collect();
            Value::Object(kept)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_details).collect()),
        other => other.clone(),
    }
}

/// Opaque keyset cursor: `<created_at unix micros>.<id>`. Clients must treat
/// it as opaque and only pass it back verbatim.
fn encode_cursor(created_at: DateTime<Utc>, id: Uuid) -> String {
    format!("{}.{}", created_at.timestamp_micros(), id)
}

fn decode_cursor(cursor: &str) -> ApiResult<(DateTime<Utc>, Uuid)> {
    let invalid = || ApiError::bad_request("invalid audit cursor");
    let (micros, id) = cursor.split_once('.').ok_or_else(invalid)?;
    let micros: i64 = micros.parse().map_err(|_| invalid())?;
    let id: Uuid = id.parse().map_err(|_| invalid())?;
    let ts = DateTime::<Utc>::from_timestamp_micros(micros).ok_or_else(invalid)?;
    Ok((ts, id))
}

#[derive(Deserialize)]
pub struct AuditLogQuery {
    /// Actor user id (the `user_id` column of the audit row).
    pub user_id: Option<Uuid>,
    /// Exact action string, e.g. `auth_login_failed`.
    pub action: Option<String>,
    pub entity_type: Option<String>,
    pub entity_id: Option<String>,
    /// RFC 3339 timestamps (inclusive lower / exclusive upper bound).
    #[serde(rename = "from")]
    pub date_from: Option<DateTime<Utc>>,
    #[serde(rename = "to")]
    pub date_to: Option<DateTime<Utc>>,
    /// Page size (default 50, max 100).
    pub limit: Option<i64>,
    /// Opaque keyset cursor from a previous response's `next_cursor`.
    pub cursor: Option<String>,
}

fn trimmed_filter(value: &Option<String>, name: &str) -> ApiResult<Option<String>> {
    match value {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.len() > 200 {
                return Err(ApiError::bad_request(format!("{name} filter is too long")));
            }
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
    }
}

/// `GET /api/audit-logs` — list audit rows newest-first (Department Manager only).
pub async fn list_audit_logs(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<AuditLogQuery>,
) -> ApiResult<Json<Value>> {
    require_department_manager(&user)?;

    let action = trimmed_filter(&q.action, "action")?;
    let entity_type = trimmed_filter(&q.entity_type, "entity_type")?;
    let entity_id = trimmed_filter(&q.entity_id, "entity_id")?;
    if let (Some(from), Some(to)) = (q.date_from, q.date_to) {
        if from > to {
            return Err(ApiError::bad_request("from must not be after to"));
        }
    }
    let limit = q.limit.unwrap_or(50);
    if limit < 1 {
        return Err(ApiError::bad_request("limit must be at least 1"));
    }
    let limit = limit.min(100);
    let cursor = match &q.cursor {
        Some(raw) if !raw.trim().is_empty() => Some(decode_cursor(raw.trim())?),
        _ => None,
    };

    let mut builder = sqlx::QueryBuilder::new(
        "SELECT a.id, a.user_id, u.email AS actor_email, u.full_name AS actor_full_name, \
         a.action, a.entity_type, a.entity_id, a.details, a.ip_address, a.created_at \
         FROM audit_logs a LEFT JOIN users u ON u.id = a.user_id WHERE 1 = 1",
    );
    if let Some(actor) = q.user_id {
        builder
            .push(" AND a.user_id = ")
            .push_bind(actor)
            .push(" ");
    }
    if let Some(action) = &action {
        builder
            .push(" AND a.action = ")
            .push_bind(action.clone())
            .push(" ");
    }
    if let Some(entity_type) = &entity_type {
        builder
            .push(" AND a.entity_type = ")
            .push_bind(entity_type.clone())
            .push(" ");
    }
    if let Some(entity_id) = &entity_id {
        builder
            .push(" AND a.entity_id = ")
            .push_bind(entity_id.clone())
            .push(" ");
    }
    if let Some(from) = q.date_from {
        builder
            .push(" AND a.created_at >= ")
            .push_bind(from)
            .push(" ");
    }
    if let Some(to) = q.date_to {
        builder
            .push(" AND a.created_at < ")
            .push_bind(to)
            .push(" ");
    }
    if let Some((ts, id)) = cursor {
        builder
            .push(" AND (a.created_at, a.id) < (")
            .push_bind(ts)
            .push(", ")
            .push_bind(id)
            .push(") ");
    }
    // Fetch one extra row to know whether another page exists.
    builder
        .push(" ORDER BY a.created_at DESC, a.id DESC LIMIT ")
        .push_bind(limit + 1);
    let rows = builder
        .build()
        .fetch_all(&state.pool)
        .await
        .map_err(ApiError::from)?;

    let has_more = rows.len() as i64 > limit;
    let page = &rows[..usize::try_from(limit).unwrap_or(rows.len()).min(rows.len())];
    let next_cursor = if has_more {
        page.last().and_then(|row| {
            let created_at: DateTime<Utc> = row.try_get("created_at").ok()?;
            let id: Uuid = row.try_get("id").ok()?;
            Some(encode_cursor(created_at, id))
        })
    } else {
        None
    };

    let logs: Vec<Value> = page
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<Uuid, _>("id").unwrap_or_default(),
                "user_id": row.try_get::<Option<Uuid>, _>("user_id").unwrap_or(None),
                "actor_email": row.try_get::<Option<String>, _>("actor_email").unwrap_or(None),
                "actor_full_name": row.try_get::<Option<String>, _>("actor_full_name").unwrap_or(None),
                "action": row.try_get::<String, _>("action").unwrap_or_default(),
                "entity_type": row.try_get::<String, _>("entity_type").unwrap_or_default(),
                "entity_id": row.try_get::<String, _>("entity_id").unwrap_or_default(),
                "details": sanitize_details(&row.try_get::<Value, _>("details").unwrap_or(Value::Null)),
                "ip_address": row.try_get::<String, _>("ip_address").unwrap_or_default(),
                "created_at": row.try_get::<DateTime<Utc>, _>("created_at").map(|t| t.to_rfc3339()).unwrap_or_default(),
            })
        })
        .collect();

    Ok(Json(json!({ "logs": logs, "next_cursor": next_cursor })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_details_drops_credential_keys_recursively() {
        let payload = json!({
            "email": "user@test.local",
            "password": "should-not-survive",
            "nested": { "auth_token": "x", "keep": 1, "items": [{ "password_hash": "y" }, 2] },
            "role": "risk_officer"
        });
        let cleaned = sanitize_details(&payload);
        let text = cleaned.to_string();
        assert!(!text.contains("should-not-survive"));
        assert!(!text.contains("password"));
        assert!(!text.contains("auth_token"));
        assert_eq!(cleaned["email"], "user@test.local");
        assert_eq!(cleaned["role"], "risk_officer");
        assert_eq!(cleaned["nested"]["keep"], 1);
        assert_eq!(cleaned["nested"]["items"][1], 2);
    }

    #[test]
    fn cursor_roundtrip_and_validation() {
        let ts = DateTime::<Utc>::from_timestamp_micros(1_700_000_000_123_456).expect("ts");
        let id = Uuid::from_u128(42);
        let encoded = encode_cursor(ts, id);
        let (decoded_ts, decoded_id) = decode_cursor(&encoded).expect("decode");
        assert_eq!(decoded_ts, ts);
        assert_eq!(decoded_id, id);
        assert!(decode_cursor("garbage").is_err());
        assert!(decode_cursor("notanumber.123e4567-e89b-12d3-a456-426614174000").is_err());
        assert!(decode_cursor("123.not-a-uuid").is_err());
        assert!(decode_cursor("").is_err());
    }
}
