//! One blind, seeded match controlled by scripts/tournament/run.py.
use neumannwars::{arena::CAPACITY, server};
use std::{env, io, num::NonZeroU16};
use tokio::net::TcpListener;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [seed, seconds, players] = args.as_slice() else {
        return Err("Usage: tournament SEED ROUND_SECONDS PLAYERS".into());
    };
    let seed: u64 = seed.parse()?;
    let seconds: NonZeroU16 = seconds.parse()?;
    let players: u32 = players.parse()?;
    if !(2..=CAPACITY).contains(&players) {
        return Err(format!("expected 2 to {CAPACITY} players").into());
    }
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    println!("PORT {}", listener.local_addr()?.port());
    let result = server::tournament(listener, players, seconds, seed).await?;
    serde_json::to_writer(io::stdout().lock(), &result)?;
    println!();
    Ok(())
}
