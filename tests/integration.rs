//! PostgreSQL + full-HTTP integration tests (role matrix, lifecycle, auth,
//! security headers, audit integrity). These run against a real database and
//! the real axum router over raw HTTP.
//!
//! Requires TEST_DATABASE_URL (see .github/workflows/ci.yml for the CI service).
//! When unset, each test prints SKIPPED and returns — CI always sets it, so a
//! green CI run here means the tests really executed.

use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

use risk_management::{auth::hash_password, config::AppConfig, state::AppState};

const PASSWORD: &str = "integration-password-1";

struct TestServer {
    addr: SocketAddr,
    pool: PgPool,
    task: tokio::task::JoinHandle<()>,
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

/// Rate-limiter-relevant config knobs for `start_with` (defaults mirror
/// `AppConfig::from_env` production defaults).
#[derive(Clone)]
struct RateCfg {
    trust_proxy_headers: bool,
    window_secs: u64,
    account_ip_max: u64,
    ip_max: u64,
    delay_after: u64,
    delay_max_ms: u64,
    password_change_max: u64,
}

impl Default for RateCfg {
    fn default() -> Self {
        Self {
            trust_proxy_headers: false,
            window_secs: 900,
            account_ip_max: 10,
            ip_max: 50,
            delay_after: 5,
            delay_max_ms: 3_000,
            password_change_max: 5,
        }
    }
}

async fn start() -> Option<TestServer> {
    start_with(RateCfg::default()).await
}

async fn start_with(rate: RateCfg) -> Option<TestServer> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&url)
        .await
        .expect("connect TEST_DATABASE_URL");
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("run migrations");
    let config = AppConfig {
        database_url: url,
        jwt_secret: "integration-test-secret-not-for-production".to_string(),
        bind_addr: "127.0.0.1:0".to_string(),
        frontend_dir: "./frontend".to_string(),
        cookie_secure: false,
        token_ttl_hours: 12,
        cors_origin: None,
        trust_proxy_headers: rate.trust_proxy_headers,
        login_window_secs: rate.window_secs,
        login_account_ip_max_failures: rate.account_ip_max,
        login_ip_max_failures: rate.ip_max,
        login_delay_after_failures: rate.delay_after,
        login_delay_max_ms: rate.delay_max_ms,
        password_change_max_failures: rate.password_change_max,
        db_max_connections: 10,
    };
    let app = risk_management::build_router(AppState::new(pool.clone(), config));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Some(TestServer { addr, pool, task })
}

async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: Option<&Value>,
) -> Resp {
    http_h(addr, method, path, cookie, body, &[]).await
}

async fn http_h(
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: Option<&Value>,
    extra_headers: &[(&str, &str)],
) -> Resp {
    let mut stream = TcpStream::connect(addr).await.expect("connect server");
    let body_str = body.map(|b| b.to_string()).unwrap_or_default();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    if let Some(c) = cookie {
        req.push_str(&format!("Cookie: {c}\r\n"));
    }
    for (name, value) in extra_headers {
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body_str.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(&body_str);
    stream
        .write_all(req.as_bytes())
        .await
        .expect("write request");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.expect("read response");
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, resp_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .unwrap_or("")
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let headers = lines
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
        })
        .collect();
    Resp {
        status,
        headers,
        body: resp_body.to_string(),
    }
}

fn cookie_of(resp: &Resp) -> String {
    resp.header("set-cookie")
        .expect("set-cookie header")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_string()
}

fn expect_status(resp: &Resp, want: u16, ctx: &str) {
    assert_eq!(
        resp.status, want,
        "{ctx}: expected HTTP {want}, got {} body={}",
        resp.status, resp.body
    );
}

/// Create a user directly in the DB. Returns (id, email).
async fn make_user(pool: &PgPool, role: &str, scope_mode: &str) -> (Uuid, String) {
    let email = format!("u-{}@test.local", Uuid::new_v4());
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, full_name, password_hash, role, scope_mode) \
         VALUES ($1, 'Test User', $2, $3, $4) RETURNING id",
    )
    .bind(&email)
    .bind(hash_password(PASSWORD).expect("hash"))
    .bind(role)
    .bind(scope_mode)
    .fetch_one(pool)
    .await
    .expect("insert user");
    (id, email)
}

