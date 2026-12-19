use std::{env, io, net::SocketAddr, num::NonZeroU16, path::PathBuf};

use axum::{Json, Router, response::Html, routing::get};
use neumannwars::{round_clock::DEFAULT_END_CARD_SECONDS, server, spectator::Spectators};
use serde::Serialize;
use server::MapVisibility;

const HELP: &str = "VonNeumannWars
  --bots ADDRESS          Bot TCP listener (default 127.0.0.1:3490)
  --web ADDRESS           Browser HTTP listener (default 127.0.0.1:8080)
  --round-seconds NUMBER  Playing time per round (default 300)
  --end-card-seconds N    Results screen duration (default 10, 0 to skip)
  --history PATH         SQLite game history (default neumannwars.sqlite3, :memory: to disable persistence)
  --send-planets         Training mode with live maps for bots and viewers
  --reveal-on-end-card   Send the finished map to bots during the end card only
  --bot-view-only        Disable full live viewing";

struct Options {
    bots: SocketAddr,
    web: SocketAddr,
    round_seconds: NonZeroU16,
    end_card_seconds: u16,
    full_live: bool,
    history: PathBuf,
    visibility: MapVisibility,
}

impl Options {
    fn parse() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let mut options = Self {
            bots: "127.0.0.1:3490".parse()?,
            web: "127.0.0.1:8080".parse()?,
            round_seconds: NonZeroU16::new(300).unwrap(),
            end_card_seconds: DEFAULT_END_CARD_SECONDS,
            full_live: true,
            visibility: MapVisibility::Blind,
            history: "neumannwars.sqlite3".into(),
        };
        let mut args = env::args().skip(1);
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("{flag} requires a value"),
                    )
                })
            };
            match flag.as_str() {
                "--help" | "-h" => return Ok(None),
                "--bots" => options.bots = value()?.parse()?,
                "--web" => options.web = value()?.parse()?,
                "--round-seconds" => options.round_seconds = value()?.parse()?,
                "--end-card-seconds" => options.end_card_seconds = value()?.parse()?,
                "--history" => options.history = value()?.into(),
                "--send-planets" | "--reveal-on-end-card" => {
                    if options.visibility != MapVisibility::Blind {
                        return Err("select only one map disclosure option".into());
                    }
                    options.visibility = if flag == "--send-planets" {
                        MapVisibility::Training
                    } else {
                        MapVisibility::EndCard
                    };
                }
                "--bot-view-only" => options.full_live = false,
                _ => return Err(format!("unknown option {flag}").into()),
            }
        }
        options.full_live &= options.visibility == MapVisibility::Training;
        Ok(Some(options))
    }
}

#[derive(Serialize)]
struct WatchOptions {
    full_live: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(options) = Options::parse()? else {
        println!("{HELP}");
        return Ok(());
    };

    let bots = tokio::net::TcpListener::bind(options.bots).await?;
    let web = tokio::net::TcpListener::bind(options.web).await?;
    let spectators = Spectators::with_history(options.full_live, &options.history, 1_500_000_000)?;
    let watch = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/watch.html")) }),
        )
        .route(
            "/watch/options",
            get(move || async move {
                Json(WatchOptions {
                    full_live: options.full_live,
                })
            }),
        )
        .merge(spectators.router());

    println!(
        "Bots on {}, watch at http://{}",
        bots.local_addr()?,
        web.local_addr()?
    );
    #[cfg(unix)]
    let shutdown = {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        async move {
            tokio::select! {
                _ = term.recv() => {},
                _ = interrupt.recv() => {},
            }
        }
    };
    #[cfg(not(unix))]
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    tokio::select! {
        result = server::run_until(bots, spectators, options.round_seconds, options.end_card_seconds, options.visibility, shutdown) => result?,
        result = axum::serve(web, watch) => result?,
    }
    Ok(())
}
