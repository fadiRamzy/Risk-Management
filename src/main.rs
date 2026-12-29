//! Risk Management binary.
//! - Default: run migrations and serve HTTP (API + static frontend).
//! - `migrate` subcommand: apply pending migrations using DATABASE_URL and
//!   exit. Run with migration-owner credentials (see docs/DEPLOYMENT.md §4)
//!   so the long-running server can use a restricted runtime role.
//! - `create-user` subcommand: bootstrap/admin account creation, e.g.
//!   `cargo run -- create-user --email boss@cash-eg.org --name "Risk Dept Manager" \
//!   --role risk_department_manager --scope-mode national`
//!   (password via `--password` or the RISK_BOOTSTRAP_PASSWORD env var;
//!   officer/manager scopes via repeatable `--governorate-id` / `--branch-id` flags.)

use sqlx::Row;

use risk_management::{
    auth::{assert_password_policy, hash_password, validate_email},
    authz::Role,
    config::AppConfig,
    state::AppState,
};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".parse().expect("valid filter")),
        )
        .init();
    let _ = dotenvy::dotenv();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|a| a == "migrate").unwrap_or(false) {
        run_migrations_cli().await;
        return;
    }
    if args.first().map(|a| a == "create-user").unwrap_or(false) {
        create_user_cli(&args[1..]).await;
        return;
    }
    serve().await;
}

/// Graceful shutdown on Ctrl+C (SIGINT) or SIGTERM — Docker/Kubernetes stop
/// sends SIGTERM, not SIGINT, so handling both avoids dropped in-flight work.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    tracing::info!("shutdown signal received");
}

/// `migrate` subcommand: apply pending migrations with DATABASE_URL and exit.
/// Deliberately needs only DATABASE_URL (no JWT_SECRET) so it can run with
/// migration-owner credentials in deployment pipelines.
async fn run_migrations_cli() {
    let database_url =
        std::env::var("DATABASE_URL").expect("DATABASE_URL is required (see .env.example)");
    assert!(
        !database_url.trim().is_empty(),
        "DATABASE_URL must not be empty"
    );
    let pool = connect_pool(&database_url).await;
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("database migration failed");
    println!("migrations applied");
    pool.close().await;
}

async fn connect_pool(database_url: &str) -> sqlx::PgPool {
    connect_pool_with(database_url, 10).await
}

async fn connect_pool_with(database_url: &str, max_connections: u64) -> sqlx::PgPool {
    // Configurable ceiling (DB_MAX_CONNECTIONS, default 10) — keep the total
    // across instances below the database's own max_connections.
    let max_connections = max_connections.clamp(1, 100) as u32;
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(database_url)
        .await
        .expect("failed to connect to PostgreSQL (check DATABASE_URL)")
}

/// Whether boot-time migrations are skipped (split-role deployments where a
/// separate migrator step owns schema changes — see docs/DEPLOYMENT.md §4).
/// sqlx's boot migrate issues `CREATE TABLE IF NOT EXISTS _sqlx_migrations`,
/// which PostgreSQL rejects for a restricted runtime role (schema CREATE
/// privilege) even when the table already exists — so the runtime role must
/// never run it. Set RM_SKIP_BOOT_MIGRATIONS=true on the app service only.
fn boot_migrations_skipped(value: Option<&str>) -> bool {
    matches!(value, Some("1") | Some("true"))
}

/// Apply pending migrations, or (when RM_SKIP_BOOT_MIGRATIONS is set) verify
/// read-only that the migrator step has applied them. Shared by serve() and
/// create-user so both work under the restricted runtime role.
async fn apply_migrations_or_verify(pool: &sqlx::PgPool) {
    if boot_migrations_skipped(std::env::var("RM_SKIP_BOOT_MIGRATIONS").ok().as_deref()) {
        verify_migrations_applied(pool).await;
        tracing::info!("boot migrations skipped (RM_SKIP_BOOT_MIGRATIONS); applied state verified");
    } else {
        sqlx::migrate!("./migrations")
            .run(pool)
            .await
            .expect("database migration failed");
        tracing::info!("migrations applied");
    }
}

/// Read-only applied-migration check used when boot migrations are skipped:
/// fails fast with guidance when migrations are pending, instead of letting
/// the app start against a stale schema.
async fn verify_migrations_applied(pool: &sqlx::PgPool) {
    let migrator = sqlx::migrate!("./migrations");
    let expected = migrator.iter().count() as i64;
    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
        .fetch_one(pool)
        .await
        .expect(
            "cannot read _sqlx_migrations (run `risk-management migrate` \
         with migration-owner credentials first)",
        );
    assert!(
        applied >= expected,
        "{} migration(s) pending: run `risk-management migrate` with \
         migration-owner credentials before starting the app",
        expected - applied
    );
}

async fn serve() {
    let config = AppConfig::from_env();
    if !config.cookie_secure {
        tracing::warn!("COOKIE_SECURE=false: session cookies will be sent over plain HTTP. Set COOKIE_SECURE=true behind HTTPS in production.");
    }
    let pool = connect_pool_with(&config.database_url, config.db_max_connections).await;
    apply_migrations_or_verify(&pool).await;

    let bind_addr = config.bind_addr.clone();
    let state = AppState::new(pool, config);
    let app = risk_management::build_router(state);

    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .unwrap_or_else(|e| panic!("failed to bind {bind_addr}: {e}"));
    tracing::info!("Risk Management listening on {bind_addr}");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server error");
}

