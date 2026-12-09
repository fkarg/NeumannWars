use std::{convert::Infallible, sync::Arc};

use axum::{
    Router,
    extract::State,
    http::{HeaderValue, header},
    response::{
        IntoResponse,
        sse::{Event, KeepAlive, Sse},
    },
    routing::get,
};
use serde::Serialize;
use tokio::sync::watch;
use tokio_stream::{StreamExt, wrappers::WatchStream};

use crate::replay::Replays;

/// A self-contained view of the arena. Tick numbers are relative to the round.
#[derive(Serialize)]
pub struct Frame<T> {
    pub round: u64,
    pub tick: u64,
    pub scene: T,
}

#[derive(Clone)]
pub(crate) struct Packet {
    pub round: u64,
    id: String,
    pub json: String,
}

impl Packet {
    fn encode(frame: Frame<impl Serialize>) -> serde_json::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            round: frame.round,
            id: format!("{}:{}", frame.round, frame.tick),
            json: serde_json::to_string(&frame)?,
        }))
    }
}

type Feed = watch::Sender<Option<Arc<Packet>>>;

/// Read-only browser streams. The arena supplies the two projections separately.
pub struct Spectators {
    full: Option<Feed>,
    bot: Feed,
    replays: Replays,
}

impl Spectators {
    pub fn new(allow_full_live: bool) -> Self {
        Self {
            full: allow_full_live.then(|| watch::channel(None).0),
            bot: watch::channel(None).0,
            replays: Replays::new(),
        }
    }

    /// Retain the latest frame even with zero viewers. Slow viewers can skip frames.
    pub fn publish(
        &self,
        full: Frame<impl Serialize>,
        bot: Frame<impl Serialize>,
    ) -> serde_json::Result<()> {
        let bot = Packet::encode(bot)?;
        let full = Packet::encode(full)?;
        self.replays.record(Arc::clone(&full));
        if let Some(feed) = &self.full {
            feed.send_replace(Some(full));
        }
        self.bot.send_replace(Some(bot));
        Ok(())
    }

    /// Archive the final state after the round's last playing tick.
    pub fn complete_round(&self, frame: Frame<impl Serialize>) -> serde_json::Result<()> {
        self.replays.complete(Packet::encode(frame)?);
        Ok(())
    }

    pub fn router(&self) -> Router {
        let router = Router::new()
            .route("/watch/bot", get(stream))
            .with_state(self.bot.clone())
            .merge(self.replays.router());
        if let Some(feed) = &self.full {
            router.merge(
                Router::new()
                    .route("/watch/full", get(stream))
                    .with_state(feed.clone()),
            )
        } else {
            router
        }
    }
}

async fn stream(State(feed): State<Feed>) -> impl IntoResponse {
    let events = WatchStream::new(feed.subscribe()).filter_map(|packet| {
        packet.map(|packet| Ok::<_, Infallible>(Event::default().id(&packet.id).data(&packet.json)))
    });
    (
        [
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (
                header::HeaderName::from_static("x-accel-buffering"),
                HeaderValue::from_static("no"),
            ),
        ],
        Sse::new(events).keep_alive(KeepAlive::default()),
    )
}
