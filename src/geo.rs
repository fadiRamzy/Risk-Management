//! Governorates / regions / branches reference structure.
//! Reads are available to any authenticated user; writes require management
//! (governorate creation is restricted to the Risk Department Manager).

use axum::{
    extract::{Query, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::{
    audit,
    auth::AuthUser,
    error::{ApiError, ApiResult},
    state::{client_ip, AppState},
};

pub fn req_text(value: &str, field: &str, max_len: usize) -> ApiResult<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(ApiError::bad_request(format!("{field} is required")));
    }
    if cleaned.chars().count() > max_len {
        return Err(ApiError::bad_request(format!("{field} is too long")));
    }
    Ok(cleaned.to_string())
}

pub fn opt_text(value: Option<String>, field: &str, max_len: usize) -> ApiResult<String> {
    match value {
        Some(v) if !v.trim().is_empty() => req_text(&v, field, max_len),
        _ => Ok(String::new()),
    }
}

pub fn require_management(user: &AuthUser) -> ApiResult<()> {
    if user.is_management() {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "this action requires a management role",
        ))
    }
}

pub fn require_department_manager(user: &AuthUser) -> ApiResult<()> {
    if user.role.can_administer_users() {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "this action requires the Risk Department Manager role",
        ))
    }
}

// ---------------------------------------------------------------- governorates
#[derive(Serialize)]
pub struct GovernorateOut {
    pub id: Uuid,
    pub name_ar: String,
    pub name_en: String,
    pub code: String,
}

pub async fn list_governorates(
    State(state): State<AppState>,
    _user: AuthUser,
) -> ApiResult<Json<Value>> {
    let rows = sqlx::query("SELECT id, name_ar, name_en, code FROM governorates ORDER BY name_ar")
        .fetch_all(&state.pool)
        .await
        .map_err(ApiError::from)?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").unwrap_or_default(),
                "name_ar": r.try_get::<String, _>("name_ar").unwrap_or_default(),
                "name_en": r.try_get::<String, _>("name_en").unwrap_or_default(),
                "code": r.try_get::<String, _>("code").unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({ "governorates": items })))
}

#[derive(Deserialize)]
pub struct CreateGovernorateRequest {
    pub name_ar: String,
    pub name_en: String,
    pub code: String,
}

pub async fn create_governorate(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    user: AuthUser,
    Json(req): Json<CreateGovernorateRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_department_manager(&user)?;
    let name_ar = req_text(&req.name_ar, "name_ar", 120)?;
    let name_en = req_text(&req.name_en, "name_en", 120)?;
    let code = req_text(&req.code, "code", 16)?.to_uppercase();
    let row = sqlx::query(
        "INSERT INTO governorates (name_ar, name_en, code) VALUES ($1, $2, $3) \
         RETURNING id, name_ar, name_en, code",
    )
    .bind(&name_ar)
    .bind(&name_en)
    .bind(&code)
    .fetch_one(&state.pool)
    .await
    .map_err(ApiError::from)?;
    let id: Uuid = row.try_get("id").map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::record_best_effort(
        &state.pool,
        Some(user.id),
        "governorate_created",
        "governorate",
        &id.to_string(),
        json!({ "code": code }),
        &ip,
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": id, "name_ar": name_ar, "name_en": name_en, "code": code })),
    ))
}

// ---------------------------------------------------------------- regions
#[derive(Deserialize)]
pub struct RegionListQuery {
    pub governorate_id: Option<Uuid>,
}

pub async fn list_regions(
    State(state): State<AppState>,
    _user: AuthUser,
    Query(q): Query<RegionListQuery>,
) -> ApiResult<Json<Value>> {
    let rows = match q.governorate_id {
        Some(gov) => {
            sqlx::query(
                "SELECT id, governorate_id, name_ar, name_en FROM regions WHERE governorate_id = $1 ORDER BY name_ar",
            )
            .bind(gov)
            .fetch_all(&state.pool)
            .await
            .map_err(ApiError::from)?
        }
        None => {
            sqlx::query("SELECT id, governorate_id, name_ar, name_en FROM regions ORDER BY name_ar")
                .fetch_all(&state.pool)
                .await
                .map_err(ApiError::from)?
        }
    };
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").unwrap_or_default(),
                "governorate_id": r.try_get::<Uuid, _>("governorate_id").unwrap_or_default(),
                "name_ar": r.try_get::<String, _>("name_ar").unwrap_or_default(),
                "name_en": r.try_get::<String, _>("name_en").unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({ "regions": items })))
}

#[derive(Deserialize)]
pub struct CreateRegionRequest {
    pub governorate_id: Uuid,
    pub name_ar: String,
    pub name_en: Option<String>,
}

