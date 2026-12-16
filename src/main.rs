use std::{env, io, net::SocketAddr, num::NonZeroU16, path::PathBuf};

use axum::{Json, Router, response::Html, routing::get};
use neumannwars::{round_clock::DEFAULT_END_CARD_SECONDS, server, spectator::Spectators};
use serde::Serialize;

const HELP: &str = "NeumannWars
  --bots ADDRESS          Bot TCP listener (default 127.0.0.1:3490)
  --web ADDRESS           Browser HTTP listener (default 127.0.0.1:8080)
  --round-seconds NUMBER  Playing time per round (default 300)
  --end-card-seconds N    Results screen duration (default 10, 0 to skip)
  --bot-view-only        Disable full live viewing
  --newtonwars-core PATH Run the original headless NewtonWars executable";

struct Options {
    bots: SocketAddr,
    web: SocketAddr,
    round_seconds: NonZeroU16,
    end_card_seconds: u16,
    full_live: bool,
    newtonwars_core: Option<PathBuf>,
}

impl Options {
    fn parse() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let mut options = Self {
            bots: "127.0.0.1:3490".parse()?,
            web: "127.0.0.1:8080".parse()?,
            round_seconds: NonZeroU16::new(300).unwrap(),
            end_card_seconds: DEFAULT_END_CARD_SECONDS,
            full_live: true,
            newtonwars_core: None,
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
                "--bot-view-only" => options.full_live = false,
                "--newtonwars-core" => options.newtonwars_core = Some(value()?.into()),
                _ => return Err(format!("unknown option {flag}").into()),
            }
        }
        if options.newtonwars_core.is_some() {
            if !cfg!(unix) {
                return Err("the original NewtonWars core requires macOS or Linux".into());
            }
            if options.end_card_seconds != DEFAULT_END_CARD_SECONDS {
                return Err("the original NewtonWars core sets its own end-card duration".into());
            }
            if options.round_seconds.get() > 3600 {
                return Err("the original NewtonWars round limit is 3600 seconds".into());
            }
        }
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

    let bots = std::net::TcpListener::bind(options.bots)?;
    let web = tokio::net::TcpListener::bind(options.web).await?;
    let spectators = Spectators::new(options.full_live);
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
    if let Some(executable) = options.newtonwars_core {
        tokio::try_join!(
            neumannwars::legacy::run(&executable, bots, options.round_seconds, spectators),
            async { axum::serve(web, watch).await },
        )?;
        return Ok(());
    }

    bots.set_nonblocking(true)?;
    let bots = tokio::net::TcpListener::from_std(bots)?;
    tokio::try_join!(
        server::run(
            bots,
            spectators,
            options.round_seconds,
            options.end_card_seconds
        ),
        async { axum::serve(web, watch).await },
    )?;
    Ok(())
}
