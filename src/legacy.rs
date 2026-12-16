//! Run the original NewtonWars core as a child and feed the Rust spectator server.

use std::{
    io::{self, Read},
    net::TcpListener,
    num::NonZeroU16,
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
};

use crate::{
    arena::{Trace, Well},
    spectator::{FullScene, PublicPlayer, Snapshot, Spectators},
};

const MAX_FRAME: usize = 13 * 1024 * 1024;

struct Core(Child);

impl Drop for Core {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub async fn run(
    executable: &Path,
    listener: TcpListener,
    seconds: NonZeroU16,
    spectators: Spectators,
) -> io::Result<()> {
    let source_fd = listener.as_raw_fd();
    let mut command = Command::new(executable);
    command
        .args(["roundtime", &seconds.to_string()])
        .env("NEUMANNWARS_CORE_LISTENER", source_fd.to_string())
        .stdout(Stdio::piped());

    // SAFETY: the parent retains the socket until spawn returns. The child
    // hook only makes async-signal-safe descriptor calls before exec.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(source_fd, libc::F_SETFD, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut core = Core(command.spawn()?);
    drop(listener);
    let mut output = core.0.stdout.take().unwrap();
    let publisher = spectators.publisher()?;

    tokio::task::spawn_blocking(move || {
        if read_bytes::<4>(&mut output)? != *b"NW01" {
            return Err(invalid("unsupported NewtonWars snapshot stream"));
        }
        let mut frame = Vec::new();
        loop {
            let length = count(&mut output, MAX_FRAME)?;
            frame.resize(length, 0);
            output.read_exact(&mut frame)?;
            publisher.submit(snapshot(&mut frame.as_slice())?);
        }
    })
    .await?
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn read_bytes<const N: usize>(source: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    source.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn word(source: &mut impl Read) -> io::Result<u32> {
    Ok(u32::from_ne_bytes(read_bytes(source)?))
}

fn count(source: &mut impl Read, max: usize) -> io::Result<usize> {
    let value = word(source)? as usize;
    if value > max {
        return Err(invalid("NewtonWars snapshot count exceeds its limit"));
    }
    Ok(value)
}

fn decimal(source: &mut impl Read) -> io::Result<f32> {
    Ok(f32::from_ne_bytes(read_bytes(source)?))
}

fn point(source: &mut impl Read) -> io::Result<[f32; 2]> {
    Ok([decimal(source)?, decimal(source)?])
}

fn snapshot(source: &mut &[u8]) -> io::Result<Snapshot> {
    let round = u64::from(word(source)?);
    let tick = u64::from(word(source)?);
    let final_frame = word(source)? != 0;
    let end_card = word(source)? != 0;
    let ticks_remaining = word(source)?;
    let size = point(source)?;

    let well_count = count(source, 64)?;
    let mut wells = Vec::with_capacity(well_count);
    for _ in 0..well_count {
        wells.push(Well {
            position: point(source)?.map(f64::from),
            radius: f64::from(decimal(source)?),
        });
    }

    let player_count = count(source, 12)?;
    let mut players = Vec::with_capacity(player_count);
    let mut scores = Vec::with_capacity(player_count);
    for _ in 0..player_count {
        let id = word(source)?;
        let position = point(source)?;
        scores.push((id, word(source)?));
        let name = read_bytes::<16>(source)?;
        let name = name.split(|&byte| byte == 0).next().unwrap();
        players.push(PublicPlayer {
            id,
            name: String::from_utf8_lossy(name).into_owned(),
            position,
        });
    }

    let mut traces = Vec::new();
    let mut shots = Vec::new();
    for _ in 0..count(source, 12 * 64)? {
        let owner = word(source)?;
        let active = word(source)? != 0;
        let angle = f64::from_ne_bytes(read_bytes(source)?);
        let speed = f64::from_ne_bytes(read_bytes(source)?);
        let points = (0..count(source, 2_000)?)
            .map(|_| point(source))
            .collect::<io::Result<Vec<_>>>()?;
        let trace = Trace {
            owner,
            angle,
            speed,
            points,
        };
        if active {
            shots.push(trace);
        } else {
            traces.push(trace);
        }
    }
    if !source.is_empty() {
        return Err(invalid("unexpected trailing data in NewtonWars snapshot"));
    }
    Ok(Snapshot {
        round,
        tick,
        size,
        final_frame,
        players,
        traces,
        full: FullScene {
            wells,
            shots,
            scores,
            end_card,
            ticks_remaining,
        },
    })
}
