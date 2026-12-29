//! Ticket lifecycle: creation, assignment, scheduling/postponement, officer
//! execution records, management review. Every state-changing action runs in one
//! transaction that also appends the ticket activity + audit rows.
//!
//! Workflow (see docs/ARCHITECTURE_AND_INTEGRATION_PLAN.md):
//! manager creates + assigns → officer records external admin approval → officer
//! records customer availability (unavailable ⇒ manager reschedules, history kept)
//! → movement/visit timestamps → report (reports.rs) → manager review/correction/
//! final evaluation amount + decision.

use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    http::StatusCode,
    Json,
};
use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use std::str::FromStr;
use uuid::Uuid;

use crate::{
    audit,
    auth::{load_user_scopes, AuthUser},
    authz::{management_can_view, Role, TicketGeo},
    error::{ApiError, ApiResult},
    geo::{opt_text, req_text},
    state::{client_ip, AppState},
};

pub const TICKET_STATUSES: [&str; 10] = [
    "new",
    "scheduled",
    "awaiting_reschedule",
    "en_route",
    "visit_in_progress",
    "visit_completed",
    "report_submitted",
    "correction_requested",
    "closed",
    "cancelled",
];

const TICKET_SELECT: &str = "\
SELECT t.id, t.public_code, t.governorate_id, t.region_id, t.branch_id, \
 t.customer_name, t.customer_phone, t.guarantor_details, t.financing_type, t.application_no, \
 CAST(t.application_amount AS TEXT) AS application_amount, \
 t.finance_purpose, t.assigned_officer_id, t.responsible_manager_id, t.created_by, t.status, \
 t.admin_approval_status, t.admin_approval_note, t.admin_approval_recorded_by, t.admin_approval_recorded_at, \
 t.availability_status, t.availability_note, t.availability_recorded_by, t.availability_recorded_at, \
 t.scheduled_visit_date, t.movement_started_at, t.visit_started_at, t.visit_completed_at, \
 t.credit_report_comment, t.review_comment, t.correction_comment, \
 CAST(t.final_evaluation_amount AS TEXT) AS final_evaluation_amount, \
 t.final_decision, t.final_decision_by, t.final_decision_at, t.created_at, t.updated_at, \
 g.name_ar AS governorate_name, r.name_ar AS region_name, b.name_ar AS branch_name, \
 ao.full_name AS assigned_officer_name, ao.email AS assigned_officer_email, \
 rm.full_name AS responsible_manager_name \
FROM tickets t \
JOIN governorates g ON g.id = t.governorate_id \
LEFT JOIN regions r ON r.id = t.region_id \
JOIN branches b ON b.id = t.branch_id \
JOIN users ao ON ao.id = t.assigned_officer_id \
JOIN users rm ON rm.id = t.responsible_manager_id";

#[derive(Clone, Debug, Serialize)]
pub struct Ticket {
    pub id: Uuid,
    pub public_code: String,
    pub governorate_id: Uuid,
    pub region_id: Option<Uuid>,
    pub branch_id: Uuid,
    pub customer_name: String,
    pub customer_phone: String,
    pub guarantor_details: Value,
    pub financing_type: String,
    pub application_no: String,
    pub application_amount: Option<String>,
    pub finance_purpose: String,
    pub assigned_officer_id: Uuid,
    pub responsible_manager_id: Uuid,
    pub created_by: Uuid,
    pub status: String,
    pub admin_approval_status: String,
    pub admin_approval_note: String,
    pub admin_approval_recorded_by: Option<Uuid>,
    pub admin_approval_recorded_at: Option<chrono::DateTime<Utc>>,
    pub availability_status: String,
    pub availability_note: String,
    pub availability_recorded_by: Option<Uuid>,
    pub availability_recorded_at: Option<chrono::DateTime<Utc>>,
    pub scheduled_visit_date: Option<NaiveDate>,
    pub movement_started_at: Option<chrono::DateTime<Utc>>,
    pub visit_started_at: Option<chrono::DateTime<Utc>>,
    pub visit_completed_at: Option<chrono::DateTime<Utc>>,
    pub credit_report_comment: String,
    pub review_comment: String,
    pub correction_comment: String,
    pub final_evaluation_amount: Option<String>,
    pub final_decision: String,
    pub final_decision_by: Option<Uuid>,
    pub final_decision_at: Option<chrono::DateTime<Utc>>,
    pub created_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
    pub governorate_name: String,
    pub region_name: Option<String>,
    pub branch_name: String,
    pub assigned_officer_name: String,
    pub assigned_officer_email: String,
    pub responsible_manager_name: String,
}

impl Ticket {
    pub fn geo(&self) -> TicketGeo {
        TicketGeo {
            governorate_id: self.governorate_id,
            region_id: self.region_id,
            branch_id: self.branch_id,
        }
    }
    pub fn is_closed(&self) -> bool {
        matches!(self.status.as_str(), "closed" | "cancelled")
    }
}

pub fn col<T>(row: &sqlx::postgres::PgRow, name: &str) -> ApiResult<T>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
{
    row.try_get(name).map_err(|e| {
        tracing::error!(error = %e, column = name, "column decode failed");
        ApiError::internal("internal data error")
    })
}

