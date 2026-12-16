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

    pub(crate) fn publisher(self) -> io::Result<Publisher> {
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
        Ok(Publisher { frames })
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

#[derive(Serialize)]
pub(crate) struct PublicPlayer {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) position: [f32; 2],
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
pub(crate) struct FullScene {
    pub(crate) wells: Vec<Well>,
    pub(crate) shots: Vec<Trace>,
    pub(crate) scores: Vec<(u32, u32)>,
    pub(crate) end_card: bool,
    pub(crate) ticks_remaining: u32,
}

pub(crate) struct Snapshot {
    pub(crate) round: u64,
    pub(crate) tick: u64,
    pub(crate) size: [f32; 2],
    pub(crate) final_frame: bool,
    pub(crate) players: Vec<PublicPlayer>,
    pub(crate) traces: Vec<Trace>,
    pub(crate) full: FullScene,
}

impl Snapshot {
    fn encode(&self, spectators: &Spectators) -> serde_json::Result<()> {
        let Self {
            round,
            tick,
            size,
            final_frame,
            players,
            traces,
            full,
        } = self;
        let scene = Scene {
            size: *size,
            players,
            traces,
            full: None,
        };
        let full = Frame {
            round: *round,
            tick: *tick,
            scene: Scene {
                full: Some(full),
                ..scene
            },
        };
        if *final_frame {
            spectators.complete_round(full)
        } else {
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
}

pub(crate) struct Publisher {
    frames: mpsc::Sender<Snapshot>,
}

impl Publisher {
    pub fn submit(&self, snapshot: Snapshot) {
        if snapshot.final_frame || self.frames.capacity() > 1 {
            let _ = self.frames.try_send(snapshot);
        }
    }

    pub fn capture(&self, arena: &Arena, final_frame: bool) {
        // This is a single-producer queue. Ordinary frames leave room for the
        // final frame, and the arena never waits for the encoder.
        if !final_frame && self.frames.capacity() <= 1 {
            return;
        }
        let _ = self.frames.try_send(Snapshot {
            round: arena.clock.round(),
            tick: arena.tick,
            size: SIZE,
            final_frame,
            players: arena
                .players()
                .map(|player| PublicPlayer {
                    id: player.id,
                    name: player.name.clone(),
                    position: player.position.map(|x| x as f32),
                })
                .collect(),
            traces: arena.traces().cloned().collect(),
            full: FullScene {
                wells: arena.wells().to_vec(),
                shots: arena.in_flight().cloned().collect(),
                scores: arena
                    .players()
                    .map(|player| (player.id, player.score))
                    .collect(),
                end_card: final_frame || arena.clock.phase() == Phase::EndCard,
                ticks_remaining: if final_frame {
                    0
                } else {
                    arena.clock.ticks_remaining()
                },
            },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    #[test]
    fn queued_samples_leave_room_for_the_last_frame() {
        let (frames, mut pending) = mpsc::channel(2);
        let publisher = Publisher { frames };
        let mut arena = Arena::new(NonZeroU16::MIN, 0);
        publisher.capture(&arena, false);
        arena.step();
        publisher.capture(&arena, false);
        for _ in 1..60 {
            arena.step_with_round_end(|arena| publisher.capture(arena, true));
        }
        assert_eq!(arena.clock.round(), 2);
        publisher.capture(&arena, false);

        let first = pending.try_recv().unwrap();
        assert_eq!((first.round, first.tick, first.final_frame), (1, 0, false));
        let last = pending.try_recv().unwrap();
        assert_eq!((last.round, last.tick, last.final_frame), (1, 60, true));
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
        publisher.capture(&arena, false);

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
