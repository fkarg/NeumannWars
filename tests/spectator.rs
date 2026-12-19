use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
    response::Response,
};
use http_body_util::BodyExt;
use neumannwars::spectator::{Frame, Spectators};
use serde_json::json;
use tower::ServiceExt;

async fn get(router: &Router, path: &str) -> Response {
    router
        .clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn frame(response: &mut Response) -> String {
    let packet = response.body_mut().frame().await.unwrap().unwrap();
    String::from_utf8(packet.into_data().unwrap().to_vec()).unwrap()
}

fn publish(spectators: &Spectators, tick: u64) {
    spectators
        .publish(
            Frame {
                round: 3,
                tick,
                scene: json!({"planets":[{"x":53,"y":21,"radius":8}]}),
            },
            Frame {
                round: 3,
                tick,
                scene: json!({"players":[{"x":19,"y":17}]}),
            },
        )
        .unwrap();
}

#[tokio::test]
async fn browsers_get_the_latest_frame_for_their_selected_view() {
    let spectators = Spectators::new(true);
    let router = spectators.router();
    publish(&spectators, 17);

    let mut full = get(&router, "/watch/full").await;
    let mut bot = get(&router, "/watch/bot").await;
    assert_eq!(full.status(), StatusCode::OK);
    assert_eq!(bot.status(), StatusCode::OK);
    assert_eq!(bot.headers()["content-type"], "text/event-stream");

    assert_eq!(
        frame(&mut full).await,
        "id: 3:17\ndata: {\"round\":3,\"tick\":17,\"scene\":{\"planets\":[{\"radius\":8,\"x\":53,\"y\":21}]}}\n\n"
    );
    assert_eq!(
        frame(&mut bot).await,
        "id: 3:17\ndata: {\"round\":3,\"tick\":17,\"scene\":{\"players\":[{\"x\":19,\"y\":17}]}}\n\n"
    );

    publish(&spectators, 18);
    publish(&spectators, 19);
    assert!(frame(&mut bot).await.starts_with("id: 3:19\n"));
    assert!(frame(&mut full).await.starts_with("id: 3:19\n"));
    assert!(
        frame(&mut get(&router, "/watch/bot").await)
            .await
            .starts_with("id: 3:19\n")
    );
}

#[tokio::test]
async fn disabling_full_live_keeps_the_bot_view_available() {
    let spectators = Spectators::new(false);
    let router = spectators.router();
    publish(&spectators, 17);

    assert_eq!(
        get(&router, "/watch/full").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(get(&router, "/watch/bot").await.status(), StatusCode::OK);
}

async fn replay(router: &Router, path: &str) -> serde_json::Value {
    let response = get(router, path).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_reader(flate2::read::GzDecoder::new(bytes.as_ref())).unwrap()
}

// Sampled frames of empty rounds used to displace the last playable replay.
// Wait for the actual round transitions before checking the persisted archive.
#[tokio::test]
async fn idle_and_empty_rounds_preserve_the_last_playable_game_across_restarts() {
    use std::{num::NonZeroU16, time::Duration};
    use tokio::{
        io::AsyncWriteExt,
        net::{TcpListener, TcpStream},
    };

    let path = std::env::temp_dir().join(format!("neumannwars-{}.sqlite3", rand::random::<u64>()));
    let open = || Spectators::with_history(false, &path, 1_000_000).unwrap();
    let spectators = open();
    let router = spectators.router();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(neumannwars::server::run(
        listener,
        spectators,
        NonZeroU16::MIN,
        0,
    ));

    tokio::time::timeout(Duration::from_secs(6), async {
        let mut bot = TcpStream::connect(address).await.unwrap();
        bot.write_all(b"b 9\nn Solo\nv 0\n0\n").await.unwrap();
        let mut feed = get(&router, "/watch/bot").await;
        // Round two has an idle bot. Round three is entirely empty.
        for round in [2, 4] {
            loop {
                let packet = frame(&mut feed).await;
                let data = packet.split_once("data: ").unwrap().1;
                let sample: serde_json::Value = serde_json::from_str(data).unwrap();
                if sample["round"] == round && sample["tick"] != 0 {
                    let players = sample["scene"]["players"].as_array().unwrap();
                    if round == 2 {
                        assert_eq!(players.len(), 1);
                        bot.write_all(b"q\n").await.unwrap();
                    } else {
                        assert!(players.is_empty());
                    }
                    break;
                }
            }
        }
    })
    .await
    .unwrap();

    let latest = replay(&router, "/watch/replay/latest").await;
    assert_eq!(latest["round"], 1);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    drop(router);

    let reopened = open().router();
    let response = get(&reopened, "/api/games").await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let games: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(games.len(), 1);
    let game = &games[0];
    assert_eq!(game["available"], true);
    assert_eq!(game["summary"]["round"], 1);
    assert_eq!(game["summary"]["ticks"], 60);
    let player = &game["summary"]["players"][0];
    assert_eq!(player["name"], "Solo");
    assert_eq!(player["shots"], 1);
    assert_eq!(player["points"], 0);
    assert_eq!(player["energy_spent"], 0.0);
    let id = game["id"].as_i64().unwrap();
    assert_eq!(
        replay(&reopened, &format!("/api/games/{id}/replay")).await,
        latest
    );
    assert_eq!(replay(&reopened, "/watch/replay/latest").await, latest);
    drop(reopened);
    std::fs::remove_file(path).unwrap();
}