/// Insert one geographic scope row for a user (test seeding helper).
async fn add_scope(
    pool: &PgPool,
    user_id: Uuid,
    governorate_id: Uuid,
    region_id: Option<Uuid>,
    branch_id: Option<Uuid>,
) {
    sqlx::query(
        "INSERT INTO user_scopes (user_id, governorate_id, region_id, branch_id) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(user_id)
    .bind(governorate_id)
    .bind(region_id)
    .bind(branch_id)
    .execute(pool)
    .await
    .expect("insert user scope");
}

async fn login_cookie(addr: SocketAddr, email: &str, password: &str) -> String {
    let resp = http(
        addr,
        "POST",
        "/api/auth/login",
        None,
        Some(&json!({ "email": email, "password": password })),
    )
    .await;
    expect_status(&resp, 200, "login");
    cookie_of(&resp)
}

/// One login attempt, optionally carrying an X-Forwarded-For value so the
/// trusted-proxy limiter buckets can be exercised end to end.
async fn login_attempt(addr: SocketAddr, email: &str, password: &str, xff: Option<&str>) -> Resp {
    let headers: Vec<(&str, &str)> = match xff {
        Some(ip) => vec![("X-Forwarded-For", ip)],
        None => Vec::new(),
    };
    http_h(
        addr,
        "POST",
        "/api/auth/login",
        None,
        Some(&json!({ "email": email, "password": password })),
        &headers,
    )
    .await
}

struct Geo {
    governorate_id: Uuid,
    region_id: Uuid,
    branch1: Uuid,
    branch2: Uuid,
}

async fn make_geo(pool: &PgPool) -> Geo {
    let suffix = Uuid::new_v4().simple().to_string()[..8].to_string();
    let governorate_id: Uuid =
        sqlx::query_scalar("SELECT id FROM governorates ORDER BY code LIMIT 1")
            .fetch_one(pool)
            .await
            .expect("seeded governorate exists");
    let region_id: Uuid = sqlx::query_scalar(
        "INSERT INTO regions (governorate_id, name_ar) VALUES ($1, $2) RETURNING id",
    )
    .bind(governorate_id)
    .bind(format!("منطقة اختبار {suffix}"))
    .fetch_one(pool)
    .await
    .expect("insert region");
    let branch1: Uuid = sqlx::query_scalar(
        "INSERT INTO branches (governorate_id, region_id, name_ar) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(governorate_id)
    .bind(region_id)
    .bind(format!("فرع اختبار 1 {suffix}"))
    .fetch_one(pool)
    .await
    .expect("insert branch1");
    let branch2: Uuid = sqlx::query_scalar(
        "INSERT INTO branches (governorate_id, region_id, name_ar) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(governorate_id)
    .bind(region_id)
    .bind(format!("فرع اختبار 2 {suffix}"))
    .fetch_one(pool)
    .await
    .expect("insert branch2");
    Geo {
        governorate_id,
        region_id,
        branch1,
        branch2,
    }
}

/// Create a ticket via HTTP as the given manager. Returns (uuid, public_code).
async fn make_ticket(
    addr: SocketAddr,
    mgr_cookie: &str,
    geo: &Geo,
    branch: Uuid,
    officer_id: Uuid,
    manager_id: Uuid,
) -> (String, String) {
    let resp = http(
        addr,
        "POST",
        "/api/tickets",
        Some(mgr_cookie),
        Some(&json!({
            "governorate_id": geo.governorate_id,
            "region_id": geo.region_id,
            "branch_id": branch,
            "customer_name": "عميل اختبار التكامل",
            "customer_phone": "01000000000",
            "financing_type": "تمويل نشاط",
            "application_no": "APP-1",
            "application_amount": "150000",
            "finance_purpose": "شراء بضاعة",
            "assigned_officer_id": officer_id,
            "responsible_manager_id": manager_id,
            "scheduled_visit_date": "2027-01-10",
            "schedule_reason": "جدولة أولية",
        })),
    )
    .await;
    expect_status(&resp, 201, "create ticket");
    let v = resp.json();
    (
        v["id"].as_str().expect("ticket id").to_string(),
        v["public_code"].as_str().expect("public_code").to_string(),
    )
}

async fn get_ticket(addr: SocketAddr, cookie: &str, code: &str) -> Resp {
    http(
        addr,
        "GET",
        &format!("/api/tickets/{code}"),
        Some(cookie),
        None,
    )
    .await
}

fn ticket_status(resp: &Resp) -> String {
    resp.json()["ticket"]["status"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

// ------------------------------------------------------------------- tests
#[tokio::test]
async fn lifecycle_full_workflow() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED lifecycle_full_workflow: TEST_DATABASE_URL not set");
        return;
    };
    let (mgr_id, mgr_email) = make_user(&srv.pool, "risk_department_manager", "national").await;
    let (officer_id, officer_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    let geo = make_geo(&srv.pool).await;
    let mgr = login_cookie(srv.addr, &mgr_email, PASSWORD).await;
    let off = login_cookie(srv.addr, &officer_email, PASSWORD).await;

    let (_uuid, code) = make_ticket(srv.addr, &mgr, &geo, geo.branch1, officer_id, mgr_id).await;
    let base = format!("/api/tickets/{code}");

    // Availability before admin approval must conflict.
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/record-availability"),
        Some(&off),
        Some(&json!({"status":"available"})),
    )
    .await;
    expect_status(&r, 409, "availability before approval");

    // Record external admin approval, then customer unavailable.
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/record-admin-approval"),
        Some(&off),
        Some(&json!({"status":"approved","note":"تم خارج المنصة"})),
    )
    .await;
    expect_status(&r, 200, "record admin approval");
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/record-availability"),
        Some(&off),
        Some(&json!({"status":"unavailable","note":"مسافر"})),
    )
    .await;
    expect_status(&r, 200, "record unavailable");
    let d = get_ticket(srv.addr, &mgr, &code).await;
    assert_eq!(ticket_status(&d), "awaiting_reschedule");

    // Manager postpones: new date, history kept (2 schedule rows), availability reset.
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/reschedule"),
        Some(&mgr),
        Some(&json!({"scheduled_visit_date":"2027-01-17","reason":"العميل غير متاح"})),
    )
    .await;
    expect_status(&r, 200, "reschedule");
    let d = get_ticket(srv.addr, &mgr, &code).await;
    let v = d.json();
    assert_eq!(
        v["schedules"].as_array().expect("schedules").len(),
        2,
        "schedule history kept"
    );
    assert_eq!(v["ticket"]["scheduled_visit_date"], "2027-01-17");
    assert_eq!(
        v["ticket"]["availability_status"], "unknown",
        "availability reconfirmation required"
    );

    // Reconfirm availability, movement, visit.
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/record-availability"),
        Some(&off),
        Some(&json!({"status":"available"})),
    )
    .await;
    expect_status(&r, 200, "record available after reschedule");
    assert_eq!(
        ticket_status(&get_ticket(srv.addr, &off, &code).await),
        "scheduled"
    );
    for (step, want) in [
        ("movement/start", "en_route"),
        ("visit/start", "visit_in_progress"),
        ("visit/complete", "visit_completed"),
    ] {
        let r = http(
            srv.addr,
            "POST",
            &format!("{base}/{step}"),
            Some(&off),
            Some(&json!({})),
        )
        .await;
        expect_status(&r, 200, step);
        assert_eq!(
            ticket_status(&get_ticket(srv.addr, &off, &code).await),
            want,
            "{step} status"
        );
    }

    // Report draft + submission v1, correction, resubmission v2.
    let plain1 = "تقرير اختبار — الإصدار الأول";
    let r = http(
        srv.addr,
        "PUT",
        &format!("{base}/report-draft"),
        Some(&off),
        Some(&json!({"draft_data":{"clientName":"عميل"}})),
    )
    .await;
    expect_status(&r, 200, "put draft");
    let r = http(srv.addr, "POST", &format!("{base}/report/submit"), Some(&off), Some(&json!({"draft_data":{"clientName":"عميل"},"plain_text":plain1,"html_snapshot":"<p>x</p>"}))).await;
    expect_status(&r, 200, "submit v1");
    assert_eq!(r.json()["version"], 1);
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/review/request-correction"),
        Some(&mgr),
        Some(&json!({"comment":"يرجى مراجعة البند الثاني"})),
    )
    .await;
    expect_status(&r, 200, "request correction");
    assert_eq!(
        ticket_status(&get_ticket(srv.addr, &mgr, &code).await),
        "correction_requested"
    );
    let plain2 = "تقرير اختبار — الإصدار الثاني المصحح";
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/report/submit"),
        Some(&off),
        Some(&json!({"plain_text":plain2,"html_snapshot":"<p>y</p>"})),
    )
    .await;
    expect_status(&r, 200, "submit v2");
    assert_eq!(r.json()["version"], 2);
    let r = http(srv.addr, "GET", &format!("{base}/report"), Some(&mgr), None).await;
    expect_status(&r, 200, "get latest report");
    assert_eq!(
        r.json()["plain_text"],
        plain2,
        "server stores submitted text verbatim"
    );
    let r = http(
        srv.addr,
        "GET",
        &format!("{base}/reports"),
        Some(&mgr),
        None,
    )
    .await;
    let versions: Vec<Value> = r.json()["reports"].as_array().expect("reports").clone();
    assert!(
        versions
            .iter()
            .any(|x| x["version"] == 1 && x["status"] == "superseded"),
        "v1 superseded: {versions:?}"
    );
    assert!(
        versions
            .iter()
            .any(|x| x["version"] == 2 && x["status"] == "submitted"),
        "v2 submitted"
    );

    // Final decision closes the ticket; further officer actions conflict.
    let r = http(srv.addr, "POST", &format!("{base}/review/final-decision"), Some(&mgr), Some(&json!({"final_evaluation_amount":"150000","final_decision":"approved","review_comment":"موافقة"}))).await;
    expect_status(&r, 200, "final decision");
    let d = get_ticket(srv.addr, &mgr, &code).await;
    assert_eq!(ticket_status(&d), "closed");
    assert!(d.json()["ticket"]["final_evaluation_amount"]
        .as_str()
        .unwrap_or("")
        .contains("150000"));
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/record-availability"),
        Some(&off),
        Some(&json!({"status":"available"})),
    )
    .await;
    expect_status(&r, 409, "closed ticket rejects officer actions");

    // Activity log is chronological and complete.
    let detail_v = d.json();
    let actions: Vec<&str> = detail_v["activities"]
        .as_array()
        .expect("activities")
        .iter()
        .filter_map(|a| a["action"].as_str())
        .collect();
    for want in [
        "created",
        "admin_approval_recorded",
        "availability_recorded",
        "rescheduled",
        "movement_started",
        "visit_started",
        "visit_completed",
        "report_submitted",
        "correction_requested",
        "final_decision_recorded",
    ] {
        assert!(
            actions.contains(&want),
            "activity {want} present in {actions:?}"
        );
    }

    // Audit history rows cannot be UPDATEd (migration 03 triggers).
    let ticket_uuid: Uuid = code_id(&d);
    let upd = sqlx::query("UPDATE ticket_activities SET action = 'tampered' WHERE ticket_id = $1")
        .bind(ticket_uuid)
        .execute(&srv.pool)
        .await;
    assert!(upd.is_err(), "UPDATE on ticket_activities must be blocked");
    let upd2 = sqlx::query("UPDATE audit_logs SET action = 'tampered' WHERE entity_id = $1")
        .bind(ticket_uuid.to_string())
        .execute(&srv.pool)
        .await;
    assert!(upd2.is_err(), "UPDATE on audit_logs must be blocked");

    srv.task.abort();
}

fn code_id(detail: &Resp) -> Uuid {
    detail.json()["ticket"]["id"]
        .as_str()
        .expect("id")
        .parse()
        .expect("uuid")
}

