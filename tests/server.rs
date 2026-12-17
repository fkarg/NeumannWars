use std::{io, num::NonZeroU16, time::Duration};

use neumannwars::{arena::SIZE, server, spectator::Spectators};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

async fn prompt(socket: &mut TcpStream) -> io::Result<()> {
    let mut previous = 0;
    for _ in 0..128 {
        let byte = socket.read_u8().await?;
        if previous == b'>' && byte == b' ' {
            return Ok(());
        }
        previous = byte;
    }
    Err(io::Error::other("missing prompt"))
}

// A missing planet frame made clients interpret the roster as the gravity field.
async fn planets(socket: &mut TcpStream) -> io::Result<Vec<[f64; 4]>> {
    assert_eq!(socket.read_u32_le().await?, 9);
    assert_eq!(socket.read_u32_le().await?, 24);
    assert_eq!(socket.read_u32_le().await?, 32);
    let mut result = Vec::new();
    for _ in 0..24 {
        let x = socket.read_f64_le().await?;
        let y = socket.read_f64_le().await?;
        let radius = socket.read_f64_le().await?;
        let mass = socket.read_f64_le().await?;
        assert!((20.0..=40.0).contains(&radius));
        assert_eq!(mass, radius * radius * radius / 10.0);
        result.push([x, y, radius, mass]);
    }
    Ok(result)
}

async fn positions(socket: &mut TcpStream, count: usize) -> io::Result<Vec<[f32; 2]>> {
    let mut positions = Vec::new();
    for player in 0..count {
        assert_eq!(socket.read_u32_le().await?, 3);
        assert_eq!(socket.read_u32_le().await?, player as u32);
        positions.push([socket.read_f32_le().await?, socket.read_f32_le().await?]);
    }
    Ok(positions)
}

#[tokio::test]
async fn v8_and_v9_clients_receive_shots_and_a_new_round_over_tcp() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(server::run(
        listener,
        Spectators::new(true),
        NonZeroU16::new(2).unwrap(),
        0,
    ));
    timeout(Duration::from_secs(5), async {
        let mut v8 = TcpStream::connect(address).await?;
        prompt(&mut v8).await?;
        v8.write_all(b"n Einstein\r\n").await?;
        prompt(&mut v8).await?;
        v8.write_all(b"b 8\n").await?;
        assert_eq!(v8.read_u32_le().await?, 7);
        assert_eq!(v8.read_u32_le().await?, 0);
        assert_eq!(v8.read_u32_le().await?, 3);
        assert_eq!(v8.read_u32_le().await?, 1);
        assert_eq!(v8.read_u32_le().await?, 0);
        let layout = planets(&mut v8).await?;
        let before = positions(&mut v8, 1).await?;

        let mut v9 = TcpStream::connect(address).await?;
        prompt(&mut v9).await?;
        v9.write_all(b"b 9\nn Savo\nu\n").await?;
        assert_eq!(v9.read_u32_le().await?, 1);
        assert_eq!(v9.read_u32_le().await?, 1);
        assert_eq!(planets(&mut v9).await?, layout);
        let both = positions(&mut v9, 2).await?;
        assert_eq!(both[0], before[0]);
        assert_eq!(v9.read_u32_le().await?, 8);
        assert_eq!(v9.read_u32_le().await?, 1);
        assert!(v9.read_f64_le().await? >= 20.0);

        v8.write_all(b"v 18\n90\n").await?;
        assert_eq!(v9.read_u32_le().await?, 5);
        assert_eq!(v9.read_u32_le().await?, 0);
        assert_eq!(v9.read_f64_le().await?, 90.0);
        assert_eq!(v9.read_f64_le().await?, 18.0);
        assert_eq!(v9.read_u32_le().await?, 6);
        assert_eq!(v9.read_u32_le().await?, 0);
        assert_eq!(v9.read_f64_le().await?, 90.0);
        assert_eq!(v9.read_f64_le().await?, 18.0);
        let points = v9.read_u32_le().await?;
        assert!(points > 1);
        assert_eq!(
            [v9.read_f32_le().await?, v9.read_f32_le().await?],
            before[0]
        );
        let next = [v9.read_f32_le().await?, v9.read_f32_le().await?];
        assert!(next[1] < before[0][1]);
        let mut rest = vec![0; (points as usize - 2) * 8];
        v9.read_exact(&mut rest).await?;
        // Random maps may cause a hit before rollover. Each hit produces
        // ten debris launches and a respawn, with later traces for debris.
        loop {
            match v9.read_u32_le().await? {
                5 => {
                    let victim = v9.read_u32_le().await?;
                    for i in 0..10 {
                        if i > 0 {
                            assert_eq!(v9.read_u32_le().await?, 5);
                            assert_eq!(v9.read_u32_le().await?, victim);
                        }
                        assert!((0.0..=360.0).contains(&v9.read_f64_le().await?));
                        assert_eq!(v9.read_f64_le().await?, 3.0);
                    }
                    assert_eq!(v9.read_u32_le().await?, 3);
                    assert_eq!(v9.read_u32_le().await?, victim);
                    v9.read_exact(&mut [0; 8]).await?;
                }
                6 => {
                    assert!(v9.read_u32_le().await? < 2);
                    assert!((0.0..=360.0).contains(&v9.read_f64_le().await?));
                    assert_eq!(v9.read_f64_le().await?, 3.0);
                    let count = v9.read_u32_le().await? as usize;
                    assert!((2..=2_000).contains(&count));
                    v9.read_exact(&mut vec![0; 8 * count]).await?;
                }
                3 => break,
                kind => panic!("unexpected packet {kind} before rollover"),
            }
        }
        assert_eq!(v9.read_u32_le().await?, 0);
        let first = [v9.read_f32_le().await?, v9.read_f32_le().await?];
        assert_eq!(v9.read_u32_le().await?, 3);
        assert_eq!(v9.read_u32_le().await?, 1);
        let after = [first, [v9.read_f32_le().await?, v9.read_f32_le().await?]];
        assert_ne!(planets(&mut v9).await?, layout);
        assert_ne!(after[0], both[0]);
        assert_ne!(after[1], both[1]);

        // A new round resets the speed set by the previous round's v command.
        v8.write_all(b"90\n").await?;
        assert_eq!(v9.read_u32_le().await?, 5);
        assert_eq!(v9.read_u32_le().await?, 0);
        assert_eq!(v9.read_f64_le().await?, 90.0);
        assert_eq!(v9.read_f64_le().await?, 10.0);
        Ok::<(), io::Error>(())
    })
    .await
    .unwrap()
    .unwrap();
    server.abort();
}

