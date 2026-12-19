use std::{convert::Infallible, io, sync::Arc, thread};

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
use tokio::sync::{mpsc, watch};
use tokio_stream::{StreamExt, wrappers::WatchStream};

use crate::{
    arena::{Arena, SIZE, Trace, Well},
    replay::Replays,
    round_clock::Phase,
};

/// A self-contained view of the arena. Tick numbers are relative to the round.
#[derive(Serialize)]
pub struct Frame<T> {
    pub round: u64,
    pub tick: u64,
    pub scene: T,
}

#[derive(Clone)]
struct Packet {
    id: String,
    pub json: String,
}

impl Packet {
    fn encode(frame: Frame<impl Serialize>) -> serde_json::Result<Arc<Self>> {
        Ok(Arc::new(Self {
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
    pub(crate) activity: crate::activity::SharedActivity,
}

impl Spectators {
    pub fn new(allow_full_live: bool) -> Self {
        Self::with_history(
            allow_full_live,
            std::path::Path::new(":memory:"),
            1_500_000_000,
        )
        .expect("open in-memory history")
    }

    pub fn with_history(
        allow_full_live: bool,
        path: &std::path::Path,
        budget: u64,
    ) -> rusqlite::Result<Self> {
        Ok(Self {
            full: allow_full_live.then(|| watch::channel(None).0),
            bot: watch::channel(None).0,
            activity: Default::default(),
            replays: Replays::open(path, budget)?,
        })
    }

    /// Retain the latest frame even with zero viewers. Slow viewers can skip frames.
    pub fn publish(
        &self,
        full: Frame<impl Serialize>,
        bot: Frame<impl Serialize>,
    ) -> serde_json::Result<()> {
        let bot = Packet::encode(bot)?;
        if let Some(feed) = &self.full {
            feed.send_replace(Some(Packet::encode(full)?));
        }
        self.bot.send_replace(Some(bot));
        Ok(())
    }

    pub(crate) fn history_writer(&self) -> io::Result<crate::replay::Writer> {
        self.replays.writer(self.activity.clone())
    }

    pub(crate) fn full_live(&self) -> bool {
        self.full.is_some()
    }

    pub(crate) fn publisher(self) -> io::Result<Publisher> {
        let full_live = self.full_live();
        let (frames, mut pending) = mpsc::channel::<Snapshot>(4);
        thread::Builder::new()
            .name("spectator-encoding".into())
            .spawn(move || {
                while let Some(snapshot) = pending.blocking_recv() {
                    if let Err(error) = snapshot.encode(&self) {
                        eprintln!(
                            "Could not encode spectator frame for round {}: {error}",
                            snapshot.round
                        );
                    }
                }
            })?;
        Ok(Publisher { frames, full_live })
    }

    pub fn router(&self) -> Router {
        let router = Router::new()
            .route("/watch/bot", get(stream))
            .with_state(self.bot.clone())
            .merge(self.replays.router())
            .merge(crate::activity::router(self.activity.clone()));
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

#[derive(Serialize)]
struct PublicPlayer {
    id: u32,
    name: String,
    position: [f32; 2],
}

#[derive(Serialize)]
struct Scene<'a> {
    size: [f32; 2],
    players: &'a [PublicPlayer],
    traces: &'a [Trace],
    #[serde(skip_serializing_if = "Option::is_none")]
    full: Option<&'a FullScene>,
}

#[derive(Serialize)]
struct FullScene {
    wells: Vec<Well>,
    shots: Vec<Trace>,
    scores: Vec<(u32, u32)>,
    end_card: bool,
    ticks_remaining: u32,
}

struct Snapshot {
    round: u64,
    tick: u64,
    players: Vec<PublicPlayer>,
    traces: Vec<Trace>,
    full: Option<FullScene>,
}

impl Snapshot {
    fn encode(&self, spectators: &Spectators) -> serde_json::Result<()> {
        let Self {
            round,
            tick,
            players,
            traces,
            full,
        } = self;
        let scene = Scene {
            size: SIZE,
            players,
            traces,
            full: None,
        };
        let full = Frame {
            round: *round,
            tick: *tick,
            scene: Scene {
                full: full.as_ref(),
                ..scene
            },
        };
        spectators.publish(
            full,
            Frame {
                round: *round,
                tick: *tick,
                scene,
            },
        )
    }
}

pub(crate) struct Publisher {
    full_live: bool,
    frames: mpsc::Sender<Snapshot>,
}

impl Publisher {
    pub fn capture(&self, arena: &Arena) {
        if self.frames.capacity() == 0 {
            return;
        }
        let _ = self.frames.try_send(Snapshot {
            round: arena.clock.round(),
            tick: arena.tick,
            players: arena
                .players()
                .map(|player| PublicPlayer {
                    id: player.id,
                    name: player.name.clone(),
                    position: player.position.map(|x| x as f32),
                })
                .collect(),
            traces: arena.traces().cloned().collect(),
            full: self.full_live.then(|| FullScene {
                wells: arena.wells().to_vec(),
                shots: arena.in_flight().cloned().collect(),
                scores: arena
                    .players()
                    .map(|player| (player.id, player.score))
                    .collect(),
                end_card: arena.clock.phase() == Phase::EndCard,
                ticks_remaining: arena.clock.ticks_remaining(),
            }),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    #[test]
    fn slow_live_viewer_does_not_block_the_simulation() {
        let (frames, mut pending) = mpsc::channel(1);
        let publisher = Publisher {
            frames,
            full_live: false,
        };
        let mut arena = Arena::new(NonZeroU16::MIN, 0);
        publisher.capture(&arena);
        arena.step();
        publisher.capture(&arena);
        assert_eq!(pending.try_recv().unwrap().tick, 0);
        publisher.capture(&arena);
        assert_eq!(pending.try_recv().unwrap().tick, 1);
    }

    #[tokio::test]
    async fn encoding_worker_keeps_hidden_state_out_of_the_bot_frame() {
        let spectators = Spectators::new(true);
        let mut bot_feed = spectators.bot.subscribe();
        let mut full_feed = spectators.full.as_ref().unwrap().subscribe();
        let publisher = spectators.publisher().unwrap();
        let mut arena = Arena::new(NonZeroU16::MIN, 0);
        arena.add_player(0);
        arena.player(0).unwrap().score = 317;
        arena.player(0).unwrap().speed = 0.0;
        arena.queue_aim(0, 0.0);
        arena.step();
        publisher.capture(&arena);

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            bot_feed.changed().await.unwrap();
            full_feed.changed().await.unwrap();
        })
        .await
        .unwrap();
        let bot: serde_json::Value =
            serde_json::from_str(&bot_feed.borrow().as_ref().unwrap().json).unwrap();
        let full: serde_json::Value =
            serde_json::from_str(&full_feed.borrow().as_ref().unwrap().json).unwrap();
        assert_eq!(
            bot["scene"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>(),
            ["players", "size", "traces"]
        );
        assert_eq!(
            full["scene"]["full"]["scores"],
            serde_json::json!([[0, 317]])
        );
        assert_eq!(full["scene"]["full"]["shots"].as_array().unwrap().len(), 1);
        assert_eq!(full["scene"]["full"]["wells"].as_array().unwrap().len(), 24);
    }
}