#[tokio::test]
async fn role_matrix_officers() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED role_matrix_officers: TEST_DATABASE_URL not set");
        return;
    };
    let (mgr_id, mgr_email) = make_user(&srv.pool, "risk_supervisor", "national").await;
    let (officer_a, email_a) = make_user(&srv.pool, "risk_officer", "scoped").await;
    let (_officer_b, email_b) = make_user(&srv.pool, "risk_officer", "scoped").await;
    let (senior_id, senior_email) = make_user(&srv.pool, "senior_risk_officer", "scoped").await;
    let geo = make_geo(&srv.pool).await;
    let mgr = login_cookie(srv.addr, &mgr_email, PASSWORD).await;
    let cook_a = login_cookie(srv.addr, &email_a, PASSWORD).await;
    let cook_b = login_cookie(srv.addr, &email_b, PASSWORD).await;
    let cook_senior = login_cookie(srv.addr, &senior_email, PASSWORD).await;

    let (ticket_uuid, code) =
        make_ticket(srv.addr, &mgr, &geo, geo.branch1, officer_a, mgr_id).await;

    // Assigned officer (by code and by UUID) and assigned senior (own ticket) work.
    expect_status(
        &get_ticket(srv.addr, &cook_a, &code).await,
        200,
        "officer A by code",
    );
    expect_status(
        &get_ticket(srv.addr, &cook_a, &ticket_uuid).await,
        200,
        "officer A by uuid",
    );
    let (_su, senior_code) =
        make_ticket(srv.addr, &mgr, &geo, geo.branch1, senior_id, mgr_id).await;
    expect_status(
        &get_ticket(srv.addr, &cook_senior, &senior_code).await,
        200,
        "senior own ticket",
    );

    // Unassigned officer/senior: uniform 404 on every ticket-scoped surface.
    expect_status(
        &get_ticket(srv.addr, &cook_b, &code).await,
        404,
        "officer B detail",
    );
    expect_status(
        &get_ticket(srv.addr, &cook_senior, &code).await,
        404,
        "unassigned senior detail",
    );
    let r = http(
        srv.addr,
        "PUT",
        &format!("/api/tickets/{code}/report-draft"),
        Some(&cook_b),
        Some(&json!({"draft_data":{}})),
    )
    .await;
    expect_status(&r, 404, "officer B draft");
    let r = http(
        srv.addr,
        "POST",
        &format!("/api/tickets/{code}/report/submit"),
        Some(&cook_b),
        Some(&json!({"plain_text":"x"})),
    )
    .await;
    expect_status(&r, 404, "officer B submit");
    let r = http(
        srv.addr,
        "POST",
        &format!("/api/tickets/{code}/movement/start"),
        Some(&cook_b),
        Some(&json!({})),
    )
    .await;
    expect_status(&r, 404, "officer B movement");
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/tickets/{code}/activities"),
        Some(&cook_b),
        None,
    )
    .await;
    expect_status(&r, 404, "officer B activities");

    // Lists are scoped server-side.
    let r = http(
        srv.addr,
        "GET",
        "/api/tickets?limit=200",
        Some(&cook_b),
        None,
    )
    .await;
    expect_status(&r, 200, "officer B list");
    assert!(
        !r.body.contains(&code),
        "officer B list must not contain A's ticket"
    );
    let r = http(
        srv.addr,
        "GET",
        "/api/tickets?limit=200",
        Some(&cook_a),
        None,
    )
    .await;
    assert!(r.body.contains(&code), "officer A list contains own ticket");

    // Officers cannot create tickets or use the directory.
    let r = http(
        srv.addr,
        "POST",
        "/api/tickets",
        Some(&cook_a),
        Some(&json!({
            "governorate_id": geo.governorate_id,
            "region_id": geo.region_id,
            "branch_id": geo.branch1,
            "customer_name": "محاولة موظف",
            "assigned_officer_id": officer_a,
        })),
    )
    .await;
    expect_status(&r, 403, "officer create ticket");
    let r = http(srv.addr, "GET", "/api/users", Some(&cook_a), None).await;
    expect_status(&r, 403, "officer user directory");

    srv.task.abort();
}

#[tokio::test]
async fn role_matrix_management_equal() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED role_matrix_management_equal: TEST_DATABASE_URL not set");
        return;
    };
    let (officer_id, officer_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    let off = login_cookie(srv.addr, &officer_email, PASSWORD).await;
    let geo = make_geo(&srv.pool).await;

    for role in [
        "risk_team_leader",
        "risk_supervisor",
        "risk_area_manager",
        "risk_department_manager",
    ] {
        let (mgr_id, mgr_email) = make_user(&srv.pool, role, "national").await;
        let mgr = login_cookie(srv.addr, &mgr_email, PASSWORD).await;
        let (_u, code) = make_ticket(srv.addr, &mgr, &geo, geo.branch1, officer_id, mgr_id).await;
        let base = format!("/api/tickets/{code}");
        expect_status(
            &get_ticket(srv.addr, &mgr, &code).await,
            200,
            &format!("{role} views ticket"),
        );

        let r = http(
            srv.addr,
            "POST",
            &format!("{base}/record-admin-approval"),
            Some(&off),
            Some(&json!({"status":"approved"})),
        )
        .await;
        expect_status(&r, 200, &format!("{role}: officer approval"));
        let r = http(
            srv.addr,
            "POST",
            &format!("{base}/record-availability"),
            Some(&off),
            Some(&json!({"status":"available"})),
        )
        .await;
        expect_status(&r, 200, &format!("{role}: officer availability"));
        let r = http(
            srv.addr,
            "POST",
            &format!("{base}/visit/start"),
            Some(&off),
            Some(&json!({})),
        )
        .await;
        expect_status(&r, 200, &format!("{role}: visit start"));
        let r = http(
            srv.addr,
            "POST",
            &format!("{base}/visit/complete"),
            Some(&off),
            Some(&json!({})),
        )
        .await;
        expect_status(&r, 200, &format!("{role}: visit complete"));
        let r = http(
            srv.addr,
            "POST",
            &format!("{base}/review/final-decision"),
            Some(&mgr),
            Some(&json!({"final_evaluation_amount":"90000","final_decision":"approved"})),
        )
        .await;
        expect_status(&r, 200, &format!("{role}: final decision"));
        assert_eq!(
            ticket_status(&get_ticket(srv.addr, &mgr, &code).await),
            "closed",
            "{role} closed"
        );
    }
    srv.task.abort();
}

#[tokio::test]
async fn scoped_manager_isolation() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED scoped_manager_isolation: TEST_DATABASE_URL not set");
        return;
    };
    let (dept_id, dept_email) = make_user(&srv.pool, "risk_department_manager", "national").await;
    let (officer_id, _oe) = make_user(&srv.pool, "risk_officer", "scoped").await;
    let (scoped_id, scoped_email) = make_user(&srv.pool, "risk_area_manager", "scoped").await;
    let geo = make_geo(&srv.pool).await;
    sqlx::query("INSERT INTO user_scopes (user_id, governorate_id, region_id, branch_id) VALUES ($1, $2, $3, $4)")
        .bind(scoped_id)
        .bind(geo.governorate_id)
        .bind(geo.region_id)
        .bind(geo.branch1)
        .execute(&srv.pool)
        .await
        .expect("insert scope");
    let dept = login_cookie(srv.addr, &dept_email, PASSWORD).await;
    let scoped = login_cookie(srv.addr, &scoped_email, PASSWORD).await;

    let (_u1, code1) = make_ticket(srv.addr, &dept, &geo, geo.branch1, officer_id, dept_id).await;
    let (_u2, code2) = make_ticket(srv.addr, &dept, &geo, geo.branch2, officer_id, dept_id).await;

    expect_status(
        &get_ticket(srv.addr, &scoped, &code1).await,
        200,
        "scoped mgr in-scope detail",
    );
    expect_status(
        &get_ticket(srv.addr, &scoped, &code2).await,
        404,
        "scoped mgr out-of-scope detail hidden",
    );
    let r = http(
        srv.addr,
        "GET",
        "/api/tickets?limit=200",
        Some(&scoped),
        None,
    )
    .await;
    expect_status(&r, 200, "scoped mgr list");
    assert!(
        r.body.contains(&code1) && !r.body.contains(&code2),
        "scoped list filters by geography"
    );
    let r = http(
        srv.addr,
        "POST",
        &format!("/api/tickets/{code2}/reschedule"),
        Some(&scoped),
        Some(&json!({"scheduled_visit_date":"2027-02-01"})),
    )
    .await;
    expect_status(&r, 404, "scoped mgr cannot reschedule out-of-scope");

    // Scoped manager cannot create tickets outside scope; national can.
    let r = http(srv.addr, "POST", "/api/tickets", Some(&scoped), Some(&json!({
        "governorate_id": geo.governorate_id, "region_id": geo.region_id, "branch_id": geo.branch2,
        "customer_name": "خارج النطاق", "assigned_officer_id": officer_id,
    }))).await;
    expect_status(&r, 403, "scoped mgr create out-of-scope");

    srv.task.abort();
}

#[tokio::test]
async fn auth_flow_and_revocation() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED auth_flow_and_revocation: TEST_DATABASE_URL not set");
        return;
    };
    let (_id, email) = make_user(&srv.pool, "risk_officer", "scoped").await;

    let r = http(
        srv.addr,
        "POST",
        "/api/auth/login",
        None,
        Some(&json!({"email":email,"password":"wrong-password"})),
    )
    .await;
    expect_status(&r, 401, "wrong password");
    let r = http(
        srv.addr,
        "POST",
        "/api/auth/login",
        None,
        Some(&json!({"email":"nobody@test.local","password":"whatever-123"})),
    )
    .await;
    expect_status(&r, 401, "unknown email");

    let cookie1 = login_cookie(srv.addr, &email, PASSWORD).await;
    expect_status(
        &http(srv.addr, "GET", "/api/auth/me", Some(&cookie1), None).await,
        200,
        "me with cookie",
    );

    let r = http(
        srv.addr,
        "POST",
        "/api/auth/change-password",
        Some(&cookie1),
        Some(&json!({"current_password":"nope-nope-nope","new_password":"new-password-123"})),
    )
    .await;
    expect_status(&r, 401, "change with wrong current");
    let r = http(
        srv.addr,
        "POST",
        "/api/auth/change-password",
        Some(&cookie1),
        Some(&json!({"current_password":PASSWORD,"new_password":"new-password-123"})),
    )
    .await;
    expect_status(&r, 200, "change password");
    expect_status(
        &http(srv.addr, "GET", "/api/auth/me", Some(&cookie1), None).await,
        401,
        "old token revoked after change",
    );

    let cookie2 = login_cookie(srv.addr, &email, "new-password-123").await;
    expect_status(
        &http(srv.addr, "GET", "/api/auth/me", Some(&cookie2), None).await,
        200,
        "re-login works",
    );
    let r = http(
        srv.addr,
        "POST",
        "/api/auth/logout",
        Some(&cookie2),
        Some(&json!({})),
    )
    .await;
    expect_status(&r, 200, "logout");
    expect_status(
        &http(srv.addr, "GET", "/api/auth/me", Some(&cookie2), None).await,
        401,
        "token revoked after logout",
    );

    srv.task.abort();
}

