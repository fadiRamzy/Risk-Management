//! Risk Management platform library: config, auth, geography, tickets, reports.
//! The binary (`src/main.rs`) is a thin serve/CLI wrapper around `build_router`.

pub mod audit;
pub mod auth;
pub mod authz;
pub mod config;
pub mod error;
pub mod geo;
pub mod reports;
pub mod state;
pub mod tickets;
pub mod users;

use axum::{
    routing::{get, post},
    Router,
};
use tower_http::{cors::CorsLayer, services::ServeDir, trace::TraceLayer};

use state::AppState;

/// Build the full HTTP router: JSON API under `/api/*`, static frontend otherwise.
pub fn build_router(state: AppState) -> Router {
    let frontend_dir = state.config.frontend_dir.clone();

    let mut router = Router::new()
        .route("/api/health", get(tickets::health))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/me", get(auth::me))
        .route("/api/auth/change-password", post(auth::change_password))
        .route("/api/users", get(users::list_users).post(users::create_user))
        .route("/api/users/{id}", get(users::get_user).patch(users::update_user))
        .route("/api/users/{id}/password", post(users::set_password))
        .route("/api/governorates", get(geo::list_governorates).post(geo::create_governorate))
        .route("/api/regions", get(geo::list_regions).post(geo::create_region))
        .route("/api/branches", get(geo::list_branches).post(geo::create_branch))
        .route("/api/tickets", get(tickets::list_tickets).post(tickets::create_ticket))
        .route("/api/tickets/{id}", get(tickets::ticket_detail))
        .route("/api/tickets/{id}/assign", post(tickets::assign_ticket))
        .route("/api/tickets/{id}/reschedule", post(tickets::reschedule_ticket))
        .route("/api/tickets/{id}/record-admin-approval", post(tickets::record_admin_approval))
        .route("/api/tickets/{id}/record-availability", post(tickets::record_availability))
        .route("/api/tickets/{id}/movement/start", post(tickets::start_movement))
        .route("/api/tickets/{id}/visit/start", post(tickets::start_visit))
        .route("/api/tickets/{id}/visit/complete", post(tickets::complete_visit))
        .route("/api/tickets/{id}/notes", post(tickets::add_note))
        .route("/api/tickets/{id}/review/request-correction", post(tickets::request_correction))
        .route("/api/tickets/{id}/review/final-decision", post(tickets::final_decision))
        .route("/api/tickets/{id}/cancel", post(tickets::cancel_ticket))
        .route("/api/tickets/{id}/activities", get(tickets::list_activities))
        .route("/api/tickets/{id}/report-draft", get(reports::get_draft).put(reports::put_draft))
        .route("/api/tickets/{id}/report/submit", post(reports::submit_report))
        .route("/api/tickets/{id}/report", get(reports::get_latest_report))
        .route("/api/tickets/{id}/reports", get(reports::list_reports))
        .layer(axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(TraceLayer::new_for_http());

    if let Some(origin) = &state.config.cors_origin {
        if let Ok(value) = origin.parse::<axum::http::HeaderValue>() {
            router = router.layer(
                CorsLayer::new()
                    .allow_origin(value)
                    .allow_credentials(true)
                    .allow_methods(tower_http::cors::Any)
                    .allow_headers(tower_http::cors::Any),
            );
        }
    }

    router
        .fallback_service(ServeDir::new(frontend_dir))
        .with_state(state)
}