pub fn ticket_from_row(row: &sqlx::postgres::PgRow) -> ApiResult<Ticket> {
    Ok(Ticket {
        id: col(row, "id")?,
        public_code: col(row, "public_code")?,
        governorate_id: col(row, "governorate_id")?,
        region_id: col(row, "region_id")?,
        branch_id: col(row, "branch_id")?,
        customer_name: col(row, "customer_name")?,
        customer_phone: col(row, "customer_phone")?,
        guarantor_details: col(row, "guarantor_details")?,
        financing_type: col(row, "financing_type")?,
        application_no: col(row, "application_no")?,
        application_amount: col(row, "application_amount")?,
        finance_purpose: col(row, "finance_purpose")?,
        assigned_officer_id: col(row, "assigned_officer_id")?,
        responsible_manager_id: col(row, "responsible_manager_id")?,
        created_by: col(row, "created_by")?,
        status: col(row, "status")?,
        admin_approval_status: col(row, "admin_approval_status")?,
        admin_approval_note: col(row, "admin_approval_note")?,
        admin_approval_recorded_by: col(row, "admin_approval_recorded_by")?,
        admin_approval_recorded_at: col(row, "admin_approval_recorded_at")?,
        availability_status: col(row, "availability_status")?,
        availability_note: col(row, "availability_note")?,
        availability_recorded_by: col(row, "availability_recorded_by")?,
        availability_recorded_at: col(row, "availability_recorded_at")?,
        scheduled_visit_date: col(row, "scheduled_visit_date")?,
        movement_started_at: col(row, "movement_started_at")?,
        visit_started_at: col(row, "visit_started_at")?,
        visit_completed_at: col(row, "visit_completed_at")?,
        credit_report_comment: col(row, "credit_report_comment")?,
        review_comment: col(row, "review_comment")?,
        correction_comment: col(row, "correction_comment")?,
        final_evaluation_amount: col(row, "final_evaluation_amount")?,
        final_decision: col(row, "final_decision")?,
        final_decision_by: col(row, "final_decision_by")?,
        final_decision_at: col(row, "final_decision_at")?,
        created_at: col(row, "created_at")?,
        updated_at: col(row, "updated_at")?,
        governorate_name: col(row, "governorate_name")?,
        region_name: col(row, "region_name")?,
        branch_name: col(row, "branch_name")?,
        assigned_officer_name: col(row, "assigned_officer_name")?,
        assigned_officer_email: col(row, "assigned_officer_email")?,
        responsible_manager_name: col(row, "responsible_manager_name")?,
    })
}

/// Resolve a path identifier (UUID or public code like RM-2026-000123) to a ticket UUID.
pub async fn resolve_ticket_id(pool: &sqlx::PgPool, param: &str) -> ApiResult<Uuid> {
    if let Ok(id) = Uuid::parse_str(param) {
        return Ok(id);
    }
    let id: Option<Uuid> = sqlx::query_scalar("SELECT id FROM tickets WHERE public_code = $1")
        .bind(param)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::from)?;
    id.ok_or_else(|| ApiError::not_found("ticket not found"))
}

pub async fn fetch_ticket(pool: &sqlx::PgPool, id: Uuid) -> ApiResult<Ticket> {
    let row = sqlx::query(&format!("{TICKET_SELECT} WHERE t.id = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::not_found("ticket not found"))?;
    ticket_from_row(&row)
}

pub(crate) async fn fetch_ticket_for_update(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
) -> ApiResult<Ticket> {
    let row = sqlx::query(&format!("{TICKET_SELECT} WHERE t.id = $1 FOR UPDATE OF t"))
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::not_found("ticket not found"))?;
    ticket_from_row(&row)
}

// ---------------------------------------------------------------- permissions
/// Officers: only their assigned tickets. Management: national or in-scope geography.
/// Access-denied ticket lookups return 404 (not 403) so ticket codes cannot be
/// used as an existence oracle by users who have no right to see the ticket.
pub async fn assert_can_view(
    pool: &sqlx::PgPool,
    user: &AuthUser,
    ticket: &Ticket,
) -> ApiResult<()> {
    if user.is_officer() {
        if ticket.assigned_officer_id == user.id {
            return Ok(());
        }
        return Err(ApiError::not_found("ticket not found"));
    }
    if user.is_national() {
        return Ok(());
    }
    let scopes = load_user_scopes(pool, user.id).await?;
    if management_can_view(false, &scopes, &ticket.geo()) {
        Ok(())
    } else {
        Err(ApiError::not_found("ticket not found"))
    }
}

pub fn assert_assigned_officer(user: &AuthUser, ticket: &Ticket) -> ApiResult<()> {
    if user.is_officer() && ticket.assigned_officer_id == user.id {
        Ok(())
    } else {
        Err(ApiError::not_found("ticket not found"))
    }
}

pub async fn assert_management_scope(
    pool: &sqlx::PgPool,
    user: &AuthUser,
    ticket: &Ticket,
) -> ApiResult<()> {
    if !user.is_management() {
        return Err(ApiError::forbidden(
            "this action requires a management role",
        ));
    }
    assert_can_view(pool, user, ticket).await
}

fn assert_open(ticket: &Ticket) -> ApiResult<()> {
    if ticket.is_closed() {
        Err(ApiError::conflict("ticket is closed"))
    } else {
        Ok(())
    }
}

fn assert_status(ticket: &Ticket, allowed: &[&str], action: &str) -> ApiResult<()> {
    if allowed.contains(&ticket.status.as_str()) {
        Ok(())
    } else {
        Err(ApiError::conflict(format!(
            "cannot {action} while ticket status is '{}'",
            ticket.status
        )))
    }
}

// ---------------------------------------------------------------- validation helpers
/// Normalize a money input (JSON number or string like "150,000.50") to a plain
/// decimal string suitable for CAST to NUMERIC. Never used for calculations —
/// amounts are stored/displayed exactly; the reporting engine remains authoritative.
pub fn money_to_normalized(value: &Value) -> ApiResult<Option<String>> {
    match value {
        Value::Null => Ok(None),
        Value::Number(n) => Ok(Some(n.to_string())),
        Value::String(s) => {
            let cleaned: String = s.trim().chars().filter(|c| *c != ',').collect();
            if cleaned.is_empty() {
                return Ok(None);
            }
            normalize_money_str(&cleaned).map(Some)
        }
        _ => Err(ApiError::bad_request(
            "amount must be a number or numeric string",
        )),
    }
}

fn normalize_money_str(s: &str) -> ApiResult<String> {
    let (int_part, frac_part) = match s.split_once('.') {
        Some((i, f)) => (i, f),
        None => (s, ""),
    };
    if int_part.is_empty()
        || !int_part.chars().all(|c| c.is_ascii_digit())
        || frac_part.len() > 2
        || !frac_part.chars().all(|c| c.is_ascii_digit())
    {
        return Err(ApiError::bad_request("invalid amount"));
    }
    let int_trimmed = int_part.trim_start_matches('0');
    let int_out = if int_trimmed.is_empty() {
        "0"
    } else {
        int_trimmed
    };
    if frac_part.is_empty() {
        Ok(int_out.to_string())
    } else {
        Ok(format!(
            "{int_out}.{}",
            format!("{frac_part:<2}").replace(' ', "0")
        ))
    }
}

pub fn parse_date(value: &str, field: &str) -> ApiResult<NaiveDate> {
    NaiveDate::from_str(value.trim())
        .map_err(|_| ApiError::bad_request(format!("{field} must be a YYYY-MM-DD date")))
}

async fn user_role(pool: &sqlx::PgPool, id: Uuid) -> ApiResult<Option<Role>> {
    let role_str: Option<String> = sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::from)?;
    match role_str {
        Some(s) => Ok(Role::parse(&s)),
        None => Ok(None),
    }
}

