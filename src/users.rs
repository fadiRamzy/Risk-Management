//! User administration. No public registration: accounts are created by the Risk
//! Department Manager via this API or bootstrapped with the CLI (`create-user`).
//! Officers never see the user directory; management sees a minimal directory
//! (needed for assignment dropdowns); full records are self / Department Manager.

use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::{
    audit,
    auth::{assert_password_policy, hash_password, load_user_scopes, validate_email, AuthUser},
    authz::{scope_lists_overlap, GeoScope, Role},
    error::{ApiError, ApiResult},
    geo::{opt_text, req_text, require_department_manager},
    state::{client_ip, AppState},
};

#[derive(Clone, Debug, Deserialize)]
pub struct ScopeInput {
    pub governorate_id: Uuid,
    pub region_id: Option<Uuid>,
    pub branch_id: Option<Uuid>,
}

impl From<&ScopeInput> for GeoScope {
    fn from(s: &ScopeInput) -> Self {
        GeoScope {
            governorate_id: s.governorate_id,
            region_id: s.region_id,
            branch_id: s.branch_id,
        }
    }
}

/// Friendly hierarchy validation (the DB trigger remains the backstop).
async fn validate_scopes(pool: &sqlx::PgPool, scopes: &[ScopeInput]) -> ApiResult<()> {
    for s in scopes {
        if let Some(region_id) = s.region_id {
            let gov: Option<Uuid> =
                sqlx::query_scalar("SELECT governorate_id FROM regions WHERE id = $1")
                    .bind(region_id)
                    .fetch_optional(pool)
                    .await
                    .map_err(ApiError::from)?;
            match gov {
                None => return Err(ApiError::not_found("scope region not found")),
                Some(g) if g != s.governorate_id => {
                    return Err(ApiError::bad_request(
                        "scope region does not belong to its governorate",
                    ));
                }
                _ => {}
            }
        }
        if let Some(branch_id) = s.branch_id {
            let row = sqlx::query("SELECT governorate_id, region_id FROM branches WHERE id = $1")
                .bind(branch_id)
                .fetch_optional(pool)
                .await
                .map_err(ApiError::from)?;
            let row = row.ok_or_else(|| ApiError::not_found("scope branch not found"))?;
            let bgov: Uuid = row.try_get("governorate_id").map_err(ApiError::from)?;
            let bregion: Option<Uuid> = row.try_get("region_id").map_err(ApiError::from)?;
            if bgov != s.governorate_id {
                return Err(ApiError::bad_request(
                    "scope branch does not belong to its governorate",
                ));
            }
            if let (Some(want), Some(have)) = (s.region_id, bregion) {
                if want != have {
                    return Err(ApiError::bad_request(
                        "scope branch does not belong to its region",
                    ));
                }
            }
        }
    }
    Ok(())
}

