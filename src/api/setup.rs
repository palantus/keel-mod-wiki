use axum::{Json, Router, extract::DefaultBodyLimit, routing::get};
use keel_core::AppState;
use serde_json::{Value, json};

pub(crate) fn admin_routes() -> Router<AppState> {
    Router::new()
        .route("/wiki/setup", get(read_setup).patch(update_setup))
        .route("/wiki/setup/", get(read_setup).patch(update_setup))
        .layer(DefaultBodyLimit::max(16 * 1024))
}

pub(crate) fn my_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/wiki/setup/mine",
            get(read_my_setup).patch(update_my_setup),
        )
        .route(
            "/wiki/setup/mine/",
            get(read_my_setup).patch(update_my_setup),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
}

async fn read_setup() -> Json<Value> {
    Json(json!({}))
}

async fn update_setup(Json(_body): Json<Value>) -> Json<bool> {
    Json(true)
}

async fn read_my_setup() -> Json<Value> {
    Json(json!({}))
}

async fn update_my_setup(Json(_body): Json<Value>) -> Json<bool> {
    Json(true)
}