pub async fn create_region(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    user: AuthUser,
    Json(req): Json<CreateRegionRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_management(&user)?;
    let name_ar = req_text(&req.name_ar, "name_ar", 120)?;
    let name_en = opt_text(req.name_en, "name_en", 120)?;
    // Friendly existence check (FK would also catch it).
    let exists =
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM governorates WHERE id = $1)")
            .bind(req.governorate_id)
            .fetch_one(&state.pool)
            .await
            .map_err(ApiError::from)?;
    if !exists {
        return Err(ApiError::not_found("governorate not found"));
    }
    let row = sqlx::query(
        "INSERT INTO regions (governorate_id, name_ar, name_en) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(req.governorate_id)
    .bind(&name_ar)
    .bind(&name_en)
    .fetch_one(&state.pool)
    .await
    .map_err(ApiError::from)?;
    let id: Uuid = row.try_get("id").map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::record_best_effort(
        &state.pool,
        Some(user.id),
        "region_created",
        "region",
        &id.to_string(),
        json!({ "governorate_id": req.governorate_id }),
        &ip,
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "governorate_id": req.governorate_id,
            "name_ar": name_ar,
            "name_en": name_en,
        })),
    ))
}

// ---------------------------------------------------------------- branches
#[derive(Deserialize)]
pub struct BranchListQuery {
    pub governorate_id: Option<Uuid>,
    pub region_id: Option<Uuid>,
    pub include_inactive: Option<bool>,
}

pub async fn list_branches(
    State(state): State<AppState>,
    _user: AuthUser,
    Query(q): Query<BranchListQuery>,
) -> ApiResult<Json<Value>> {
    let mut builder = sqlx::QueryBuilder::new(
        "SELECT b.id, b.governorate_id, b.region_id, b.name_ar, b.name_en, b.code, b.is_active, \
                g.name_ar AS governorate_name, r.name_ar AS region_name \
         FROM branches b \
         JOIN governorates g ON g.id = b.governorate_id \
         LEFT JOIN regions r ON r.id = b.region_id \
         WHERE 1 = 1",
    );
    if !q.include_inactive.unwrap_or(false) {
        builder.push(" AND b.is_active = TRUE");
    }
    if let Some(gov) = q.governorate_id {
        builder
            .push(" AND b.governorate_id = ")
            .push_bind(gov)
            .push(" ");
    }
    if let Some(region) = q.region_id {
        builder
            .push(" AND b.region_id = ")
            .push_bind(region)
            .push(" ");
    }
    builder.push(" ORDER BY g.name_ar, b.name_ar");
    let rows = builder
        .build()
        .fetch_all(&state.pool)
        .await
        .map_err(ApiError::from)?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").unwrap_or_default(),
                "governorate_id": r.try_get::<Uuid, _>("governorate_id").unwrap_or_default(),
                "region_id": r.try_get::<Option<Uuid>, _>("region_id").unwrap_or(None),
                "name_ar": r.try_get::<String, _>("name_ar").unwrap_or_default(),
                "name_en": r.try_get::<String, _>("name_en").unwrap_or_default(),
                "code": r.try_get::<Option<String>, _>("code").unwrap_or(None),
                "is_active": r.try_get::<bool, _>("is_active").unwrap_or(true),
                "governorate_name": r.try_get::<String, _>("governorate_name").unwrap_or_default(),
                "region_name": r.try_get::<Option<String>, _>("region_name").unwrap_or(None),
            })
        })
        .collect();
    Ok(Json(json!({ "branches": items })))
}

#[derive(Deserialize)]
pub struct CreateBranchRequest {
    pub governorate_id: Uuid,
    pub region_id: Option<Uuid>,
    pub name_ar: String,
    pub name_en: Option<String>,
    pub code: Option<String>,
}

pub async fn create_branch(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    user: AuthUser,
    Json(req): Json<CreateBranchRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_management(&user)?;
    let name_ar = req_text(&req.name_ar, "name_ar", 160)?;
    let name_en = opt_text(req.name_en.clone(), "name_en", 160)?;
    let code = match &req.code {
        Some(c) if !c.trim().is_empty() => Some(req_text(c, "code", 32)?),
        _ => None,
    };
    let gov_exists =
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM governorates WHERE id = $1)")
            .bind(req.governorate_id)
            .fetch_one(&state.pool)
            .await
            .map_err(ApiError::from)?;
    if !gov_exists {
        return Err(ApiError::not_found("governorate not found"));
    }
    if let Some(region_id) = req.region_id {
        let region_gov: Option<Uuid> =
            sqlx::query_scalar("SELECT governorate_id FROM regions WHERE id = $1")
                .bind(region_id)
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
    let row = sqlx::query(
        "INSERT INTO branches (governorate_id, region_id, name_ar, name_en, code) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(req.governorate_id)
    .bind(req.region_id)
    .bind(&name_ar)
    .bind(&name_en)
    .bind(&code)
    .fetch_one(&state.pool)
    .await
    .map_err(ApiError::from)?;
    let id: Uuid = row.try_get("id").map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::record_best_effort(
        &state.pool,
        Some(user.id),
        "branch_created",
        "branch",
        &id.to_string(),
        json!({ "governorate_id": req.governorate_id }),
        &ip,
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "governorate_id": req.governorate_id,
            "region_id": req.region_id,
            "name_ar": name_ar,
            "name_en": name_en,
            "code": code,
        })),
    ))
}