#[tokio::test]
async fn legacy_text_commands_and_a_long_name_keep_the_session_open() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(server::run(
        listener,
        Spectators::new(false),
        NonZeroU16::new(30).unwrap(),
        7,
    ));
    timeout(Duration::from_secs(3), async {
        let mut socket = TcpStream::connect(address).await?;
        prompt(&mut socket).await?;
        socket.write_all(b"g\nu\ne\n").await?;
        let mut response = [0; 23];
        socket.read_exact(&mut response).await?;
        assert_eq!(&response, b"255  51  51\n>   20\n> > ");
        socket.write_all(b"e\n").await?;
        let mut echoed = [0; 5];
        socket.read_exact(&mut echoed).await?;
        assert_eq!(&echoed, b"e\r\n> ");
        let mut command = b"n Grace\x07 Hopper ".to_vec();
        command.extend([b'X'; 200]);
        command.push(b'\n');
        socket.write_all(&command).await?;
        prompt(&mut socket).await?;
        socket.write_all(b"b \x018\n").await?;
        assert_eq!(socket.read_u32_le().await?, 7);
        assert_eq!(socket.read_u32_le().await?, 0);
        assert_eq!(socket.read_u32_le().await?, 3);
        Ok::<(), io::Error>(())
    })
    .await
    .unwrap()
    .unwrap();
    task.abort();
}