#[tokio::test]
async fn must_change_password_flow() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED must_change_password_flow: TEST_DATABASE_URL not set");
        return;
    };
    let (_dept_id, dept_email) = make_user(&srv.pool, "risk_department_manager", "national").await;
    let dept_cookie = login_cookie(srv.addr, &dept_email, PASSWORD).await;

    // Administrator-issued initial password (API creation flags must-change).
    let email = format!("mustchange-{}@test.local", Uuid::new_v4());
    let initial = "initial-password-1";
    let r = http(
        srv.addr,
        "POST",
        "/api/users",
        Some(&dept_cookie),
        Some(&json!({
            "email": email, "full_name": "Must Change", "password": initial,
            "role": "risk_officer", "scope_mode": "scoped", "scopes": [],
        })),
    )
    .await;
    expect_status(&r, 201, "dept manager creates user with initial password");
    let created: serde_json::Value =
        serde_json::from_str(&r.body).expect("create response is json");
    let user_id = created["id"].as_str().expect("created user id").to_string();

    let cookie = login_cookie(srv.addr, &email, initial).await;

    // Allowlisted identity endpoint works and reports the flag.
    let r = http(srv.addr, "GET", "/api/auth/me", Some(&cookie), None).await;
    expect_status(&r, 200, "me allowed while must-change");
    let me: serde_json::Value = serde_json::from_str(&r.body).expect("me is json");
    assert_eq!(
        me["must_change_password"], true,
        "initial user flagged must-change: {me}"
    );

    // Every other protected route is rejected server-side with the dedicated code.
    let r = http(srv.addr, "GET", "/api/tickets", Some(&cookie), None).await;
    expect_status(&r, 403, "ticket list blocked while must-change");
    let err: serde_json::Value = serde_json::from_str(&r.body).expect("error is json");
    assert_eq!(
        err["error"]["code"], "password_change_required",
        "dedicated error code: {err}"
    );
    expect_status(
        &http(srv.addr, "GET", "/api/users", Some(&cookie), None).await,
        403,
        "user directory blocked while must-change",
    );
    expect_status(
        &http(
            srv.addr,
            "POST",
            "/api/tickets",
            Some(&cookie),
            Some(&json!({})),
        )
        .await,
        403,
        "ticket create blocked while must-change",
    );

    // Reusing the current password does not complete the change.
    expect_status(
        &http(
            srv.addr,
            "POST",
            "/api/auth/change-password",
            Some(&cookie),
            Some(&json!({"current_password": initial, "new_password": initial})),
        )
        .await,
        400,
        "reuse of current password rejected",
    );
    expect_status(
        &http(
            srv.addr,
            "POST",
            "/api/auth/change-password",
            Some(&cookie),
            Some(
                &json!({"current_password": "nope-nope-nope", "new_password": "chosen-password-2"}),
            ),
        )
        .await,
        401,
        "change with wrong current rejected",
    );

    // A proper change succeeds, clears the flag, and revokes the old session.
    expect_status(
        &http(
            srv.addr,
            "POST",
            "/api/auth/change-password",
            Some(&cookie),
            Some(&json!({"current_password": initial, "new_password": "chosen-password-2"})),
        )
        .await,
        200,
        "mandatory change succeeds",
    );
    expect_status(
        &http(srv.addr, "GET", "/api/auth/me", Some(&cookie), None).await,
        401,
        "old session revoked after mandatory change",
    );
    expect_status(
        &http(
            srv.addr,
            "POST",
            "/api/auth/login",
            None,
            Some(&json!({"email": email, "password": initial})),
        )
        .await,
        401,
        "initial password no longer works",
    );

    let cookie2 = login_cookie(srv.addr, &email, "chosen-password-2").await;
    let r = http(srv.addr, "GET", "/api/auth/me", Some(&cookie2), None).await;
    expect_status(&r, 200, "re-login with chosen password");
    let me: serde_json::Value = serde_json::from_str(&r.body).expect("me is json");
    assert_eq!(
        me["must_change_password"], false,
        "flag cleared after change: {me}"
    );
    expect_status(
        &http(srv.addr, "GET", "/api/tickets", Some(&cookie2), None).await,
        200,
        "tickets unlocked after change",
    );

    // An administrator reset re-arms the flag.
    expect_status(
        &http(
            srv.addr,
            "POST",
            &format!("/api/users/{user_id}/password"),
            Some(&dept_cookie),
            Some(&json!({"password": "reset-password-3"})),
        )
        .await,
        200,
        "admin reset",
    );
    let cookie3 = login_cookie(srv.addr, &email, "reset-password-3").await;
    let r = http(srv.addr, "GET", "/api/auth/me", Some(&cookie3), None).await;
    let me: serde_json::Value = serde_json::from_str(&r.body).expect("me is json");
    assert_eq!(
        me["must_change_password"], true,
        "admin reset re-arms must-change: {me}"
    );
    expect_status(
        &http(srv.addr, "GET", "/api/tickets", Some(&cookie3), None).await,
        403,
        "tickets blocked again after admin reset",
    );

    srv.task.abort();
}

#[tokio::test]
async fn user_admin_permissions_and_redaction() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED user_admin_permissions_and_redaction: TEST_DATABASE_URL not set");
        return;
    };
    let (_dept_id, dept_email) = make_user(&srv.pool, "risk_department_manager", "national").await;
    let (_tl_id, tl_email) = make_user(&srv.pool, "risk_team_leader", "national").await;
    let dept = login_cookie(srv.addr, &dept_email, PASSWORD).await;
    let tl = login_cookie(srv.addr, &tl_email, PASSWORD).await;

    let new_email = format!("created-{}@test.local", Uuid::new_v4());
    let r = http(
        srv.addr,
        "POST",
        "/api/users",
        Some(&dept),
        Some(&json!({
            "email": new_email, "full_name": "Created User", "password": "created-password-1",
            "role": "risk_officer", "scope_mode": "scoped", "phone": "01012345678", "scopes": [],
        })),
    )
    .await;
    expect_status(&r, 201, "dept manager creates user");
    let r = http(srv.addr, "POST", "/api/users", Some(&tl), Some(&json!({
        "email": format!("x-{}@test.local", Uuid::new_v4()), "full_name": "X", "password": "created-password-1", "role": "risk_officer",
    }))).await;
    expect_status(&r, 403, "team leader cannot create users");

    let r = http(srv.addr, "GET", "/api/users", Some(&dept), None).await;
    expect_status(&r, 200, "dept lists users");
    let dept_body = r.json();
    let entry = dept_body["users"]
        .as_array()
        .expect("users")
        .iter()
        .find(|u| u["email"] == new_email)
        .expect("created user listed");
    assert_eq!(entry["phone"], "01012345678", "dept manager sees phone");
    let r = http(srv.addr, "GET", "/api/users", Some(&tl), None).await;
    let tl_body = r.json();
    let entry = tl_body["users"]
        .as_array()
        .expect("users")
        .iter()
        .find(|u| u["email"] == new_email)
        .expect("created user listed for tl");
    assert_eq!(
        entry["phone"], "",
        "non-privileged manager does not see phone"
    );

    srv.task.abort();
}