async fn insert_scopes(
    conn: &mut sqlx::PgConnection,
    user_id: Uuid,
    scopes: &[ScopeInput],
) -> Result<(), sqlx::Error> {
    for s in scopes {
        sqlx::query(
            "INSERT INTO user_scopes (user_id, governorate_id, region_id, branch_id) VALUES ($1, $2, $3, $4)",
        )
        .bind(user_id)
        .bind(s.governorate_id)
        .bind(s.region_id)
        .bind(s.branch_id)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

fn basic_user(row: &sqlx::postgres::PgRow, privileged: bool) -> Value {
    // Phone / employee code are exposed only to the account owner or the Risk
    // Department Manager; the manager-wide directory stays minimal.
    json!({
        "id": row.try_get::<Uuid, _>("id").unwrap_or_default(),
        "email": row.try_get::<String, _>("email").unwrap_or_default(),
        "full_name": row.try_get::<String, _>("full_name").unwrap_or_default(),
        "role": row.try_get::<String, _>("role").unwrap_or_default(),
        "scope_mode": row.try_get::<String, _>("scope_mode").unwrap_or_default(),
        "must_change_password": row.try_get::<bool, _>("must_change_password").unwrap_or(false),
        "is_active": row.try_get::<bool, _>("is_active").unwrap_or(true),
        "phone": if privileged { row.try_get::<String, _>("phone").unwrap_or_default() } else { String::new() },
        "employee_code": if privileged { row.try_get::<String, _>("employee_code").unwrap_or_default() } else { String::new() },
    })
}

const BASIC_COLS: &str =
    "id, email, full_name, role, scope_mode, is_active, phone, employee_code, must_change_password";

#[derive(Deserialize)]
pub struct UserListQuery {
    pub role: Option<String>,
    /// Case-insensitive substring match on full name or email.
    pub search: Option<String>,
    /// Page size (default 100, clamped to 1..=500).
    pub limit: Option<i64>,
    /// Rows to skip (default 0).
    pub offset: Option<i64>,
}

/// Push the server-side directory filters shared by the page and count
/// queries. Visibility: Department Managers and national-scope managers see
/// every user; a geographically scoped manager sees only themself and users
/// whose `user_scopes` overlap theirs. National-scope target users have no
/// scope rows, so they never overlap and stay visible only to
/// Department/national viewers. The EXISTS clause mirrors
/// `authz::scopes_overlap` exactly.
fn push_directory_filters(
    builder: &mut sqlx::QueryBuilder<'_, sqlx::Postgres>,
    viewer: &AuthUser,
    role: Option<Role>,
    search: &Option<String>,
) {
    if !viewer.role.can_administer_users() && !viewer.is_national() {
        builder
            .push(" AND (id = ")
            .push_bind(viewer.id)
            .push(
                " OR (scope_mode = 'scoped' AND EXISTS (\
                 SELECT 1 FROM user_scopes vs \
                 JOIN user_scopes ts \
                   ON ts.governorate_id = vs.governorate_id \
                   AND (ts.region_id IS NULL OR vs.region_id IS NULL OR ts.region_id = vs.region_id) \
                   AND (ts.branch_id IS NULL OR vs.branch_id IS NULL OR ts.branch_id = vs.branch_id) \
                 WHERE vs.user_id = ",
            )
            .push_bind(viewer.id)
            .push(" AND ts.user_id = users.id))) ");
    }
    if let Some(role) = role {
        builder
            .push(" AND role = ")
            .push_bind(role.as_str())
            .push(" ");
    }
    if let Some(term) = search {
        builder
            .push(" AND (lower(full_name) LIKE ")
            .push_bind(term.clone())
            .push(" ESCAPE '\\' OR lower(email) LIKE ")
            .push_bind(term.clone())
            .push(" ESCAPE '\\') ");
    }
}

pub async fn list_users(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<UserListQuery>,
) -> ApiResult<Json<Value>> {
    if user.is_officer() {
        return Err(ApiError::forbidden(
            "the user directory is available to management roles",
        ));
    }
    let role = match &q.role {
        Some(raw) if !raw.trim().is_empty() => Some(
            Role::parse(raw.trim()).ok_or_else(|| ApiError::bad_request("invalid role filter"))?,
        ),
        _ => None,
    };
    let search = q.search.as_ref().and_then(|raw| {
        let term = raw.trim().to_lowercase();
        if term.is_empty() {
            None
        } else {
            // Escape LIKE metacharacters so the term stays a plain substring.
            let escaped = term
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            Some(format!("%{escaped}%"))
        }
    });
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);

    let mut count_builder =
        sqlx::QueryBuilder::new("SELECT count(*) AS total FROM users WHERE 1 = 1");
    push_directory_filters(&mut count_builder, &user, role, &search);
    let count_row = count_builder
        .build()
        .fetch_one(&state.pool)
        .await
        .map_err(ApiError::from)?;
    let total: i64 = count_row.try_get("total").map_err(ApiError::from)?;

    let mut builder =
        sqlx::QueryBuilder::new(format!("SELECT {BASIC_COLS} FROM users WHERE 1 = 1"));
    push_directory_filters(&mut builder, &user, role, &search);
    builder
        .push(" ORDER BY full_name, id LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);
    let rows = builder
        .build()
        .fetch_all(&state.pool)
        .await
        .map_err(ApiError::from)?;
    let privileged = user.role.can_administer_users();
    let items: Vec<Value> = rows.iter().map(|r| basic_user(r, privileged)).collect();
    Ok(Json(
        json!({ "users": items, "total": total, "limit": limit, "offset": offset }),
    ))
}

#[derive(Deserialize)]
pub struct CreateUserRequest {
    pub email: String,
    pub full_name: String,
    pub password: String,
    pub role: String,
    pub scope_mode: Option<String>,
    pub phone: Option<String>,
    pub employee_code: Option<String>,
    pub scopes: Option<Vec<ScopeInput>>,
}

pub async fn create_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Json(req): Json<CreateUserRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_department_manager(&user)?;
    let email = validate_email(&req.email)?;
    let full_name = req_text(&req.full_name, "full_name", 160)?;
    assert_password_policy(&req.password)?;
    let role = Role::parse(&req.role).ok_or_else(|| ApiError::bad_request("invalid role"))?;
    let scope_mode = match req.scope_mode.as_deref().unwrap_or("scoped") {
        "national" => "national",
        "scoped" => "scoped",
        _ => {
            return Err(ApiError::bad_request(
                "scope_mode must be 'national' or 'scoped'",
            ))
        }
    };
    let scopes = req.scopes.clone().unwrap_or_default();
    if scope_mode == "national" && !scopes.is_empty() {
        return Err(ApiError::bad_request(
            "national users must not have geographic scopes",
        ));
    }
    validate_scopes(&state.pool, &scopes).await?;
    let phone = opt_text(req.phone.clone(), "phone", 32)?;
    let employee_code = opt_text(req.employee_code.clone(), "employee_code", 32)?;
    let password_hash = hash_password(&req.password)?;

    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    let row = sqlx::query(
        "INSERT INTO users (email, full_name, password_hash, role, scope_mode, phone, employee_code, created_by, must_change_password) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, TRUE) RETURNING id",
    )
    .bind(&email)
    .bind(&full_name)
    .bind(&password_hash)
    .bind(role.as_str())
    .bind(scope_mode)
    .bind(&phone)
    .bind(&employee_code)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    let new_id: Uuid = row.try_get("id").map_err(ApiError::from)?;
    insert_scopes(&mut tx, new_id, &scopes)
        .await
        .map_err(ApiError::from)?;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "user_created",
        "user",
        &new_id.to_string(),
        &json!({ "email": email, "role": role.as_str() }),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": new_id, "email": email, "full_name": full_name,
            "role": role.as_str(), "scope_mode": scope_mode, "is_active": true,
        })),
    ))
}