fn ticket_json(ticket: &Ticket) -> ApiResult<Value> {
    serde_json::to_value(ticket).map_err(ApiError::from)
}

// ---------------------------------------------------------------- health
pub async fn health(
    State(state): State<AppState>,
) -> (axum::http::StatusCode, Json<Value>) {
    let db_ok = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.pool)
        .await
        .is_ok();
    // 503 (not 200) when degraded so Docker healthchecks, reverse proxies,
    // and load balancers stop routing to an app whose database is down.
    let status = if db_ok {
        axum::http::StatusCode::OK
    } else {
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(json!({
            "status": if db_ok { "ok" } else { "degraded" },
            "database": db_ok,
        })),
    )
}

// ---------------------------------------------------------------- create
#[derive(Deserialize)]
pub struct CreateTicketRequest {
    pub governorate_id: Uuid,
    pub region_id: Option<Uuid>,
    pub branch_id: Uuid,
    pub customer_name: String,
    pub customer_phone: Option<String>,
    pub guarantor_details: Option<Value>,
    pub financing_type: Option<String>,
    pub application_no: Option<String>,
    pub application_amount: Option<Value>,
    pub finance_purpose: Option<String>,
    pub assigned_officer_id: Uuid,
    pub responsible_manager_id: Option<Uuid>,
    pub scheduled_visit_date: Option<String>,
    pub schedule_reason: Option<String>,
    pub credit_report_comment: Option<String>,
}

