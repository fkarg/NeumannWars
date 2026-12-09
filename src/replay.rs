use std::{
    io::{self, Write},
    sync::Arc,
};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use flate2::{Compression, write::GzEncoder};
use tokio::sync::{mpsc, watch};

use crate::spectator::Packet;

const MAX_COMPRESSED_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct BoundedBuffer(Vec<u8>);

impl Write for BoundedBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > MAX_COMPRESSED_BYTES - self.0.len() {
            return Err(io::Error::other("replay exceeds the storage limit"));
        }
        self.0.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) struct Replays {
    frames: mpsc::Sender<Arc<Packet>>,
    completed: watch::Receiver<Option<Bytes>>,
}

impl Replays {
    pub fn new() -> Self {
        let (frames, mut input) = mpsc::channel::<Arc<Packet>>(16);
        let (completed, available) = watch::channel(None);
        std::thread::spawn(move || {
            let mut active_round = None;
            let mut writer: Option<GzEncoder<BoundedBuffer>> = None;
            while let Some(frame) = input.blocking_recv() {
                if active_round != Some(frame.round) {
                    if let Some(previous) = writer.take()
                        && let Ok(buffer) = previous.finish()
                    {
                        completed.send_replace(Some(Bytes::from(buffer.0)));
                    }

                    active_round = Some(frame.round);
                    writer = Some(GzEncoder::new(
                        BoundedBuffer::default(),
                        Compression::fast(),
                    ));
                }
                if let Some(output) = &mut writer
                    && output
                        .write_all(frame.json.as_bytes())
                        .and_then(|_| output.write_all(b"\n"))
                        .is_err()
                {
                    writer = None;
                }
            }
        });
        Self {
            frames,
            completed: available,
        }
    }

    /// Recording can miss sampled frames under sustained pressure. It never waits
    /// on the compressor or delays the simulation.
    pub fn record(&self, frame: Arc<Packet>) {
        let _ = self.frames.try_send(frame);
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route("/watch/replay/latest", get(latest))
            .with_state(self.completed.clone())
    }
}

async fn latest(State(replay): State<watch::Receiver<Option<Bytes>>>) -> impl IntoResponse {
    let Some(bytes) = replay.borrow().clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, "application/x-ndjson"),
            (header::CONTENT_ENCODING, "gzip"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}