pub async fn get_user(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let is_self = user.id == id;
    let is_dept_manager = user.role.can_administer_users();
    if !is_self && !is_dept_manager && !user.is_management() {
        return Err(ApiError::forbidden("you cannot view this user"));
    }
    let row = sqlx::query(&format!("SELECT {BASIC_COLS} FROM users WHERE id = $1"))
        .bind(id)
        .fetch_optional(&state.pool)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::not_found("user not found"))?;
    // Geographically scoped managers may only view users whose scopes overlap
    // theirs. Out-of-scope profiles are indistinguishable from missing ones
    // (404), so existence is never leaked. Scopes are reloaded per request,
    // so administrative scope changes apply immediately without re-login.
    if !is_self && !is_dept_manager && !user.is_national() {
        let target_scope_mode: String = row.try_get("scope_mode").map_err(ApiError::from)?;
        let visible = target_scope_mode == "scoped" && {
            let viewer_scopes = load_user_scopes(&state.pool, user.id).await?;
            let target_scopes = load_user_scopes(&state.pool, id).await?;
            scope_lists_overlap(&viewer_scopes, &target_scopes)
        };
        if !visible {
            return Err(ApiError::not_found("user not found"));
        }
    }
    let mut out = basic_user(&row, is_self || is_dept_manager);
    if is_self || is_dept_manager {
        let scope_rows = sqlx::query(
            "SELECT governorate_id, region_id, branch_id FROM user_scopes WHERE user_id = $1",
        )
        .bind(id)
        .fetch_all(&state.pool)
        .await
        .map_err(ApiError::from)?;
        let scopes: Vec<Value> = scope_rows
            .iter()
            .map(|r| {
                json!({
                    "governorate_id": r.try_get::<Uuid, _>("governorate_id").unwrap_or_default(),
                    "region_id": r.try_get::<Option<Uuid>, _>("region_id").unwrap_or(None),
                    "branch_id": r.try_get::<Option<Uuid>, _>("branch_id").unwrap_or(None),
                })
            })
            .collect();
        out["scopes"] = json!(scopes);
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
pub struct UpdateUserRequest {
    pub full_name: Option<String>,
    pub role: Option<String>,
    pub scope_mode: Option<String>,
    pub phone: Option<String>,
    pub employee_code: Option<String>,
    pub is_active: Option<bool>,
    pub scopes: Option<Vec<ScopeInput>>,
}

pub async fn update_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateUserRequest>,
) -> ApiResult<Json<Value>> {
    require_department_manager(&user)?;
    let current = sqlx::query("SELECT full_name, role, scope_mode, phone, employee_code, is_active FROM users WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&state.pool)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::not_found("user not found"))?;

    let new_full_name = match &req.full_name {
        Some(v) => req_text(v, "full_name", 160)?,
        None => current.try_get("full_name").map_err(ApiError::from)?,
    };
    let new_role = match &req.role {
        Some(v) => Role::parse(v).ok_or_else(|| ApiError::bad_request("invalid role"))?,
        None => Role::parse(
            &current
                .try_get::<String, _>("role")
                .map_err(ApiError::from)?,
        )
        .ok_or_else(|| ApiError::internal("corrupt user role"))?,
    };
    let new_scope_mode: String = match &req.scope_mode {
        Some(v) if v == "national" || v == "scoped" => v.clone(),
        Some(_) => {
            return Err(ApiError::bad_request(
                "scope_mode must be 'national' or 'scoped'",
            ))
        }
        None => current.try_get("scope_mode").map_err(ApiError::from)?,
    };
    let new_phone = match &req.phone {
        Some(v) => opt_text(Some(v.clone()), "phone", 32)?,
        None => current.try_get("phone").map_err(ApiError::from)?,
    };
    let new_employee_code = match &req.employee_code {
        Some(v) => opt_text(Some(v.clone()), "employee_code", 32)?,
        None => current.try_get("employee_code").map_err(ApiError::from)?,
    };
    let new_active: bool = req
        .is_active
        .unwrap_or_else(|| current.try_get("is_active").unwrap_or(true));

    if id == user.id && !new_active {
        return Err(ApiError::bad_request(
            "you cannot deactivate your own account",
        ));
    }
    if id == user.id && !new_role.can_administer_users() {
        return Err(ApiError::bad_request(
            "you cannot remove your own Department Manager role",
        ));
    }

    let old_role: String = current.try_get("role").map_err(ApiError::from)?;
    let old_scope: String = current.try_get("scope_mode").map_err(ApiError::from)?;
    let old_active: bool = current.try_get("is_active").map_err(ApiError::from)?;
    let revoke_sessions =
        old_role != new_role.as_str() || old_scope != new_scope_mode || old_active != new_active;

    if let Some(scopes) = &req.scopes {
        if new_scope_mode == "national" && !scopes.is_empty() {
            return Err(ApiError::bad_request(
                "national users must not have geographic scopes",
            ));
        }
        validate_scopes(&state.pool, scopes).await?;
    }

    let mut tx = state.pool.begin().await.map_err(ApiError::from)?;
    // Re-lock the row inside the transaction before writing.
    let _ = sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(ApiError::from)?;
    sqlx::query(
        "UPDATE users SET full_name = $1, role = $2, scope_mode = $3, phone = $4, employee_code = $5, \
         is_active = $6, token_version = token_version + CASE WHEN $7 THEN 1 ELSE 0 END \
         WHERE id = $8",
    )
    .bind(&new_full_name)
    .bind(new_role.as_str())
    .bind(&new_scope_mode)
    .bind(&new_phone)
    .bind(&new_employee_code)
    .bind(new_active)
    .bind(revoke_sessions)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    if let Some(scopes) = &req.scopes {
        sqlx::query("DELETE FROM user_scopes WHERE user_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(ApiError::from)?;
        insert_scopes(&mut tx, id, scopes)
            .await
            .map_err(ApiError::from)?;
    }

    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::record_conn(
        &mut tx,
        Some(user.id),
        "user_updated",
        "user",
        &id.to_string(),
        &json!({ "revoked_sessions": revoke_sessions }),
        &ip,
    )
    .await
    .map_err(ApiError::from)?;
    tx.commit().await.map_err(ApiError::from)?;

    let row = sqlx::query(&format!("SELECT {BASIC_COLS} FROM users WHERE id = $1"))
        .bind(id)
        .fetch_one(&state.pool)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(basic_user(&row, true)))
}

#[derive(Deserialize)]
pub struct SetPasswordRequest {
    pub password: String,
}

pub async fn set_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(req): Json<SetPasswordRequest>,
) -> ApiResult<Json<Value>> {
    require_department_manager(&user)?;
    assert_password_policy(&req.password)?;
    let hash = hash_password(&req.password)?;
    let updated = sqlx::query(
        "UPDATE users SET password_hash = $1, token_version = token_version + 1, \
         must_change_password = TRUE WHERE id = $2",
    )
    .bind(&hash)
    .bind(id)
    .execute(&state.pool)
    .await
    .map_err(ApiError::from)?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::not_found("user not found"));
    }
    // Recovery path: an authorized admin reset also clears the target's
    // login-delay and password-change failure counters.
    if let Ok(Some(email)) =
        sqlx::query_scalar::<_, String>("SELECT email FROM users WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await
    {
        state.clear_account_failures(&email).await;
    }
    state.clear_password_change_failures(id).await;
    let ip = client_ip(&headers, state.config.trust_proxy_headers);
    audit::record_best_effort(
        &state.pool,
        Some(user.id),
        "user_password_reset",
        "user",
        &id.to_string(),
        json!({}),
        &ip,
    )
    .await;
    Ok(Json(json!({ "ok": true })))
}