pub async fn create_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(req): Json<CreateTicketRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if !user.is_management() {
        return Err(ApiError::forbidden(
            "only management roles can create tickets",
        ));
    }
    let customer_name = req_text(&req.customer_name, "customer_name", 200)?;
    let customer_phone = opt_text(req.customer_phone.clone(), "customer_phone", 32)?;
    let financing_type = opt_text(req.financing_type.clone(), "financing_type", 160)?;
    let application_no = opt_text(req.application_no.clone(), "application_no", 64)?;
    let finance_purpose = opt_text(req.finance_purpose.clone(), "finance_purpose", 500)?;
    let credit_report_comment = opt_text(
        req.credit_report_comment.clone(),
        "credit_report_comment",
        5000,
    )?;
    let application_amount = match &req.application_amount {
        Some(v) => money_to_normalized(v)?,
        None => None,
    };
    let guarantor_details = match &req.guarantor_details {
        Some(v @ Value::Object(_)) => v.clone(),
        Some(_) => {
            return Err(ApiError::bad_request(
                "guarantor_details must be a JSON object",
            ))
        }
        None => json!({}),
    };
    let scheduled_date = match &req.scheduled_visit_date {
        Some(s) if !s.trim().is_empty() => Some(parse_date(s, "scheduled_visit_date")?),
        _ => None,
    };

    // Branch geography consistency.
    let branch_row = sqlx::query(
        "SELECT governorate_id, region_id FROM branches WHERE id = $1 AND is_active = TRUE",
    )
    .bind(req.branch_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(ApiError::from)?
    .ok_or_else(|| ApiError::not_found("active branch not found"))?;
    let branch_gov: Uuid = branch_row
        .try_get("governorate_id")
        .map_err(ApiError::from)?;
    let branch_region: Option<Uuid> = branch_row.try_get("region_id").map_err(ApiError::from)?;
    if branch_gov != req.governorate_id {
        return Err(ApiError::bad_request(
            "branch does not belong to the selected governorate",
        ));
    }
    let region_id = req.region_id.or(branch_region);
    if let Some(region) = region_id {
        let region_gov: Option<Uuid> =
            sqlx::query_scalar("SELECT governorate_id FROM regions WHERE id = $1")
                .bind(region)
                .fetch_optional(&state.pool)
                .await
                .map_err(ApiError::from)?;
        match region_gov {
            None => return Err(ApiError::not_found("region not found")),
            Some(g) if g != req.governorate_id => {
                return Err(ApiError::bad_request(
                    "region does not belong to the selected governorate",
                ));
            }
            _ => {}
        }
    }

    // People invariants.
    match user_role(&state.pool, req.assigned_officer_id).await? {
        Some(r) if r.is_officer() => {}
        Some(_) => {
            return Err(ApiError::bad_request(
                "assigned employee must hold a Risk Officer role",
            ))
        }
        None => return Err(ApiError::not_found("assigned officer not found")),
    }
    let manager_id = req.responsible_manager_id.unwrap_or(user.id);
    match user_role(&state.pool, manager_id).await? {
        Some(r) if r.is_management() => {}
        Some(_) => {
            return Err(ApiError::bad_request(
                "responsible manager must hold a management role",
            ))
        }
        None => return Err(ApiError::not_found("responsible manager not found")),
    }

    // Creator must be allowed to act in this geography.
    let geo = TicketGeo {
        governorate_id: req.governorate_id,
        region_id,
        branch_id: req.branch_id,
    };
    if !user.is_national() {
        let scopes = load_user_scopes(&state.pool, user.id).await?;
        if !management_can_view(false, &scopes, &geo) {
            return Err(ApiError::forbidden(
                "ticket geography is outside your scope",
            ));
        }
    }

    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let row = sqlx::query(
        "INSERT INTO tickets (public_code, governorate_id, region_id, branch_id, customer_name, customer_phone, \
         guarantor_details, financing_type, application_no, application_amount, finance_purpose, \
         assigned_officer_id, responsible_manager_id, created_by, scheduled_visit_date, credit_report_comment) \
         VALUES ('RM-' || to_char(now(), 'YYYY') || '-' || lpad(nextval('ticket_code_seq')::text, 6, '0'), \
         $1, $2, $3, $4, $5, $6, $7, $8, CAST($9 AS numeric), $10, $11, $12, $13, $14, $15) \
         RETURNING id, public_code",
    )
    .bind(req.governorate_id)
    .bind(region_id)
    .bind(req.branch_id)
    .bind(&customer_name)
    .bind(&customer_phone)
    .bind(guarantor_details.clone())
    .bind(&financing_type)
    .bind(&application_no)
    .bind(&application_amount)
    .bind(&finance_purpose)
    .bind(req.assigned_officer_id)
    .bind(manager_id)
    .bind(user.id)
    .bind(scheduled_date)
    .bind(&credit_report_comment)
    .fetch_one(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    let ticket_id: Uuid = row.try_get("id").map_err(ApiError::from)?;
    let public_code: String = row.try_get("public_code").map_err(ApiError::from)?;

    if let Some(date) = scheduled_date {
        let reason = opt_text(req.schedule_reason.clone(), "schedule_reason", 500)?;
        sqlx::query("INSERT INTO ticket_schedules (ticket_id, scheduled_date, reason, set_by) VALUES ($1, $2, $3, $4)")
            .bind(ticket_id)
            .bind(date)
            .bind(&reason)
            .bind(user.id)
            .execute(&mut *tx)
            .await
            .map_err(ApiError::from)?;
    }

    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::ticket_activity(
        &mut tx,
        ticket_id,
        user.id,
        "created",
        &json!({
            "public_code": public_code,
            "assigned_officer_id": req.assigned_officer_id,
            "responsible_manager_id": manager_id,
            "scheduled_visit_date": scheduled_date.map(|d| d.to_string()),
        }),
    )
    .await
    .map_err(ApiError::from)?;
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "ticket_created",
        "ticket",
        &ticket_id.to_string(),
        &json!({ "public_code": public_code }),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;

    let ticket = fetch_ticket(&state.pool, ticket_id).await?;
    Ok((StatusCode::CREATED, Json(ticket_json(&ticket)?)))
}

// ---------------------------------------------------------------- list
#[derive(Deserialize)]
pub struct TicketListQuery {
    pub status: Option<String>,
    pub governorate_id: Option<Uuid>,
    pub region_id: Option<Uuid>,
    pub branch_id: Option<Uuid>,
    pub assigned_officer_id: Option<Uuid>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub search: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

pub async fn list_tickets(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<TicketListQuery>,
) -> ApiResult<Json<Value>> {
    if let Some(status) = &q.status {
        if !TICKET_STATUSES.contains(&status.as_str()) {
            return Err(ApiError::bad_request("invalid status filter"));
        }
    }
    let date_from = match &q.date_from {
        Some(s) if !s.trim().is_empty() => Some(parse_date(s, "date_from")?),
        _ => None,
    };
    let date_to = match &q.date_to {
        Some(s) if !s.trim().is_empty() => Some(parse_date(s, "date_to")?),
        _ => None,
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let offset = q.offset.unwrap_or(0).max(0);

    let mut builder = sqlx::QueryBuilder::new(format!("{TICKET_SELECT} WHERE 1 = 1"));
    // Server-side visibility — never rely on the frontend to filter.
    if user.is_officer() {
        builder
            .push(" AND t.assigned_officer_id = ")
            .push_bind(user.id)
            .push(" ");
    } else if !user.is_national() {
        builder
            .push(" AND EXISTS (SELECT 1 FROM user_scopes us WHERE us.user_id = ")
            .push_bind(user.id)
            .push(
                " AND us.governorate_id = t.governorate_id \
                   AND (us.region_id IS NULL OR us.region_id = t.region_id) \
                   AND (us.branch_id IS NULL OR us.branch_id = t.branch_id)) ",
            );
    }
    if let Some(status) = &q.status {
        builder
            .push(" AND t.status = ")
            .push_bind(status.clone())
            .push(" ");
    }
    if let Some(gov) = q.governorate_id {
        builder
            .push(" AND t.governorate_id = ")
            .push_bind(gov)
            .push(" ");
    }
    if let Some(region) = q.region_id {
        builder
            .push(" AND t.region_id = ")
            .push_bind(region)
            .push(" ");
    }
    if let Some(branch) = q.branch_id {
        builder
            .push(" AND t.branch_id = ")
            .push_bind(branch)
            .push(" ");
    }
    if let Some(officer) = q.assigned_officer_id {
        builder
            .push(" AND t.assigned_officer_id = ")
            .push_bind(officer)
            .push(" ");
    }
    if let Some(d) = date_from {
        builder
            .push(" AND t.scheduled_visit_date >= ")
            .push_bind(d)
            .push(" ");
    }
    if let Some(d) = date_to {
        builder
            .push(" AND t.scheduled_visit_date <= ")
            .push_bind(d)
            .push(" ");
    }
    if let Some(search) = &q.search {
        let term = format!("%{}%", search.trim().to_lowercase());
        if search.trim().len() >= 2 {
            builder
                .push(" AND (lower(t.customer_name) LIKE ")
                .push_bind(term.clone())
                .push(" OR lower(t.public_code) LIKE ")
                .push_bind(term)
                .push(") ");
        }
    }
    builder
        .push(" ORDER BY t.created_at DESC LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);
    let rows = builder
        .build()
        .fetch_all(&state.pool)
        .await
        .map_err(ApiError::from)?;
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(serde_json::to_value(ticket_from_row(row)?).map_err(ApiError::from)?);
    }
    Ok(Json(
        json!({ "tickets": items, "limit": limit, "offset": offset }),
    ))
}

// ---------------------------------------------------------------- detail
pub async fn ticket_detail(
    State(state): State<AppState>,
    user: AuthUser,
    Path(param): Path<String>,
) -> ApiResult<Json<Value>> {
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let ticket = fetch_ticket(&state.pool, ticket_id).await?;
    assert_can_view(&state.pool, &user, &ticket).await?;

    let activity_rows = sqlx::query(
        "SELECT a.id, a.actor_id, u.full_name AS actor_name, a.action, a.details, a.created_at \
         FROM ticket_activities a JOIN users u ON u.id = a.actor_id \
         WHERE a.ticket_id = $1 ORDER BY a.created_at ASC LIMIT 500",
    )
    .bind(ticket_id)
    .fetch_all(&state.pool)
    .await
    .map_err(ApiError::from)?;
    let activities: Vec<Value> = activity_rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").unwrap_or_default(),
                "actor_id": r.try_get::<Uuid, _>("actor_id").unwrap_or_default(),
                "actor_name": r.try_get::<String, _>("actor_name").unwrap_or_default(),
                "action": r.try_get::<String, _>("action").unwrap_or_default(),
                "details": r.try_get::<Value, _>("details").unwrap_or(Value::Null),
                "created_at": r.try_get::<chrono::DateTime<Utc>, _>("created_at").map(|d| d.to_rfc3339()).unwrap_or_default(),
            })
        })
        .collect();

    let schedule_rows = sqlx::query(
        "SELECT s.id, s.scheduled_date, s.reason, s.set_by, u.full_name AS set_by_name, s.created_at \
         FROM ticket_schedules s JOIN users u ON u.id = s.set_by \
         WHERE s.ticket_id = $1 ORDER BY s.created_at DESC",
    )
    .bind(ticket_id)
    .fetch_all(&state.pool)
    .await
    .map_err(ApiError::from)?;
    let schedules: Vec<Value> = schedule_rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").unwrap_or_default(),
                "scheduled_date": r.try_get::<NaiveDate, _>("scheduled_date").map(|d| d.to_string()).unwrap_or_default(),
                "reason": r.try_get::<String, _>("reason").unwrap_or_default(),
                "set_by": r.try_get::<Uuid, _>("set_by").unwrap_or_default(),
                "set_by_name": r.try_get::<String, _>("set_by_name").unwrap_or_default(),
                "created_at": r.try_get::<chrono::DateTime<Utc>, _>("created_at").map(|d| d.to_rfc3339()).unwrap_or_default(),
            })
        })
        .collect();

    let is_assigned_officer = user.is_officer() && ticket.assigned_officer_id == user.id;
    let can_manage = user.is_management();
    Ok(Json(json!({
        "ticket": ticket_json(&ticket)?,
        "activities": activities,
        "schedules": schedules,
        "permissions": {
            "is_assigned_officer": is_assigned_officer,
            "can_manage": can_manage,
            "can_record_officer_actions": is_assigned_officer && !ticket.is_closed(),
            "can_reschedule": can_manage && matches!(ticket.status.as_str(), "new" | "scheduled" | "awaiting_reschedule"),
            "can_review": can_manage && matches!(ticket.status.as_str(), "report_submitted" | "correction_requested" | "visit_completed"),
        },
    })))
}