#[tokio::test]
async fn version_zero_enters_legacy_bot_mode_and_can_toggle_back() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(server::run(
        listener,
        Spectators::new(false),
        NonZeroU16::new(30).unwrap(),
        7,
    ));
    timeout(Duration::from_secs(3), async {
        let mut socket = TcpStream::connect(address).await?;
        prompt(&mut socket).await?;
        socket.write_all(b"b 0\n").await?;
        assert_eq!(socket.read_u32_le().await?, 1);
        assert_eq!(socket.read_u32_le().await?, 0);
        planets(&mut socket).await?;
        let x = positions(&mut socket, 1).await?[0][0];

        let angle = if x < SIZE[0] / 2.0 { 180 } else { 0 };
        socket
            .write_all(format!("v 18\n{angle}\n").as_bytes())
            .await?;
        assert_eq!(socket.read_u32_le().await?, 4);
        assert_eq!(socket.read_u32_le().await?, 0);
        let count = socket.read_u32_le().await? as usize;
        assert!((2..=2_000).contains(&count));
        socket.read_exact(&mut vec![0; count * 8]).await?;

        socket.write_all(b"b 0\n").await?;
        prompt(&mut socket).await?;
        Ok::<(), io::Error>(())
    })
    .await
    .unwrap()
    .unwrap();
    task.abort();
}

#[tokio::test]
async fn a_command_batch_reports_energy_before_launching_its_last_aim() {
    // Bots use the energy response as the pre-launch balance for the tick.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(server::run(
        listener,
        Spectators::new(false),
        NonZeroU16::new(30).unwrap(),
        7,
    ));
    timeout(Duration::from_secs(3), async {
        let mut socket = TcpStream::connect(address).await?;
        prompt(&mut socket).await?;
        socket.write_all(b"b 9\n").await?;
        assert_eq!(socket.read_u32_le().await?, 1);
        assert_eq!(socket.read_u32_le().await?, 0);
        planets(&mut socket).await?;
        positions(&mut socket, 1).await?;

        // A second read used to overwrite the first aim before either
        // launched. Only the first 128 bytes may run in the current tick.
        let mut batch = b"v 2\n45\n135\nu\n".to_vec();
        batch.resize(128, b'\n');
        batch.extend(b"v 50\n90\nu\n");
        socket.write_all(&batch).await?;
        assert_eq!(socket.read_u32_le().await?, 8);
        assert_eq!(socket.read_u32_le().await?, 0);
        let before = socket.read_f64_le().await?;
        assert!(before >= 20.0);
        assert_eq!(socket.read_u32_le().await?, 5);
        assert_eq!(socket.read_u32_le().await?, 0);
        assert_eq!(socket.read_f64_le().await?, 135.0);
        assert_eq!(socket.read_f64_le().await?, 2.0);

        assert_eq!(socket.read_u32_le().await?, 8);
        assert_eq!(socket.read_u32_le().await?, 0);
        let after = socket.read_f64_le().await?;
        assert!(after < 50.0);

        // A paid shot may launch when velocity changes even without a new aim.
        socket.write_all(b"v 3\n").await?;
        assert_eq!(socket.read_u32_le().await?, 5);
        assert_eq!(socket.read_u32_le().await?, 0);
        assert_eq!(socket.read_f64_le().await?, 90.0);
        assert_eq!(socket.read_f64_le().await?, 3.0);
        Ok::<(), io::Error>(())
    })
    .await
    .unwrap()
    .unwrap();
    task.abort();
}

#[tokio::test]
async fn v9_can_launch_a_probe_from_rest_without_spending_energy() {
    // Gravitoast sends this launch to observe the local gravity field.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(server::run(
        listener,
        Spectators::new(false),
        NonZeroU16::new(30).unwrap(),
        7,
    ));
    timeout(Duration::from_secs(3), async {
        let mut socket = TcpStream::connect(address).await?;
        prompt(&mut socket).await?;
        socket.write_all(b"b 9\n").await?;
        assert_eq!(socket.read_u32_le().await?, 1);
        assert_eq!(socket.read_u32_le().await?, 0);
        planets(&mut socket).await?;
        positions(&mut socket, 1).await?;

        socket.write_all(b"v 0\n0\nu\n").await?;
        assert_eq!(socket.read_u32_le().await?, 8);
        assert_eq!(socket.read_u32_le().await?, 0);
        let before = socket.read_f64_le().await?;
        assert_eq!(socket.read_u32_le().await?, 5);
        assert_eq!(socket.read_u32_le().await?, 0);
        assert_eq!(socket.read_f64_le().await?, 0.0);
        assert_eq!(socket.read_f64_le().await?, 0.0);

        socket.write_all(b"u\n").await?;
        assert_eq!(socket.read_u32_le().await?, 8);
        assert_eq!(socket.read_u32_le().await?, 0);
        assert!(socket.read_f64_le().await? >= before);
        Ok::<(), io::Error>(())
    })
    .await
    .unwrap()
    .unwrap();
    task.abort();
}

