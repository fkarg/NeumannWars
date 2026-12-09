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

#[tokio::test]
async fn the_full_replay_becomes_public_only_after_the_round() {
    use std::{io::Read, time::Duration};

    let spectators = Spectators::new(false);
    let router = spectators.router();
    publish(&spectators, 17);
    publish(&spectators, 18);
    assert_eq!(
        get(&router, "/watch/replay/latest").await.status(),
        StatusCode::NOT_FOUND
    );

    spectators
        .complete_round(Frame {
            round: 3,
            tick: 19,
            scene: json!({"scores":[[1,2]]}),
        })
        .unwrap();
    // Live end-card samples don't change a completed replay.
    publish(&spectators, 20);
    spectators
        .publish(
            Frame {
                round: 4,
                tick: 0,
                scene: json!({"hidden":"next round"}),
            },
            Frame {
                round: 4,
                tick: 0,
                scene: json!({}),
            },
        )
        .unwrap();

    let response = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let response = get(&router, "/watch/replay/latest").await;
            if response.status() == StatusCode::OK {
                break response;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(response.headers()["content-encoding"], "gzip");
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let mut ndjson = String::new();
    flate2::read::GzDecoder::new(bytes.as_ref())
        .read_to_string(&mut ndjson)
        .unwrap();
    let frames: Vec<serde_json::Value> = ndjson
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        frames,
        [
            json!({"round":3,"tick":17,"scene":{"planets":[{"x":53,"y":21,"radius":8}]}}),
            json!({"round":3,"tick":18,"scene":{"planets":[{"x":53,"y":21,"radius":8}]}}),
            json!({"round":3,"tick":19,"scene":{"scores":[[1,2]]}}),
        ]
    );
}