pub async fn list_activities(
    State(state): State<AppState>,
    user: AuthUser,
    Path(param): Path<String>,
) -> ApiResult<Json<Value>> {
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let ticket = fetch_ticket(&state.pool, ticket_id).await?;
    assert_can_view(&state.pool, &user, &ticket).await?;
    let rows = sqlx::query(
        "SELECT a.id, a.actor_id, u.full_name AS actor_name, a.action, a.details, a.created_at \
         FROM ticket_activities a JOIN users u ON u.id = a.actor_id \
         WHERE a.ticket_id = $1 ORDER BY a.created_at ASC LIMIT 1000",
    )
    .bind(ticket_id)
    .fetch_all(&state.pool)
    .await
    .map_err(ApiError::from)?;
    let activities: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").unwrap_or_default(),
                "actor_id": r.try_get::<Uuid, _>("actor_id").unwrap_or_default(),
                "actor_name": r.try_get::<String, _>("actor_name").unwrap_or_default(),
                "action": r.try_get::<String, _>("action").unwrap_or_default(),
                "details": r.try_get::<Value, _>("details").unwrap_or(Value::Null),
                "created_at": r.try_get::<chrono::DateTime<Utc>, _>("created_at").map(|d| d.to_rfc3339()).unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({ "activities": activities })))
}

