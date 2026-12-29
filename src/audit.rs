//! Audit log + ticket activity writers. Ticket actions call these inside the same
//! transaction as the ticket update, so history can never diverge from state.

use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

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
