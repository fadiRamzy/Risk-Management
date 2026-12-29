//! Report draft/submission endpoints used by the vendored `cash` wizard through
//! `risk-bridge.js`. The server stores the engine's outputs verbatim: it performs
//! no calculations and never rewrites `plain_text` / `html_snapshot` / draft JSON.

use axum::{
    extract::{Path, State},
    http::HeaderMap,
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::{
    audit,
    auth::AuthUser,
    error::{ApiError, ApiResult},
    state::{client_ip, AppState},
    tickets::{
        assert_assigned_officer, assert_can_view, fetch_ticket, fetch_ticket_for_update,
        resolve_ticket_id,
    },
};

#[derive(Deserialize)]
pub struct DraftRequest {
    pub draft_data: Value,
}

fn require_draft_object(value: &Value) -> ApiResult<()> {
    if value.is_object() {
        Ok(())
    } else {
        Err(ApiError::bad_request("draft_data must be a JSON object"))
    }
}

/// Autosave the wizard draft (version 0) for a ticket. Assigned officer only.
pub async fn put_draft(
    State(state): State<AppState>,
    user: AuthUser,
    Path(param): Path<String>,
    Json(req): Json<DraftRequest>,
) -> ApiResult<Json<Value>> {
    require_draft_object(&req.draft_data)?;
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let ticket = fetch_ticket(&state.pool, ticket_id).await?;
    assert_assigned_officer(&user, &ticket)?;
    if ticket.is_closed() {
        return Err(ApiError::conflict(
            "ticket is closed; report can no longer be edited",
        ));
    }
    sqlx::query(
        "INSERT INTO reports (ticket_id, version, status, draft_data) VALUES ($1, 0, 'draft', $2) \
         ON CONFLICT (ticket_id, version) DO UPDATE SET draft_data = EXCLUDED.draft_data, updated_at = now()",
    )
    .bind(ticket_id)
    .bind(req.draft_data.clone())
    .execute(&state.pool)
    .await
    .map_err(ApiError::from)?;
    Ok(Json(json!({ "ok": true })))
}

/// Load the central draft (assigned officer or in-scope management).
pub async fn get_draft(
    State(state): State<AppState>,
    user: AuthUser,
    Path(param): Path<String>,
) -> ApiResult<Json<Value>> {
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let ticket = fetch_ticket(&state.pool, ticket_id).await?;
    assert_can_view(&state.pool, &user, &ticket).await?;
    let row = sqlx::query(
        "SELECT draft_data, updated_at FROM reports WHERE ticket_id = $1 AND version = 0",
    )
    .bind(ticket_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(ApiError::from)?;
    match row {
        Some(r) => Ok(Json(json!({
            "draft_data": r.try_get::<Option<Value>, _>("draft_data").map_err(ApiError::from)?,
            "updated_at": r.try_get::<Option<chrono::DateTime<Utc>>, _>("updated_at").map_err(ApiError::from)?.map(|d| d.to_rfc3339()),
        }))),
        None => Ok(Json(json!({ "draft_data": null, "updated_at": null }))),
    }
}

#[derive(Deserialize)]
pub struct SubmitReportRequest {
    pub draft_data: Option<Value>,
    pub plain_text: String,
    pub html_snapshot: Option<String>,
    pub source: Option<String>,
}

/// Submit a generated report as a new immutable version. Assigned officer only.
/// The plain text and HTML are stored exactly as the original engine produced them.
pub async fn submit_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
    Json(req): Json<SubmitReportRequest>,
) -> ApiResult<Json<Value>> {
    if req.plain_text.trim().is_empty() {
        return Err(ApiError::bad_request("plain_text is required"));
    }
    if req.plain_text.chars().count() > 500_000 {
        return Err(ApiError::bad_request("plain_text is too large"));
    }
    if let Some(draft) = &req.draft_data {
        require_draft_object(draft)?;
    }
    let html = req.html_snapshot.clone().unwrap_or_default();
    if html.chars().count() > 1_000_000 {
        return Err(ApiError::bad_request("html_snapshot is too large"));
    }
    let source = req
        .source
        .clone()
        .unwrap_or_else(|| "generated".to_string());

    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let ticket = fetch_ticket_for_update(&mut tx, ticket_id).await?;
    assert_assigned_officer(&user, &ticket)?;
    if ticket.is_closed() {
        return Err(ApiError::conflict("ticket is closed"));
    }

    // Idempotent resubmission guard (data integrity): the wizard submits the
    // same payload on both "generate" and "copy". While the ticket is already
    // `report_submitted`, a byte-identical resubmission returns the existing
    // version instead of creating a phantom duplicate. A correction request
    // moves the ticket to `correction_requested`, so genuine revised
    // submissions still create a new version.
    if ticket.status == "report_submitted" {
        let existing = sqlx::query(
            "SELECT version, plain_text, draft_data, html_snapshot FROM reports \
             WHERE ticket_id = $1 AND status = 'submitted' ORDER BY version DESC LIMIT 1",
        )
        .bind(ticket_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(ApiError::from)?;
        if let Some(row) = existing {
            let same_text: String = row.try_get("plain_text").map_err(ApiError::from)?;
            let same_draft: Option<Value> = row.try_get("draft_data").map_err(ApiError::from)?;
            let same_html: String = row.try_get("html_snapshot").map_err(ApiError::from)?;
            let version: i32 = row.try_get("version").map_err(ApiError::from)?;
            if same_text == req.plain_text && same_html == html && same_draft == req.draft_data {
                tx.commit().await.map_err(ApiError::from)?;
                let ip = client_ip(&headers, state.config.trust_proxy_headers);
                audit::record_best_effort(
                    &state.pool,
                    Some(user.id),
                    "ticket_report_submit_duplicate_ignored",
                    "ticket",
                    &ticket_id.to_string(),
                    json!({ "version": version, "source": source }),
                    &ip,
                )
                .await;
                return Ok(Json(json!({
                    "ok": true,
                    "version": version,
                    "status": "report_submitted",
                    "duplicate": true
                })));
            }
        }
    }

    let max_version: i32 =
        sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) FROM reports WHERE ticket_id = $1")
            .bind(ticket_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(ApiError::from)?;
    let new_version = (max_version + 1).max(1);

    sqlx::query(
        "UPDATE reports SET status = 'superseded' WHERE ticket_id = $1 AND status = 'submitted'",
    )
    .bind(ticket_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    sqlx::query(
        "INSERT INTO reports (ticket_id, version, status, draft_data, plain_text, html_snapshot, submitted_by, submitted_at) \
         VALUES ($1, $2, 'submitted', $3, $4, $5, $6, now())",
    )
    .bind(ticket_id)
    .bind(new_version)
    .bind(req.draft_data.clone())
    .bind(&req.plain_text)
    .bind(&html)
    .bind(user.id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    sqlx::query("UPDATE tickets SET status = 'report_submitted' WHERE id = $1")
        .bind(ticket_id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::from)?;

    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::ticket_activity(
        &mut tx,
        ticket_id,
        user.id,
        "report_submitted",
        &json!({ "version": new_version, "source": source }),
    )
    .await
    .map_err(ApiError::from)?;
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "ticket_report_submitted",
        "ticket",
        &ticket_id.to_string(),
        &json!({ "version": new_version }),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;

    Ok(Json(
        json!({ "ok": true, "version": new_version, "status": "report_submitted" }),
    ))
}

/// Latest submitted report (assigned officer or in-scope management).
pub async fn get_latest_report(
    State(state): State<AppState>,
    user: AuthUser,
    Path(param): Path<String>,
) -> ApiResult<Json<Value>> {
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let ticket = fetch_ticket(&state.pool, ticket_id).await?;
    assert_can_view(&state.pool, &user, &ticket).await?;
    let row = sqlx::query(
        "SELECT id, version, status, draft_data, plain_text, html_snapshot, submitted_by, submitted_at, created_at \
         FROM reports WHERE ticket_id = $1 AND status = 'submitted' ORDER BY version DESC LIMIT 1",
    )
    .bind(ticket_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(ApiError::from)?
    .ok_or_else(|| ApiError::not_found("no submitted report for this ticket"))?;
    Ok(Json(json!({
        "id": row.try_get::<Uuid, _>("id").map_err(ApiError::from)?,
        "ticket_id": ticket_id,
        "version": row.try_get::<i32, _>("version").map_err(ApiError::from)?,
        "status": row.try_get::<String, _>("status").map_err(ApiError::from)?,
        "draft_data": row.try_get::<Option<Value>, _>("draft_data").map_err(ApiError::from)?,
        "plain_text": row.try_get::<String, _>("plain_text").map_err(ApiError::from)?,
        "html_snapshot": row.try_get::<String, _>("html_snapshot").map_err(ApiError::from)?,
        "submitted_by": row.try_get::<Option<Uuid>, _>("submitted_by").map_err(ApiError::from)?,
        "submitted_at": row.try_get::<Option<chrono::DateTime<Utc>>, _>("submitted_at").map_err(ApiError::from)?.map(|d| d.to_rfc3339()),
        "created_at": row.try_get::<chrono::DateTime<Utc>, _>("created_at").map_err(ApiError::from)?.to_rfc3339(),
    })))
}

/// Report version history metadata (no bodies — use GET /report for the latest).
pub async fn list_reports(
    State(state): State<AppState>,
    user: AuthUser,
    Path(param): Path<String>,
) -> ApiResult<Json<Value>> {
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let ticket = fetch_ticket(&state.pool, ticket_id).await?;
    assert_can_view(&state.pool, &user, &ticket).await?;
    let rows = sqlx::query(
        "SELECT r.id, r.version, r.status, r.submitted_by, u.full_name AS submitted_by_name, \
                r.submitted_at, r.created_at, r.updated_at \
         FROM reports r LEFT JOIN users u ON u.id = r.submitted_by \
         WHERE r.ticket_id = $1 ORDER BY r.version DESC",
    )
    .bind(ticket_id)
    .fetch_all(&state.pool)
    .await
    .map_err(ApiError::from)?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").unwrap_or_default(),
                "version": r.try_get::<i32, _>("version").unwrap_or_default(),
                "status": r.try_get::<String, _>("status").unwrap_or_default(),
                "submitted_by": r.try_get::<Option<Uuid>, _>("submitted_by").unwrap_or(None),
                "submitted_by_name": r.try_get::<Option<String>, _>("submitted_by_name").unwrap_or(None),
                "submitted_at": r.try_get::<Option<chrono::DateTime<Utc>>, _>("submitted_at").map(|d| d.map(|x| x.to_rfc3339())).unwrap_or(None),
                "created_at": r.try_get::<chrono::DateTime<Utc>, _>("created_at").map(|d| d.to_rfc3339()).unwrap_or_default(),
                "updated_at": r.try_get::<chrono::DateTime<Utc>, _>("updated_at").map(|d| d.to_rfc3339()).unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({ "reports": items })))
}
