use std::{io, num::NonZeroU16, time::Duration};

use neumannwars::{server, spectator::Spectators};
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
        NonZeroU16::MIN,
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
        let before = positions(&mut v8, 1).await?;

        let mut v9 = TcpStream::connect(address).await?;
        prompt(&mut v9).await?;
        v9.write_all(b"b 9\nn Savo\nu\n").await?;
        assert_eq!(v9.read_u32_le().await?, 1);
        assert_eq!(v9.read_u32_le().await?, 1);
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
        let after = positions(&mut v9, 2).await?;
        assert_ne!(after[0], both[0]);
        assert_ne!(after[1], both[1]);
        Ok::<(), io::Error>(())
    })
    .await
    .unwrap()
    .unwrap();
    server.abort();
}

#[tokio::test]
async fn ipv4_loopback_is_unmetered_on_a_dual_stack_listener() {
    // Blank lines exceed the remote byte budget without enqueueing arena commands.
    let listener = TcpListener::bind("[::]:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let probe_client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    // Assert that this really tests the IPv4-mapped accept case.
    let probe = listener.accept().await.unwrap();
    assert!(matches!(probe.1.ip(), std::net::IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some()));
    drop((probe_client, probe));

    let task = tokio::spawn(server::run(
        listener,
        Spectators::new(false),
        NonZeroU16::new(30).unwrap(),
        7,
    ));
    timeout(Duration::from_secs(3), async {
        let mut socket = TcpStream::connect(("127.0.0.1", port)).await?;
        prompt(&mut socket).await?;
        socket.write_all(&[b'\n'; 1024]).await?;
        socket.write_all(b"b 9\n").await?;
        assert_eq!(socket.read_u32_le().await?, 1);
        assert_eq!(socket.read_u32_le().await?, 0);
        Ok::<(), io::Error>(())
    })
    .await
    .unwrap()
    .unwrap();
    task.abort();
}

#[tokio::test]
async fn a_legacy_name_line_keeps_the_session_open() {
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
        positions(&mut socket, 1).await?;

        socket.write_all(b"v 2\n45\n135\nu\n").await?;
        assert_eq!(socket.read_u32_le().await?, 8);
        assert_eq!(socket.read_u32_le().await?, 0);
        let before = socket.read_f64_le().await?;
        assert!(before >= 20.0);
        assert_eq!(socket.read_u32_le().await?, 5);
        assert_eq!(socket.read_u32_le().await?, 0);
        assert_eq!(socket.read_f64_le().await?, 135.0);
        assert_eq!(socket.read_f64_le().await?, 2.0);

        socket.write_all(b"v 50\n90\nu\n").await?;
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