#[tokio::test]
async fn user_directory_scoping() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED user_directory_scoping: TEST_DATABASE_URL not set");
        return;
    };
    let geo = make_geo(&srv.pool).await;
    let (_dept_id, dept_email) = make_user(&srv.pool, "risk_department_manager", "national").await;
    let (_nat_sup_id, nat_sup_email) = make_user(&srv.pool, "risk_supervisor", "national").await;
    let (viewer_id, viewer_email) = make_user(&srv.pool, "risk_area_manager", "scoped").await;
    add_scope(
        &srv.pool,
        viewer_id,
        geo.governorate_id,
        Some(geo.region_id),
        Some(geo.branch1),
    )
    .await;

    let (officer_in_id, officer_in_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    add_scope(
        &srv.pool,
        officer_in_id,
        geo.governorate_id,
        Some(geo.region_id),
        Some(geo.branch1),
    )
    .await;
    let (officer_gov_id, officer_gov_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    add_scope(&srv.pool, officer_gov_id, geo.governorate_id, None, None).await;
    let (officer_out_id, officer_out_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    add_scope(
        &srv.pool,
        officer_out_id,
        geo.governorate_id,
        Some(geo.region_id),
        Some(geo.branch2),
    )
    .await;
    let (_officer_ns_id, officer_ns_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    let (_officer_nat_id, officer_nat_email) =
        make_user(&srv.pool, "risk_officer", "national").await;
    let (_mgr_out_id, mgr_out_email) = make_user(&srv.pool, "risk_supervisor", "scoped").await;
    let mgr_out_id = _mgr_out_id;
    add_scope(
        &srv.pool,
        mgr_out_id,
        geo.governorate_id,
        Some(geo.region_id),
        Some(geo.branch2),
    )
    .await;
    for (id, name, phone) in [
        (officer_in_id, "Officer InScope Unique", "01098765432"),
        (officer_out_id, "Officer OutScope Unique", ""),
        (officer_gov_id, "Officer GovWildcard Unique", ""),
    ] {
        sqlx::query("UPDATE users SET full_name = $2, phone = $3 WHERE id = $1")
            .bind(id)
            .bind(name)
            .bind(phone)
            .execute(&srv.pool)
            .await
            .expect("name/phone seed");
    }

    let dept = login_cookie(srv.addr, &dept_email, PASSWORD).await;
    let nat_sup = login_cookie(srv.addr, &nat_sup_email, PASSWORD).await;
    let viewer = login_cookie(srv.addr, &viewer_email, PASSWORD).await;
    let officer_in = login_cookie(srv.addr, &officer_in_email, PASSWORD).await;

    let has = |emails: &[String], needle: &str| emails.iter().any(|e| e.as_str() == needle);
    let emails_of = |resp: &Resp| -> Vec<String> {
        resp.json()["users"]
            .as_array()
            .expect("users array")
            .iter()
            .filter_map(|u| u["email"].as_str().map(|e| e.to_string()))
            .collect()
    };

    // Scoped manager: self + overlapping users only. National-scope users and
    // scope-less scoped users never overlap, so they stay hidden.
    let r = http(srv.addr, "GET", "/api/users?limit=500", Some(&viewer), None).await;
    expect_status(&r, 200, "scoped manager lists directory");
    let emails = emails_of(&r);
    for want in [&viewer_email, &officer_in_email, &officer_gov_email] {
        assert!(has(&emails, want), "scoped list contains {want}");
    }
    for hidden in [
        &officer_out_email,
        &officer_ns_email,
        &officer_nat_email,
        &mgr_out_email,
        &dept_email,
        &nat_sup_email,
    ] {
        assert!(!has(&emails, hidden), "scoped list hides {hidden}");
    }
    let body = r.json();
    let entry = body["users"]
        .as_array()
        .expect("users")
        .iter()
        .find(|u| u["email"] == officer_in_email)
        .expect("in-scope officer listed");
    assert_eq!(entry["phone"], "", "scoped manager does not see phone");

    // Assignment-picker query (role filter) serves the same scoped visibility.
    let r = http(
        srv.addr,
        "GET",
        "/api/users?role=risk_officer&limit=500",
        Some(&viewer),
        None,
    )
    .await;
    let picker = emails_of(&r);
    assert!(
        picker.contains(&officer_in_email),
        "picker shows in-scope officer"
    );
    assert!(
        picker.contains(&officer_gov_email),
        "picker shows wildcard officer"
    );
    assert!(
        !picker.contains(&officer_out_email),
        "picker hides out-of-scope"
    );
    assert!(
        !picker.contains(&officer_nat_email),
        "picker hides national officer"
    );

    // Department Manager and national managers still see everyone; phone
    // redaction for non-privileged viewers is unchanged.
    let r = http(srv.addr, "GET", "/api/users?limit=500", Some(&dept), None).await;
    expect_status(&r, 200, "dept lists directory");
    let emails = emails_of(&r);
    for want in [
        &officer_out_email,
        &officer_ns_email,
        &officer_nat_email,
        &nat_sup_email,
    ] {
        assert!(has(&emails, want), "dept list contains {want}");
    }
    let body = r.json();
    let entry = body["users"]
        .as_array()
        .expect("users")
        .iter()
        .find(|u| u["email"] == officer_in_email)
        .expect("officer listed for dept");
    assert_eq!(entry["phone"], "01098765432", "dept manager sees phone");
    let r = http(
        srv.addr,
        "GET",
        "/api/users?limit=500",
        Some(&nat_sup),
        None,
    )
    .await;
    let emails = emails_of(&r);
    assert!(
        emails.contains(&officer_out_email),
        "national mgr list contains all"
    );
    assert!(
        emails.contains(&dept_email),
        "national mgr sees national dept user"
    );
    let body = r.json();
    let entry = body["users"]
        .as_array()
        .expect("users")
        .iter()
        .find(|u| u["email"] == officer_in_email)
        .expect("officer listed for national mgr");
    assert_eq!(
        entry["phone"], "",
        "national (non-dept) mgr does not see phone"
    );

    // Officers remain blocked from the directory and other profiles.
    let r = http(srv.addr, "GET", "/api/users", Some(&officer_in), None).await;
    expect_status(&r, 403, "officer list blocked");
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/users/{viewer_id}"),
        Some(&officer_in),
        None,
    )
    .await;
    expect_status(&r, 403, "officer cannot view other profile");
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/users/{officer_in_id}"),
        Some(&officer_in),
        None,
    )
    .await;
    expect_status(&r, 200, "officer views own profile");
    assert_eq!(r.json()["phone"], "01098765432", "self sees own phone");

    // Detail visibility: in-scope 200 (basic, redacted), out-of-scope and
    // national targets 404 exactly like missing users.
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/users/{officer_in_id}"),
        Some(&viewer),
        None,
    )
    .await;
    expect_status(&r, 200, "scoped mgr views in-scope officer");
    assert_eq!(
        r.json()["phone"],
        "",
        "detail phone redacted for scoped mgr"
    );
    assert!(
        r.json().get("scopes").is_none(),
        "scopes array stays privileged"
    );
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/users/{officer_out_id}"),
        Some(&viewer),
        None,
    )
    .await;
    expect_status(&r, 404, "out-of-scope detail is 404");
    let nat_officer_id = _officer_nat_id;
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/users/{nat_officer_id}"),
        Some(&viewer),
        None,
    )
    .await;
    expect_status(&r, 404, "national-scope detail is 404 for scoped mgr");
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/users/{}", Uuid::new_v4()),
        Some(&viewer),
        None,
    )
    .await;
    expect_status(&r, 404, "missing detail is 404");
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/users/{officer_out_id}"),
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 200, "dept views any detail");
    assert!(r.json()["scopes"].is_array(), "dept detail includes scopes");

    // Server-side search: matches name/email case-insensitively, and never
    // leaks out-of-scope users to a scoped manager.
    let r = http(
        srv.addr,
        "GET",
        "/api/users?search=inscope",
        Some(&viewer),
        None,
    )
    .await;
    expect_status(&r, 200, "search in-scope");
    let found = r.json()["users"].as_array().expect("users").clone();
    assert_eq!(found.len(), 1, "unique name search finds one: {found:?}");
    assert_eq!(found[0]["email"], officer_in_email);
    let r = http(
        srv.addr,
        "GET",
        "/api/users?search=outscope",
        Some(&viewer),
        None,
    )
    .await;
    assert_eq!(
        r.json()["users"].as_array().expect("users").len(),
        0,
        "search must not leak out-of-scope users"
    );
    let r = http(
        srv.addr,
        "GET",
        "/api/users?search=OUTSCOPE",
        Some(&dept),
        None,
    )
    .await;
    let found = r.json()["users"].as_array().expect("users").clone();
    assert!(
        !found.is_empty() && found.iter().all(|u| u["email"] != officer_in_email),
        "dept search is case-insensitive: {found:?}"
    );

    // Bounded pagination: page size enforced, total reflects the visible set.
    let r = http(
        srv.addr,
        "GET",
        "/api/users?limit=1&offset=0",
        Some(&viewer),
        None,
    )
    .await;
    expect_status(&r, 200, "page 1 of 1");
    let page1 = r.json()["users"].as_array().expect("users").clone();
    assert_eq!(page1.len(), 1);
    assert!(
        r.json()["total"].as_i64().is_some_and(|t| t >= 3),
        "total counts visible set"
    );
    let r = http(
        srv.addr,
        "GET",
        "/api/users?limit=1&offset=1",
        Some(&viewer),
        None,
    )
    .await;
    let page2 = r.json()["users"].as_array().expect("users").clone();
    assert_eq!(page2.len(), 1);
    assert_ne!(page1[0]["id"], page2[0]["id"], "pages are disjoint");
    let r = http(
        srv.addr,
        "GET",
        "/api/users?limit=9999",
        Some(&viewer),
        None,
    )
    .await;
    expect_status(&r, 200, "oversized limit clamped, not an error");
    let r = http(
        srv.addr,
        "GET",
        "/api/users?offset=1000000",
        Some(&viewer),
        None,
    )
    .await;
    assert_eq!(r.json()["users"].as_array().expect("users").len(), 0);

    // Scope changes apply immediately to the manager's existing session
    // (no re-login): moving the officer into scope appears, moving the
    // in-scope officer away disappears.
    let r = http(
        srv.addr,
        "PATCH",
        &format!("/api/users/{officer_out_id}"),
        Some(&dept),
        Some(&json!({"scopes": [{
            "governorate_id": geo.governorate_id,
            "region_id": geo.region_id,
            "branch_id": geo.branch1,
        }]})),
    )
    .await;
    expect_status(&r, 200, "dept re-scopes out officer into viewer's branch");
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/users/{officer_out_id}"),
        Some(&viewer),
        None,
    )
    .await;
    expect_status(&r, 200, "re-scoped officer visible without re-login");
    let r = http(
        srv.addr,
        "PATCH",
        &format!("/api/users/{officer_in_id}"),
        Some(&dept),
        Some(&json!({"scopes": [{
            "governorate_id": geo.governorate_id,
            "region_id": geo.region_id,
            "branch_id": geo.branch2,
        }]})),
    )
    .await;
    expect_status(&r, 200, "dept re-scopes in officer away");
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/users/{officer_in_id}"),
        Some(&viewer),
        None,
    )
    .await;
    expect_status(&r, 404, "moved-away officer hidden without re-login");

    // User administration remains department-manager-only.
    let r = http(
        srv.addr,
        "PATCH",
        &format!("/api/users/{officer_in_id}"),
        Some(&viewer),
        Some(&json!({"full_name": "Nope"})),
    )
    .await;
    expect_status(&r, 403, "scoped mgr cannot administer users");

    srv.task.abort();
}

