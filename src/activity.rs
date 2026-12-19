//! Process-local demand. A gateway must provide the wake signal while no pod exists.
use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    routing::get,
};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(crate) struct Activity {
    pub ready: bool,
    pub connections: usize,
    pub playing: bool,
    pub pending: usize,
    pub failed: u64,
}

pub(crate) type SharedActivity = Arc<Mutex<Activity>>;

pub(crate) fn router(state: SharedActivity) -> Router {
    Router::new()
        .route("/healthz", get(|| async { StatusCode::OK }))
        .route(
            "/readyz",
            get(|State(state): State<SharedActivity>| async move {
                if state.lock().unwrap().ready {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                }
            }),
        )
        .route("/metrics", get(metrics))
        .with_state(state)
}

async fn metrics(State(state): State<SharedActivity>) -> impl axum::response::IntoResponse {
    let a = state.lock().unwrap();
    let active = u8::from(a.playing);
    let busy = u8::from(a.connections > 0 || a.pending > 0);
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        format!(
            "# TYPE neumannwars_connected_players gauge
neumannwars_connected_players {}
# TYPE neumannwars_active_matches gauge
neumannwars_active_matches {active}
# TYPE neumannwars_pending_replays gauge
neumannwars_pending_replays {}
# TYPE neumannwars_replay_failures_total counter
neumannwars_replay_failures_total {}
# TYPE neumannwars_busy gauge
neumannwars_busy {busy}
",
            a.connections, a.pending, a.failed
        ),
    )
}