#[tokio::test]
async fn a_round_without_an_end_card_replays_its_last_playing_tick() {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use http_body_util::BodyExt;
    use std::io::Read;
    use tower::ServiceExt;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let spectators = Spectators::new(false);
    let watch = spectators.router();
    let task = tokio::spawn(server::run(listener, spectators, NonZeroU16::MIN, 0));

    let replay = timeout(Duration::from_secs(3), async {
        loop {
            let response = watch
                .clone()
                .oneshot(
                    Request::get("/watch/replay/latest")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            if response.status() == StatusCode::OK {
                break response;
            }
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    task.abort();

    let bytes = replay.into_body().collect().await.unwrap().to_bytes();
    let mut ndjson = String::new();
    flate2::read::GzDecoder::new(bytes.as_ref())
        .read_to_string(&mut ndjson)
        .unwrap();
    let frame: serde_json::Value = serde_json::from_str(ndjson.lines().last().unwrap()).unwrap();
    assert_eq!(frame["round"], 1);
    assert_eq!(frame["tick"], 60);
    assert_eq!(frame["scene"]["full"]["end_card"], true);
    assert_eq!(frame["scene"]["full"]["ticks_remaining"], 0);
}

#[tokio::test]
async fn each_bot_on_the_same_ip_has_its_own_input_budget() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(server::run(
        listener,
        Spectators::new(false),
        NonZeroU16::new(30).unwrap(),
        0,
    ));
    timeout(Duration::from_secs(3), async {
        let mut first = TcpStream::connect(address).await?;
        prompt(&mut first).await?;
        let mut second = TcpStream::connect(address).await?;
        prompt(&mut second).await?;
        let mut burst = vec![b'\n'; 598];
        burst.extend(b"g\n");
        first.write_all(&burst).await?;
        assert_eq!(
            first.read(&mut [0; 1]).await?,
            0,
            "over-budget bot stayed connected"
        );
        let mut batch = vec![b'\n'; 508];
        batch.extend(b"b 9\n");
        second.write_all(&batch).await?;
        assert_eq!(second.read_u32_le().await?, 1);
        assert_eq!(second.read_u32_le().await?, 1);
        planets(&mut second).await?;
        assert_eq!(second.read_u32_le().await?, 3);
        assert_eq!(second.read_u32_le().await?, 1);
        Ok::<(), io::Error>(())
    })
    .await
    .unwrap()
    .unwrap();
    task.abort();
}

#[tokio::test]
async fn tournament_holds_roster_until_ready_and_never_sends_planets() {
    timeout(Duration::from_secs(4), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(server::tournament(
            listener,
            2,
            NonZeroU16::new(1).unwrap(),
            9123,
        ));
        let mut a = TcpStream::connect(addr).await.unwrap();
        let mut b = TcpStream::connect(addr).await.unwrap();
        prompt(&mut a).await.unwrap();
        prompt(&mut b).await.unwrap();
        a.write_all(b"b 9\n").await.unwrap();
        assert_eq!(a.read_u32_le().await.unwrap(), 1);
        assert_eq!(a.read_u32_le().await.unwrap(), 0);
        assert!(
            timeout(Duration::from_millis(100), a.read_u8())
                .await
                .is_err()
        );
        b.write_all(b"b 9\n").await.unwrap();
        assert_eq!(b.read_u32_le().await.unwrap(), 1);
        assert_eq!(b.read_u32_le().await.unwrap(), 1);
        let roster = positions(&mut a, 2).await.unwrap();
        assert_eq!(roster, positions(&mut b, 2).await.unwrap());
        let result = task.await.unwrap().unwrap();
        assert_eq!(result["ticks"], 60);
        assert_eq!(result["seed"], 9123);
        assert_eq!(result["wells"].as_array().unwrap().len(), 24);
        assert_eq!(result["players"].as_array().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn disconnected_tournament_bot_invalidates_the_match() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(server::tournament(
        listener,
        2,
        NonZeroU16::new(1).unwrap(),
        9123,
    ));
    let a = TcpStream::connect(addr).await.unwrap();
    let _b = TcpStream::connect(addr).await.unwrap();
    drop(a);
    assert!(
        timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
}