#[tokio::test]
async fn audit_log_read_access() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED audit_log_read_access: TEST_DATABASE_URL not set");
        return;
    };
    let (dept_id, dept_email) = make_user(&srv.pool, "risk_department_manager", "national").await;
    let (_sup_id, sup_email) = make_user(&srv.pool, "risk_supervisor", "national").await;
    let (_tl_id, tl_email) = make_user(&srv.pool, "risk_team_leader", "national").await;
    let (officer_id, officer_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    let dept = login_cookie(srv.addr, &dept_email, PASSWORD).await;
    let sup = login_cookie(srv.addr, &sup_email, PASSWORD).await;
    let tl = login_cookie(srv.addr, &tl_email, PASSWORD).await;
    let officer = login_cookie(srv.addr, &officer_email, PASSWORD).await;

    // Only the Department Manager may read the audit trail (server-side).
    for (name, cookie) in [
        ("supervisor", &sup),
        ("team leader", &tl),
        ("officer", &officer),
    ] {
        let r = http(srv.addr, "GET", "/api/audit-logs", Some(cookie), None).await;
        expect_status(&r, 403, &format!("{name} blocked from audit log"));
    }
    let r = http(srv.addr, "GET", "/api/audit-logs", None, None).await;
    expect_status(&r, 401, "anonymous blocked from audit log");

    // Department Manager reads rows; payloads never carry passwords/hashes.
    let r = http(
        srv.addr,
        "GET",
        "/api/audit-logs?limit=5",
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 200, "dept manager lists audit logs");
    let body = r.json();
    let logs = body["logs"].as_array().expect("logs array");
    assert!(!logs.is_empty(), "audit rows exist after logins");
    for row in logs {
        assert!(row["action"].is_string(), "action present: {row}");
        assert!(row["created_at"].as_str().is_some_and(|s| !s.is_empty()));
    }
    assert!(
        !r.body.contains(PASSWORD) && !r.body.contains("password_hash"),
        "audit payload must not contain credentials"
    );

    // Exact action filter.
    let r = http(
        srv.addr,
        "GET",
        "/api/audit-logs?action=auth_login&limit=10",
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 200, "filter by action");
    let logs = r.json()["logs"].as_array().expect("logs").clone();
    assert!(!logs.is_empty(), "auth_login rows exist");
    assert!(
        logs.iter().all(|l| l["action"] == "auth_login"),
        "action filter is exact: {logs:?}"
    );

    // Actor and entity filters.
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/audit-logs?user_id={dept_id}&limit=10"),
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 200, "filter by actor");
    let logs = r.json()["logs"].as_array().expect("logs").clone();
    assert!(!logs.is_empty());
    assert!(logs.iter().all(|l| l["user_id"] == dept_id.to_string()));

    let r = http(
        srv.addr,
        "GET",
        &format!("/api/audit-logs?entity_type=user&entity_id={dept_id}"),
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 200, "filter by entity");
    let logs = r.json()["logs"].as_array().expect("logs").clone();
    assert!(
        !logs.is_empty() && logs.iter().all(|l| l["entity_id"] == dept_id.to_string()),
        "entity filter: {logs:?}"
    );

    // Wide date window includes our rows; inverted window is rejected.
    let r = http(
        srv.addr,
        "GET",
        &format!(
            "/api/audit-logs?user_id={dept_id}&from=2000-01-01T00:00:00Z&to=2999-01-01T00:00:00Z"
        ),
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 200, "wide date window");
    assert!(!r.json()["logs"].as_array().expect("logs").is_empty());
    let r = http(
        srv.addr,
        "GET",
        "/api/audit-logs?from=2027-01-02T00:00:00Z&to=2027-01-01T00:00:00Z",
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 400, "inverted date window rejected");

    // Keyset pagination: disjoint pages, stable order, cursor required.
    let p1 = http(
        srv.addr,
        "GET",
        "/api/audit-logs?limit=2",
        Some(&dept),
        None,
    )
    .await;
    expect_status(&p1, 200, "page 1");
    let cursor = p1.json()["next_cursor"]
        .as_str()
        .expect("next_cursor present when more rows exist")
        .to_string();
    let ids1: Vec<String> = p1.json()["logs"]
        .as_array()
        .expect("logs")
        .iter()
        .map(|l| l["id"].as_str().expect("id").to_string())
        .collect();
    let p2 = http(
        srv.addr,
        "GET",
        &format!("/api/audit-logs?limit=2&cursor={cursor}"),
        Some(&dept),
        None,
    )
    .await;
    expect_status(&p2, 200, "page 2");
    for row in p2.json()["logs"].as_array().expect("logs") {
        assert!(
            !ids1
                .iter()
                .any(|id| Some(id.as_str()) == row["id"].as_str()),
            "pages must not overlap"
        );
    }
    let r = http(
        srv.addr,
        "GET",
        "/api/audit-logs?cursor=garbage-cursor",
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 400, "invalid cursor rejected");
    let r = http(
        srv.addr,
        "GET",
        "/api/audit-logs?limit=0",
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 400, "limit=0 rejected");

    // A row whose details contain credential-shaped keys is redacted on read.
    sqlx::query(
        "INSERT INTO audit_logs (user_id, action, entity_type, entity_id, details, ip_address) \
         VALUES ($1, 'probe_sanitize_test', 'user', $2, \
         '{\"password\": \"should-not-leak\", \"auth_token\": \"nope\", \"note\": \"ok-marker\"}'::jsonb, 'unknown')",
    )
    .bind(dept_id)
    .bind(dept_id.to_string())
    .execute(&srv.pool)
    .await
    .expect("insert probe audit row");
    let r = http(
        srv.addr,
        "GET",
        "/api/audit-logs?action=probe_sanitize_test",
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 200, "sanitized probe row readable");
    assert!(r.body.contains("ok-marker"), "safe detail keys kept");
    assert!(
        !r.body.contains("should-not-leak") && !r.body.contains("auth_token"),
        "credential-shaped detail keys redacted: {}",
        r.body
    );

    // Failed current-password attempts are audited, without the attempt text.
    let wrong_attempt = "wrong-current-xyz-789";
    let r = http(
        srv.addr,
        "POST",
        "/api/auth/change-password",
        Some(&officer),
        Some(&json!({"current_password": wrong_attempt, "new_password": "new-password-123"})),
    )
    .await;
    expect_status(&r, 401, "change with wrong current rejected");
    let r = http(
        srv.addr,
        "GET",
        &format!("/api/audit-logs?action=auth_password_change_failed&user_id={officer_id}"),
        Some(&dept),
        None,
    )
    .await;
    expect_status(&r, 200, "failed change-password audit readable");
    let logs = r.json()["logs"].as_array().expect("logs").clone();
    assert!(!logs.is_empty(), "failed change-password attempt audited");
    assert!(
        !r.body.contains(wrong_attempt),
        "attempted password must never appear in audit output"
    );

    // Mandatory-password-change sessions stay blocked (endpoint not allowlisted).
    let (flagged_id, flagged_email) =
        make_user(&srv.pool, "risk_department_manager", "national").await;
    sqlx::query("UPDATE users SET must_change_password = TRUE WHERE id = $1")
        .bind(flagged_id)
        .execute(&srv.pool)
        .await
        .expect("flag must-change");
    let flagged = login_cookie(srv.addr, &flagged_email, PASSWORD).await;
    let r = http(srv.addr, "GET", "/api/audit-logs", Some(&flagged), None).await;
    expect_status(&r, 403, "must-change dept manager blocked from audit log");
    assert_eq!(r.json()["error"]["code"], "password_change_required");

    srv.task.abort();
}