// ---------------------------------------------------------------- management actions
#[derive(Deserialize)]
pub struct AssignRequest {
    pub assigned_officer_id: Uuid,
    pub responsible_manager_id: Option<Uuid>,
}

pub async fn assign_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
    Json(req): Json<AssignRequest>,
) -> ApiResult<Json<Value>> {
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let pre = fetch_ticket(&state.pool, ticket_id).await?;
    assert_management_scope(&state.pool, &user, &pre).await?;
    assert_open(&pre)?;
    match user_role(&state.pool, req.assigned_officer_id).await? {
        Some(r) if r.is_officer() => {}
        Some(_) => {
            return Err(ApiError::bad_request(
                "assigned employee must hold a Risk Officer role",
            ))
        }
        None => return Err(ApiError::not_found("assigned officer not found")),
    }
    if let Some(manager) = req.responsible_manager_id {
        match user_role(&state.pool, manager).await? {
            Some(r) if r.is_management() => {}
            Some(_) => {
                return Err(ApiError::bad_request(
                    "responsible manager must hold a management role",
                ))
            }
            None => return Err(ApiError::not_found("responsible manager not found")),
        }
    }

    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let ticket = fetch_ticket_for_update(&mut tx, ticket_id).await?;
    // Re-check under the row lock (a final decision may have closed it meanwhile).
    assert_open(&ticket)?;
    let action = if ticket.assigned_officer_id == req.assigned_officer_id {
        "manager_changed"
    } else {
        "reassigned"
    };
    sqlx::query(
        "UPDATE tickets SET assigned_officer_id = $1, \
         responsible_manager_id = COALESCE($2, responsible_manager_id) WHERE id = $3",
    )
    .bind(req.assigned_officer_id)
    .bind(req.responsible_manager_id)
    .bind(ticket_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::ticket_activity(&mut tx, ticket_id, user.id, action, &json!({
        "from_officer_id": ticket.assigned_officer_id,
        "to_officer_id": req.assigned_officer_id,
        "responsible_manager_id": req.responsible_manager_id.or(Some(ticket.responsible_manager_id)),
    }))
    .await
    .map_err(ApiError::from)?;
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "ticket_assigned",
        "ticket",
        &ticket_id.to_string(),
        &json!({ "officer_id": req.assigned_officer_id }),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;
    Ok(Json(ticket_json(
        &fetch_ticket(&state.pool, ticket_id).await?,
    )?))
}

#[derive(Deserialize)]
pub struct RescheduleRequest {
    pub scheduled_visit_date: String,
    pub reason: Option<String>,
}

pub async fn reschedule_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
    Json(req): Json<RescheduleRequest>,
) -> ApiResult<Json<Value>> {
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let date = parse_date(&req.scheduled_visit_date, "scheduled_visit_date")?;
    let reason = opt_text(req.reason.clone(), "reason", 500)?;

    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let ticket = fetch_ticket_for_update(&mut tx, ticket_id).await?;
    assert_management_scope(&state.pool, &user, &ticket).await?;
    assert_status(
        &ticket,
        &["new", "scheduled", "awaiting_reschedule"],
        "reschedule",
    )?;

    sqlx::query("INSERT INTO ticket_schedules (ticket_id, scheduled_date, reason, set_by) VALUES ($1, $2, $3, $4)")
        .bind(ticket_id)
        .bind(date)
        .bind(&reason)
        .bind(user.id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::from)?;
    // New date ⇒ availability must be reconfirmed for it; previous attempt
    // movement/visit timestamps belong to the abandoned date and are cleared.
    sqlx::query(
        "UPDATE tickets SET scheduled_visit_date = $1, status = 'new', \
         availability_status = 'unknown', availability_recorded_by = NULL, availability_recorded_at = NULL, \
         movement_started_at = NULL, visit_started_at = NULL, visit_completed_at = NULL \
         WHERE id = $2",
    )
    .bind(date)
    .bind(ticket_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::ticket_activity(
        &mut tx,
        ticket_id,
        user.id,
        "rescheduled",
        &json!({
            "previous_date": ticket.scheduled_visit_date.map(|d| d.to_string()),
            "new_date": date.to_string(),
            "reason": reason,
            "previous_availability": ticket.availability_status,
        }),
    )
    .await
    .map_err(ApiError::from)?;
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "ticket_rescheduled",
        "ticket",
        &ticket_id.to_string(),
        &json!({ "date": date.to_string() }),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;
    Ok(Json(ticket_json(
        &fetch_ticket(&state.pool, ticket_id).await?,
    )?))
}

// ---------------------------------------------------------------- officer actions
#[derive(Deserialize)]
pub struct AdminApprovalRequest {
    pub status: String,
    pub note: Option<String>,
}

pub async fn record_admin_approval(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
    Json(req): Json<AdminApprovalRequest>,
) -> ApiResult<Json<Value>> {
    if !matches!(req.status.as_str(), "approved" | "rejected") {
        return Err(ApiError::bad_request(
            "status must be 'approved' or 'rejected'",
        ));
    }
    let note = opt_text(req.note.clone(), "note", 1000)?;
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let ticket = fetch_ticket_for_update(&mut tx, ticket_id).await?;
    assert_assigned_officer(&user, &ticket)?;
    assert_open(&ticket)?;
    // If availability was already confirmed available, approval completes scheduling.
    let new_status = if req.status == "approved"
        && ticket.availability_status == "available"
        && ticket.scheduled_visit_date.is_some()
        && ticket.status == "new"
    {
        "scheduled"
    } else {
        ticket.status.as_str()
    };
    sqlx::query(
        "UPDATE tickets SET admin_approval_status = $1, admin_approval_note = $2, \
         admin_approval_recorded_by = $3, admin_approval_recorded_at = now(), status = $4 WHERE id = $5",
    )
    .bind(&req.status)
    .bind(&note)
    .bind(user.id)
    .bind(new_status)
    .bind(ticket_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::ticket_activity(
        &mut tx,
        ticket_id,
        user.id,
        "admin_approval_recorded",
        &json!({ "status": req.status, "note": note }),
    )
    .await
    .map_err(ApiError::from)?;
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "ticket_admin_approval",
        "ticket",
        &ticket_id.to_string(),
        &json!({ "status": req.status }),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;
    Ok(Json(ticket_json(
        &fetch_ticket(&state.pool, ticket_id).await?,
    )?))
}

#[derive(Deserialize)]
pub struct AvailabilityRequest {
    pub status: String,
    pub note: Option<String>,
}

pub async fn record_availability(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
    Json(req): Json<AvailabilityRequest>,
) -> ApiResult<Json<Value>> {
    if !matches!(req.status.as_str(), "available" | "unavailable") {
        return Err(ApiError::bad_request(
            "status must be 'available' or 'unavailable'",
        ));
    }
    let note = opt_text(req.note.clone(), "note", 1000)?;
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let ticket = fetch_ticket_for_update(&mut tx, ticket_id).await?;
    assert_assigned_officer(&user, &ticket)?;
    assert_status(
        &ticket,
        &["new", "scheduled", "awaiting_reschedule"],
        "record availability",
    )?;
    if ticket.admin_approval_status != "approved" {
        return Err(ApiError::conflict(
            "record the administrative approval outcome first",
        ));
    }
    let new_status = if req.status == "available" {
        if ticket.scheduled_visit_date.is_some() {
            "scheduled"
        } else {
            "new"
        }
    } else {
        "awaiting_reschedule"
    };
    sqlx::query(
        "UPDATE tickets SET availability_status = $1, availability_note = $2, \
         availability_recorded_by = $3, availability_recorded_at = now(), status = $4 WHERE id = $5",
    )
    .bind(&req.status)
    .bind(&note)
    .bind(user.id)
    .bind(new_status)
    .bind(ticket_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::ticket_activity(&mut tx, ticket_id, user.id, "availability_recorded", &json!({
        "status": req.status, "note": note, "scheduled_date": ticket.scheduled_visit_date.map(|d| d.to_string()),
    }))
    .await
    .map_err(ApiError::from)?;
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "ticket_availability",
        "ticket",
        &ticket_id.to_string(),
        &json!({ "status": req.status }),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;
    Ok(Json(ticket_json(
        &fetch_ticket(&state.pool, ticket_id).await?,
    )?))
}

#[allow(clippy::too_many_arguments)]
async fn officer_transition(
    state: &AppState,
    headers: &HeaderMap,
    user: &AuthUser,
    param: &str,
    allowed: &[&str],
    action: &str,
    update_sql: &str,
    activity: &str,
    audit_action: &str,
) -> ApiResult<Json<Value>> {
    let ticket_id = resolve_ticket_id(&state.pool, param).await?;
    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let ticket = fetch_ticket_for_update(&mut tx, ticket_id).await?;
    assert_assigned_officer(user, &ticket)?;
    assert_status(&ticket, allowed, action)?;
    sqlx::query(update_sql)
        .bind(ticket_id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::from)?;
    audit::ticket_activity(
        &mut tx,
        ticket_id,
        user.id,
        activity,
        &json!({ "from_status": ticket.status }),
    )
    .await
    .map_err(ApiError::from)?;
    let ip = client_ip(headers, state.config.trust_proxy_headers);
    audit::record_conn(
        &mut tx,
        Some(user.id),
        audit_action,
        "ticket",
        &ticket_id.to_string(),
        &json!({}),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;
    Ok(Json(ticket_json(
        &fetch_ticket(&state.pool, ticket_id).await?,
    )?))
}

pub async fn start_movement(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
) -> ApiResult<Json<Value>> {
    officer_transition(
        &state,
        &headers,
        &user,
        &param,
        &["scheduled"],
        "start movement",
        "UPDATE tickets SET status = 'en_route', movement_started_at = now() WHERE id = $1",
        "movement_started",
        "ticket_movement_started",
    )
    .await
}

pub async fn start_visit(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
) -> ApiResult<Json<Value>> {
    officer_transition(
        &state, &headers, &user, &param,
        &["scheduled", "en_route"], "start visit",
        "UPDATE tickets SET status = 'visit_in_progress', movement_started_at = COALESCE(movement_started_at, now()), visit_started_at = now() WHERE id = $1",
        "visit_started", "ticket_visit_started",
    )
    .await
}

pub async fn complete_visit(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
) -> ApiResult<Json<Value>> {
    officer_transition(
        &state, &headers, &user, &param,
        &["en_route", "visit_in_progress"], "complete visit",
        "UPDATE tickets SET status = 'visit_completed', visit_started_at = COALESCE(visit_started_at, now()), visit_completed_at = now() WHERE id = $1",
        "visit_completed", "ticket_visit_completed",
    )
    .await
}

#[derive(Deserialize)]
pub struct NoteRequest {
    pub note: String,
    pub credit_report_comment: Option<String>,
}

pub async fn add_note(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
    Json(req): Json<NoteRequest>,
) -> ApiResult<Json<Value>> {
    let note = req_text(&req.note, "note", 5000)?;
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let ticket = fetch_ticket_for_update(&mut tx, ticket_id).await?;
    assert_open(&ticket)?;
    if user.is_officer() {
        assert_assigned_officer(&user, &ticket)?;
    } else {
        assert_management_scope(&state.pool, &user, &ticket).await?;
    }
    if let Some(comment) = &req.credit_report_comment {
        let comment = opt_text(Some(comment.clone()), "credit_report_comment", 5000)?;
        sqlx::query("UPDATE tickets SET credit_report_comment = $1 WHERE id = $2")
            .bind(&comment)
            .bind(ticket_id)
            .execute(&mut *tx)
            .await
            .map_err(ApiError::from)?;
    }
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::ticket_activity(
        &mut tx,
        ticket_id,
        user.id,
        "note_added",
        &json!({ "note": note }),
    )
    .await
    .map_err(ApiError::from)?;
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "ticket_note",
        "ticket",
        &ticket_id.to_string(),
        &json!({}),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;
    Ok(Json(ticket_json(
        &fetch_ticket(&state.pool, ticket_id).await?,
    )?))
}

// ---------------------------------------------------------------- review
#[derive(Deserialize)]
pub struct CorrectionRequest {
    pub comment: String,
}

pub async fn request_correction(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
    Json(req): Json<CorrectionRequest>,
) -> ApiResult<Json<Value>> {
    let comment = req_text(&req.comment, "comment", 5000)?;
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let ticket = fetch_ticket_for_update(&mut tx, ticket_id).await?;
    assert_management_scope(&state.pool, &user, &ticket).await?;
    assert_status(&ticket, &["report_submitted"], "request correction")?;
    sqlx::query(
        "UPDATE tickets SET status = 'correction_requested', correction_comment = $1, review_comment = $1 WHERE id = $2",
    )
    .bind(&comment)
    .bind(ticket_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::ticket_activity(
        &mut tx,
        ticket_id,
        user.id,
        "correction_requested",
        &json!({ "comment": comment }),
    )
    .await
    .map_err(ApiError::from)?;
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "ticket_correction_requested",
        "ticket",
        &ticket_id.to_string(),
        &json!({}),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;
    Ok(Json(ticket_json(
        &fetch_ticket(&state.pool, ticket_id).await?,
    )?))
}

#[derive(Deserialize)]
pub struct FinalDecisionRequest {
    pub final_evaluation_amount: Option<Value>,
    pub final_decision: String,
    pub review_comment: Option<String>,
}

pub async fn final_decision(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
    Json(req): Json<FinalDecisionRequest>,
) -> ApiResult<Json<Value>> {
    let decision = req_text(&req.final_decision, "final_decision", 500)?;
    let amount = match &req.final_evaluation_amount {
        Some(v) => money_to_normalized(v)?,
        None => None,
    };
    let review_comment = opt_text(req.review_comment.clone(), "review_comment", 5000)?;
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let ticket = fetch_ticket_for_update(&mut tx, ticket_id).await?;
    assert_management_scope(&state.pool, &user, &ticket).await?;
    assert_status(
        &ticket,
        &[
            "report_submitted",
            "correction_requested",
            "visit_completed",
        ],
        "record final decision",
    )?;
    sqlx::query(
        "UPDATE tickets SET status = 'closed', final_evaluation_amount = CAST($1 AS numeric), \
         final_decision = $2, review_comment = CASE WHEN $3 = '' THEN review_comment ELSE $3 END, \
         final_decision_by = $4, final_decision_at = now() WHERE id = $5",
    )
    .bind(&amount)
    .bind(&decision)
    .bind(&review_comment)
    .bind(user.id)
    .bind(ticket_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::ticket_activity(
        &mut tx,
        ticket_id,
        user.id,
        "final_decision_recorded",
        &json!({
            "final_evaluation_amount": amount, "final_decision": decision,
        }),
    )
    .await
    .map_err(ApiError::from)?;
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "ticket_final_decision",
        "ticket",
        &ticket_id.to_string(),
        &json!({ "decision": decision }),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;
    Ok(Json(ticket_json(
        &fetch_ticket(&state.pool, ticket_id).await?,
    )?))
}

#[derive(Deserialize)]
pub struct CancelRequest {
    pub reason: Option<String>,
}

pub async fn cancel_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(param): Path<String>,
    Json(req): Json<CancelRequest>,
) -> ApiResult<Json<Value>> {
    let reason = opt_text(req.reason.clone(), "reason", 1000)?;
    let ticket_id = resolve_ticket_id(&state.pool, &param).await?;
    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let ticket = fetch_ticket_for_update(&mut tx, ticket_id).await?;
    assert_management_scope(&state.pool, &user, &ticket).await?;
    assert_open(&ticket)?;
    sqlx::query("UPDATE tickets SET status = 'cancelled' WHERE id = $1")
        .bind(ticket_id)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::ticket_activity(
        &mut tx,
        ticket_id,
        user.id,
        "ticket_cancelled",
        &json!({ "reason": reason, "from_status": ticket.status }),
    )
    .await
    .map_err(ApiError::from)?;
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "ticket_cancelled",
        "ticket",
        &ticket_id.to_string(),
        &json!({}),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;
    Ok(Json(ticket_json(
        &fetch_ticket(&state.pool, ticket_id).await?,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_normalization() {
        assert_eq!(
            money_to_normalized(&json!("150,000")).expect("ok"),
            Some("150000".into())
        );
        assert_eq!(
            money_to_normalized(&json!("150000.5")).expect("ok"),
            Some("150000.50".into())
        );
        assert_eq!(
            money_to_normalized(&json!(42000)).expect("ok"),
            Some("42000".into())
        );
        assert_eq!(money_to_normalized(&Value::Null).expect("ok"), None);
        assert_eq!(money_to_normalized(&json!("")).expect("ok"), None);
        assert!(money_to_normalized(&json!("12.345")).is_err());
        assert!(money_to_normalized(&json!("abc")).is_err());
        assert!(money_to_normalized(&json!(true)).is_err());
    }

    #[test]
    fn date_parsing() {
        assert!(parse_date("2026-12-29", "d").is_ok());
        assert!(parse_date("29/12/2026", "d").is_err());
    }
}