fn flag_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].as_str())
}

fn flag_values(args: &[String], name: &str) -> Vec<String> {
    args.windows(2)
        .filter(|w| w[0] == name)
        .map(|w| w[1].clone())
        .collect()
}

async fn create_user_cli(args: &[String]) {
    let email_raw = flag_value(args, "--email").unwrap_or_else(|| {
        eprintln!("--email is required");
        std::process::exit(2);
    });
    let name_raw = flag_value(args, "--name").unwrap_or_else(|| {
        eprintln!("--name is required");
        std::process::exit(2);
    });
    let role_raw = flag_value(args, "--role").unwrap_or("risk_officer");
    let scope_mode = flag_value(args, "--scope-mode").unwrap_or("scoped");
    let password_owned: String;
    let password: &str = match flag_value(args, "--password") {
        Some(p) => p,
        None => match std::env::var("RISK_BOOTSTRAP_PASSWORD") {
            Ok(p) => {
                password_owned = p;
                &password_owned
            }
            Err(_) => {
                eprintln!("--password or RISK_BOOTSTRAP_PASSWORD is required");
                std::process::exit(2);
            }
        },
    };

    let email = validate_email(email_raw).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2);
    });
    if let Err(e) = assert_password_policy(password) {
        eprintln!("{e:?}");
        std::process::exit(2);
    }
    let role = Role::parse(role_raw).unwrap_or_else(|| {
        eprintln!("invalid --role '{role_raw}'");
        std::process::exit(2);
    });
    if !matches!(scope_mode, "national" | "scoped") {
        eprintln!("--scope-mode must be 'national' or 'scoped'");
        std::process::exit(2);
    }

    let governorate_ids: Vec<String> = flag_values(args, "--governorate-id");
    let branch_ids: Vec<String> = flag_values(args, "--branch-id");

    let config = AppConfig::from_env();
    let pool = connect_pool(&config.database_url).await;
    apply_migrations_or_verify(&pool).await;

    let hash = hash_password(password).expect("password hashing failed");
    let mut tx = pool.begin().await.expect("begin transaction");
    let row = sqlx::query(
        "INSERT INTO users (email, full_name, password_hash, role, scope_mode, must_change_password) \
         VALUES ($1, $2, $3, $4, $5, TRUE) RETURNING id",
    )
    .bind(&email)
    .bind(name_raw)
    .bind(&hash)
    .bind(role.as_str())
    .bind(scope_mode)
    .fetch_one(&mut *tx)
    .await;

    let row = match row {
        Ok(r) => r,
        Err(e) => {
            eprintln!("failed to create user (email may already exist): {e}");
            std::process::exit(1);
        }
    };
    let user_id: uuid::Uuid = row.try_get("id").expect("user id");

    // Branch scopes need their governorate; resolve it from the branch row.
    if scope_mode == "scoped" {
        for g in &governorate_ids {
            let gov = g.parse::<uuid::Uuid>().unwrap_or_else(|_| {
                eprintln!("invalid --governorate-id '{g}'");
                std::process::exit(2);
            });
            sqlx::query("INSERT INTO user_scopes (user_id, governorate_id) VALUES ($1, $2)")
                .bind(user_id)
                .bind(gov)
                .execute(&mut *tx)
                .await
                .expect("insert governorate scope");
        }
        for b in &branch_ids {
            let branch = b.parse::<uuid::Uuid>().unwrap_or_else(|_| {
                eprintln!("invalid --branch-id '{b}'");
                std::process::exit(2);
            });
            let resolved: Option<(uuid::Uuid, Option<uuid::Uuid>)> =
                sqlx::query_as("SELECT governorate_id, region_id FROM branches WHERE id = $1")
                    .bind(branch)
                    .fetch_optional(&mut *tx)
                    .await
                    .expect("lookup branch");
            match resolved {
                Some((gov, region)) => {
                    sqlx::query(
                        "INSERT INTO user_scopes (user_id, governorate_id, region_id, branch_id) VALUES ($1, $2, $3, $4)",
                    )
                    .bind(user_id)
                    .bind(gov)
                    .bind(region)
                    .bind(branch)
                    .execute(&mut *tx)
                    .await
                    .expect("insert branch scope");
                }
                None => {
                    eprintln!("branch {branch} not found");
                    std::process::exit(1);
                }
            }
        }
    }

    tx.commit().await.expect("commit");
    println!(
        "created user id={user_id} email={email} role={} scope_mode={} scopes={} governorate, {} branch",
        role.as_str(),
        scope_mode,
        governorate_ids.len(),
        branch_ids.len()
    );
}

#[cfg(test)]
mod tests {
    use super::boot_migrations_skipped;

    #[test]
    fn boot_skip_requires_explicit_truthy_value() {
        assert!(!boot_migrations_skipped(None));
        assert!(!boot_migrations_skipped(Some("")));
        assert!(!boot_migrations_skipped(Some("false")));
        assert!(!boot_migrations_skipped(Some("0")));
        assert!(!boot_migrations_skipped(Some("yes")));
        assert!(boot_migrations_skipped(Some("1")));
        assert!(boot_migrations_skipped(Some("true")));
    }
}