#[tokio::test]
async fn login_throttle_postgres_backed() {
    let cfg = RateCfg {
        trust_proxy_headers: true,
        window_secs: 120,
        account_ip_max: 3,
        ip_max: 1_000,
        delay_after: 1_000, // delays disabled in this config; covered by unit tests
        delay_max_ms: 0,
        password_change_max: 3,
    };
    let Some(mut srv) = start_with(cfg.clone()).await else {
        eprintln!("SKIPPED login_throttle_postgres_backed: TEST_DATABASE_URL not set");
        return;
    };

    // -- Per-(IP, account) hard throttle with Retry-After; the account itself
    //    is never locked for other IPs.
    let (_victim_id, victim_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    for i in 0..3 {
        let r = login_attempt(srv.addr, &victim_email, "wrong-password-x", Some("1.1.1.1")).await;
        expect_status(&r, 401, &format!("wrong login {i} from ip1"));
    }
    let r = login_attempt(srv.addr, &victim_email, PASSWORD, Some("1.1.1.1")).await;
    expect_status(&r, 429, "4th attempt from throttled ip+account");
    assert_eq!(r.json()["error"]["code"], "too_many_requests");
    let retry_after: u64 = r
        .header("retry-after")
        .expect("Retry-After header on 429")
        .parse()
        .expect("Retry-After is numeric");
    assert!(
        (1..=120).contains(&retry_after),
        "Retry-After within window: {retry_after}"
    );
    // Same credentials from a different IP succeed immediately (no account lock).
    let r = login_attempt(srv.addr, &victim_email, PASSWORD, Some("2.2.2.2")).await;
    expect_status(&r, 200, "correct login from another IP is not locked out");
    // The throttled pair stays throttled; success elsewhere does not clear it.
    let r = login_attempt(srv.addr, &victim_email, PASSWORD, Some("1.1.1.1")).await;
    expect_status(
        &r,
        429,
        "throttled ip+account pair remains throttled in-window",
    );

    // -- Counters survive a full server restart (new AppState, same DB).
    srv.task.abort();
    srv = start_with(cfg.clone())
        .await
        .expect("restarted test server");
    let r = login_attempt(srv.addr, &victim_email, PASSWORD, Some("1.1.1.1")).await;
    expect_status(&r, 429, "throttle persists across server restart");

    // -- Unknown IP never forms a shared bucket and email submissions alone
    //    never hard-lock the account: many failures, then a correct login works.
    let (_victim2_id, victim2_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    for i in 0..6 {
        let r = login_attempt(srv.addr, &victim2_email, "wrong-password-x", None).await;
        expect_status(&r, 401, &format!("unknown-ip wrong login {i} must not 429"));
    }
    let r = login_attempt(srv.addr, &victim2_email, PASSWORD, None).await;
    expect_status(
        &r,
        200,
        "correct login after unknown-ip failures (no account lock)",
    );

    // -- A successful login clears the pair history (recovery path).
    let (_victim3_id, victim3_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    for _ in 0..2 {
        let r = login_attempt(
            srv.addr,
            &victim3_email,
            "wrong-password-x",
            Some("3.3.3.3"),
        )
        .await;
        expect_status(&r, 401, "pre-success failures");
    }
    let r = login_attempt(srv.addr, &victim3_email, PASSWORD, Some("3.3.3.3")).await;
    expect_status(&r, 200, "success clears counters");
    for _ in 0..2 {
        let r = login_attempt(
            srv.addr,
            &victim3_email,
            "wrong-password-x",
            Some("3.3.3.3"),
        )
        .await;
        expect_status(&r, 401, "post-success failures restart from zero");
    }
    let r = login_attempt(srv.addr, &victim3_email, PASSWORD, Some("3.3.3.3")).await;
    expect_status(&r, 200, "still allowed after cleared history + 2 failures");

    // -- Password-change protection: audited failures, then bounded 429;
    //    admin reset clears the throttle (recovery path).
    let (user4_id, user4_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    let (_dept_id, dept_email) = make_user(&srv.pool, "risk_department_manager", "national").await;
    let dept = login_cookie(srv.addr, &dept_email, PASSWORD).await;
    let cookie4 = login_cookie(srv.addr, &user4_email, PASSWORD).await;
    for i in 0..3 {
        let r = http(
            srv.addr,
            "POST",
            "/api/auth/change-password",
            Some(&cookie4),
            Some(
                &json!({"current_password": "wrong-current-x", "new_password": "new-password-123"}),
            ),
        )
        .await;
        expect_status(&r, 401, &format!("wrong current password {i}"));
    }
    let r = http(
        srv.addr,
        "POST",
        "/api/auth/change-password",
        Some(&cookie4),
        Some(&json!({"current_password": PASSWORD, "new_password": "new-password-123"})),
    )
    .await;
    expect_status(&r, 429, "password-change throttled after max failures");
    assert!(
        r.header("retry-after").is_some(),
        "Retry-After on password-change 429"
    );
    let failed_changes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs \
         WHERE action = 'auth_password_change_failed' AND user_id = $1",
    )
    .bind(user4_id)
    .fetch_one(&srv.pool)
    .await
    .expect("count failed-change audit rows");
    assert!(
        failed_changes >= 3,
        "failed changes audited: {failed_changes}"
    );
    let r = http(
        srv.addr,
        "POST",
        &format!("/api/users/{user4_id}/password"),
        Some(&dept),
        Some(&json!({"password": "reset-password-9"})),
    )
    .await;
    expect_status(&r, 200, "admin reset clears throttle");
    let cookie4b = login_cookie(srv.addr, &user4_email, "reset-password-9").await;
    let r = http(
        srv.addr,
        "POST",
        "/api/auth/change-password",
        Some(&cookie4b),
        Some(&json!({"current_password": "reset-password-9", "new_password": "chosen-password-9"})),
    )
    .await;
    expect_status(&r, 200, "password change works after admin reset");

    srv.task.abort();

    // -- Atomicity under concurrency: 20 parallel failures, zero lost updates.
    let cfg = RateCfg {
        trust_proxy_headers: true,
        window_secs: 300,
        account_ip_max: 1_000,
        ip_max: 100_000,
        delay_after: 1_000_000,
        delay_max_ms: 0,
        password_change_max: 5,
    };
    let srv2 = start_with(cfg).await.expect("concurrency test server");
    let (_user5_id, user5_email) = make_user(&srv2.pool, "risk_officer", "scoped").await;
    let addr = srv2.addr;
    let mut handles = Vec::new();
    for _ in 0..20 {
        let email = user5_email.clone();
        handles.push(tokio::spawn(async move {
            login_attempt(addr, &email, "wrong-password-x", Some("9.9.9.9")).await
        }));
    }
    for handle in handles {
        let resp = handle.await.expect("concurrent login task");
        expect_status(&resp, 401, "concurrent wrong login");
    }
    let account_ip_failures: i64 = sqlx::query_scalar(
        "SELECT failures::bigint FROM login_attempts \
         WHERE subject_type = 'account_ip' AND subject_key = $1",
    )
    .bind(format!("9.9.9.9|{user5_email}"))
    .fetch_one(&srv2.pool)
    .await
    .expect("account_ip counter row");
    assert_eq!(
        account_ip_failures, 20,
        "every concurrent failure counted exactly once"
    );
    let account_failures: i64 = sqlx::query_scalar(
        "SELECT failures::bigint FROM login_attempts \
         WHERE subject_type = 'account' AND subject_key = $1",
    )
    .bind(&user5_email)
    .fetch_one(&srv2.pool)
    .await
    .expect("account counter row");
    assert_eq!(
        account_failures, 20,
        "account counter counted every failure"
    );

    srv2.task.abort();
}

#[tokio::test]
async fn security_headers_present() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED security_headers_present: TEST_DATABASE_URL not set");
        return;
    };
    let api = http(srv.addr, "GET", "/api/health", None, None).await;
    expect_status(&api, 200, "health");
    assert_eq!(api.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(api.header("x-frame-options"), Some("DENY"));
    assert_eq!(api.header("cache-control"), Some("no-store"));

    let page = http(srv.addr, "GET", "/login.html", None, None).await;
    expect_status(&page, 200, "login page");
    let csp = page.header("content-security-policy").unwrap_or("");
    assert!(
        csp.contains("default-src 'self'"),
        "platform CSP present: {csp}"
    );

    let reporting = http(srv.addr, "GET", "/reporting/index.html", None, None).await;
    expect_status(&reporting, 200, "reporting page");
    assert_eq!(reporting.header("x-content-type-options"), Some("nosniff"));
    assert!(
        reporting.header("content-security-policy").is_none(),
        "vendored reporting exempt from platform CSP"
    );

    srv.task.abort();
}

#[tokio::test]
async fn duplicate_report_submit_is_idempotent() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED duplicate_report_submit_is_idempotent: TEST_DATABASE_URL not set");
        return;
    };
    let (mgr_id, mgr_email) = make_user(&srv.pool, "risk_department_manager", "national").await;
    let (officer_id, officer_email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    let geo = make_geo(&srv.pool).await;
    let mgr = login_cookie(srv.addr, &mgr_email, PASSWORD).await;
    let off = login_cookie(srv.addr, &officer_email, PASSWORD).await;
    let (_uuid, code) = make_ticket(srv.addr, &mgr, &geo, geo.branch1, officer_id, mgr_id).await;
    let base = format!("/api/tickets/{code}");

    let payload = json!({
        "draft_data": {"clientName": "عميل"},
        "plain_text": "نص التقرير الأول",
        "html_snapshot": "<p>x</p>"
    });
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/report/submit"),
        Some(&off),
        Some(&payload),
    )
    .await;
    expect_status(&r, 200, "submit v1");
    assert_eq!(r.json()["version"], 1);

    // Byte-identical resubmission (the wizard submits on both "generate" and
    // "copy") must return the existing version, not create a phantom v2.
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/report/submit"),
        Some(&off),
        Some(&payload),
    )
    .await;
    expect_status(&r, 200, "duplicate submit");
    assert_eq!(r.json()["version"], 1);
    assert_eq!(r.json()["duplicate"], true);

    // A genuinely changed report still versions up and supersedes v1.
    let r = http(
        srv.addr,
        "POST",
        &format!("{base}/report/submit"),
        Some(&off),
        Some(&json!({"plain_text": "نص تقرير مختلف", "html_snapshot": "<p>y</p>"})),
    )
    .await;
    expect_status(&r, 200, "submit changed v2");
    assert_eq!(r.json()["version"], 2);

    // Exactly one current submitted version exists (the changed one), and the
    // duplicate submit did not add a row: history is v1 superseded + v2.
    let r = http(
        srv.addr,
        "GET",
        &format!("{base}/reports"),
        Some(&mgr),
        None,
    )
    .await;
    expect_status(&r, 200, "list reports");
    let reports = r.json()["reports"]
        .as_array()
        .expect("reports array")
        .clone();
    assert_eq!(
        reports.len(),
        2,
        "duplicate submit must not add a version row"
    );
    let submitted: Vec<_> = reports
        .iter()
        .filter(|x| x["status"] == "submitted")
        .collect();
    assert_eq!(submitted.len(), 1, "exactly one current submitted version");
    assert_eq!(submitted[0]["version"], 2);

    srv.task.abort();
}

