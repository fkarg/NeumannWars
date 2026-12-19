//! Compression and SQLite writes run once per played round, off the arena thread.
use crate::{activity::SharedActivity, history::History, recording::Game};
use axum::{
    Json, Router,
    extract::{Path as Id, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use flate2::{Compression, write::GzEncoder};
use serde::Deserialize;
use std::{
    io,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::sync::{Semaphore, mpsc, oneshot};

pub(crate) struct Writer {
    send: mpsc::Sender<Game>,
    finished: oneshot::Receiver<()>,
    activity: SharedActivity,
}

impl Writer {
    pub fn enqueue(&self, game: Game) {
        let mut a = self.activity.lock().unwrap();
        if self.send.try_send(game).is_ok() {
            a.pending += 1;
        } else {
            a.failed += 1;
            eprintln!("History worker unavailable or full, lost completed game");
        }
    }

    pub async fn drain(self) -> io::Result<()> {
        drop(self.send);
        self.finished.await.map_err(io::Error::other)?;
        if self.activity.lock().unwrap().failed != 0 {
            return Err(io::Error::other("one or more games could not be archived"));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct Replays {
    db: Arc<Mutex<History>>,
    rendering: Arc<Semaphore>,
}

impl Replays {
    pub fn open(path: &Path, budget: u64) -> rusqlite::Result<Self> {
        Ok(Self {
            db: Arc::new(Mutex::new(History::open(path, budget)?)),
            rendering: Arc::new(Semaphore::new(1)),
        })
    }

    pub fn writer(&self, activity: SharedActivity) -> io::Result<Writer> {
        let (done, finished) = oneshot::channel();
        let state = activity.clone();
        let db = self.db.clone();
        let (send, mut input) = mpsc::channel::<Game>(2);
        std::thread::Builder::new()
            .name("history".into())
            .spawn(move || {
                while let Some(game) = input.blocking_recv() {
                    let result = game.pack().and_then(|bytes| {
                        let summary = game.summary().to_string();
                        db.lock()
                            .unwrap()
                            .save(&summary, &bytes)
                            .map_err(io::Error::other)
                    });
                    let mut a = state.lock().unwrap();
                    a.pending -= 1;
                    if let Err(e) = result {
                        a.failed += 1;
                        eprintln!("Could not archive completed game: {e}");
                    }
                }
                let _ = done.send(());
            })?;
        Ok(Writer {
            send,
            finished,
            activity,
        })
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route("/api/games", get(games))
            .route("/api/totals", get(totals))
            .route("/api/records", get(records))
            .route("/api/games/{id}/replay", get(replay))
            .route("/watch/replay/latest", get(latest))
            .with_state(self.clone())
    }

    async fn read<T: Send + 'static>(
        &self,
        query: impl FnOnce(&mut History) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, StatusCode> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || query(&mut db.lock().unwrap()))
            .await
            .map_err(internal)?
            .map_err(internal)
    }

    async fn playback(self, id: Option<i64>) -> Result<Response, StatusCode> {
        // Bound CPU and memory even when a busy match has millions of samples.
        let permit = self
            .rendering
            .clone()
            .try_acquire_owned()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let data = self
            .read(move |db| db.load(id))
            .await?
            .ok_or(StatusCode::NOT_FOUND)?;
        let body = tokio::task::spawn_blocking(move || -> io::Result<Vec<u8>> {
            let _permit = permit;
            let game = Game::unpack(&data)?;
            let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
            serde_json::to_writer(&mut gzip, &game.render()?)?;
            gzip.finish()
        })
        .await
        .map_err(internal)?
        .map_err(internal)?;
        Ok((
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CONTENT_ENCODING, "gzip"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response())
    }
}
fn internal(error: impl std::fmt::Display) -> StatusCode {
    eprintln!("History error: {error}");
    StatusCode::INTERNAL_SERVER_ERROR
}

#[derive(Deserialize)]
struct Page {
    before: Option<i64>,
}
async fn games(
    State(state): State<Replays>,
    Query(page): Query<Page>,
) -> Result<impl IntoResponse, StatusCode> {
    state.read(move |db| db.list(page.before)).await.map(Json)
}
async fn totals(State(state): State<Replays>) -> Result<impl IntoResponse, StatusCode> {
    state.read(History::totals).await.map(Json)
}
async fn records(State(state): State<Replays>) -> Result<impl IntoResponse, StatusCode> {
    state.read(|db| db.records()).await.map(Json)
}
async fn replay(State(state): State<Replays>, Id(id): Id<i64>) -> Result<Response, StatusCode> {
    state.playback(Some(id)).await
}
async fn latest(State(state): State<Replays>) -> Result<Response, StatusCode> {
    state.playback(None).await
}