#[tokio::test]
async fn history_tables_reject_delete() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED history_tables_reject_delete: TEST_DATABASE_URL not set");
        return;
    };
    // A login writes an audit_logs row; the DELETE guard (migration 000004)
    // must reject its deletion even for the privileged test connection.
    let (_id, email) = make_user(&srv.pool, "risk_officer", "scoped").await;
    let _cookie = login_cookie(srv.addr, &email, PASSWORD).await;
    let res = sqlx::query(
        "DELETE FROM audit_logs \
         WHERE id = (SELECT id FROM audit_logs ORDER BY created_at DESC LIMIT 1)",
    )
    .execute(&srv.pool)
    .await;
    assert!(res.is_err(), "audit_logs must reject DELETE");
    let msg = format!("{:?}", res.unwrap_err());
    assert!(
        msg.contains("append-only"),
        "expected append-only guard error, got: {msg}"
    );

    srv.task.abort();
}

/// Replace the userinfo segment of a postgres URL (keeps host/db/query intact).
fn swap_userinfo(url: &str, user: &str, password: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => match rest.split_once('@') {
            Some((_userinfo, host_and_db)) => {
                format!("{scheme}://{user}:{password}@{host_and_db}")
            }
            None => url.to_string(),
        },
        None => url.to_string(),
    }
}

#[tokio::test]
async fn restricted_runtime_role_privileges() {
    let Some(srv) = start().await else {
        eprintln!("SKIPPED restricted_runtime_role_privileges: TEST_DATABASE_URL not set");
        return;
    };
    // Mirror the staging privilege model (docs/DEPLOYMENT.md §4,
    // staging/db-init/10-create-app-role.sh + staging/db-hardening.sql)
    // under a throwaway role: the runtime role must be able to operate
    // (read operational tables, append audit rows) but must not UPDATE or
    // DELETE history (privilege layer under the trigger layer) nor run DDL.
    let suffix: String = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect();
    let role = format!("risk_t_{suffix}");
    let password = "restricted-test-password-1";
    let setup = &srv.pool;

    sqlx::query(&format!("CREATE ROLE {role} LOGIN PASSWORD '{password}'"))
        .execute(setup)
        .await
        .expect("create throwaway role");
    for grant in [
        format!("GRANT USAGE ON SCHEMA public TO {role}"),
        format!(
            "GRANT SELECT, INSERT, UPDATE ON governorates, regions, branches, \
             users, user_scopes, tickets, reports, login_attempts TO {role}"
        ),
        format!(
            "GRANT SELECT, INSERT ON ticket_activities, ticket_schedules, \
             audit_logs TO {role}"
        ),
        format!("GRANT USAGE, SELECT ON SEQUENCE ticket_code_seq TO {role}"),
        format!("GRANT SELECT ON _sqlx_migrations TO {role}"),
    ] {
        sqlx::query(&grant)
            .execute(setup)
            .await
            .expect("apply staging-style grant");
    }

    let base_url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL");
    let restricted_url = swap_userinfo(&base_url, &role, password);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&restricted_url)
        .await
        .expect("connect as restricted role");

    // Read operational data + append an audit row: allowed.
    let _ = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM users")
        .fetch_one(&pool)
        .await
        .expect("restricted role SELECT users");
    sqlx::query("INSERT INTO audit_logs (action) VALUES ('restricted_role_probe')")
        .execute(&pool)
        .await
        .expect("restricted role INSERT audit_logs");

    // Rate-limiter counters: the runtime role inserts/upserts and resets by
    // UPDATE (never DELETE, matching the staging hardening model).
    sqlx::query(
        "INSERT INTO login_attempts (subject_type, subject_key, failures) \
         VALUES ('account', 'restricted-probe@test.local', 3)",
    )
    .execute(&pool)
    .await
    .expect("restricted role INSERT login_attempts");
    sqlx::query(
        "UPDATE login_attempts SET failures = 0 WHERE subject_key = 'restricted-probe@test.local'",
    )
    .execute(&pool)
    .await
    .expect("restricted role UPDATE (reset) login_attempts");
    let del_attempts =
        sqlx::query("DELETE FROM login_attempts WHERE subject_key = 'restricted-probe@test.local'")
            .execute(&pool)
            .await;
    assert!(
        del_attempts.is_err(),
        "restricted role must not DELETE login_attempts"
    );

    // History modification: denied at the privilege layer.
    let upd =
        sqlx::query("UPDATE audit_logs SET action = 'x' WHERE action = 'restricted_role_probe'")
            .execute(&pool)
            .await;
    assert!(upd.is_err(), "restricted role must not UPDATE history");
    let del = sqlx::query("DELETE FROM audit_logs WHERE action = 'restricted_role_probe'")
        .execute(&pool)
        .await;
    assert!(del.is_err(), "restricted role must not DELETE history");

    // DDL: denied.
    let ddl = sqlx::query("CREATE TABLE restricted_probe (id int)")
        .execute(&pool)
        .await;
    assert!(ddl.is_err(), "restricted role must not run DDL");

    pool.close().await;
    let _ = sqlx::query(&format!(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = '{role}'"
    ))
    .execute(setup)
    .await;
    let _ = sqlx::query(&format!("DROP OWNED BY {role}"))
        .execute(setup)
        .await;
    let _ = sqlx::query(&format!("DROP ROLE {role}"))
        .execute(setup)
        .await;

    srv.task.abort();
}
