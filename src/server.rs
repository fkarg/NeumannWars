use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    num::NonZeroU16,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::{Instant, sleep, sleep_until, timeout},
};

use crate::{
    arena::{Arena, CAPACITY, Update},
    bot_protocol::{Command, Event, parse},
    round_clock::TICKS_PER_SECOND,
    spectator::Spectators,
};

const TICK_PERIOD: Duration = Duration::from_micros(1_000_000 / TICKS_PER_SECOND as u64);
const MAX_CATCH_UP_TICKS: u32 = 5;

const OUTPUT_LIMIT: usize = 256;
const MAX_READ_BYTES: usize = 128;
const MAX_INPUTS_PER_TICK: usize = 256;
const MAX_LINE_BYTES: usize = 126;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const REMOTE_BURST: usize = 512;
const REMOTE_TICKS_PER_BYTE: u64 = 3;
const WELCOME: &[u8] = b"\r\nNeumannWars. Use b 8 or b 9 for bot mode.\r\n> ";

struct TickSchedule {
    next: Instant,
}

impl TickSchedule {
    fn new(start: Instant) -> Self {
        Self { next: start }
    }

    fn take_due(&mut self, now: Instant) -> u32 {
        if now < self.next {
            return 0;
        }
        let late_ticks = (now - self.next).as_micros() / TICK_PERIOD.as_micros();
        if late_ticks >= u128::from(MAX_CATCH_UP_TICKS) {
            self.next = now + TICK_PERIOD;
            return 1;
        }
        let due = late_ticks as u32 + 1;
        self.next += TICK_PERIOD * due;
        due
    }
}

struct RemoteBudget {
    available: usize,
    last_refill: u64,
}

impl RemoteBudget {
    fn new(network_tick: u64) -> Self {
        Self {
            available: REMOTE_BURST,
            last_refill: network_tick / REMOTE_TICKS_PER_BYTE,
        }
    }

    fn charge(&mut self, network_tick: u64, bytes: usize) -> bool {
        let refill = network_tick / REMOTE_TICKS_PER_BYTE;
        let granted = (refill - self.last_refill).min(REMOTE_BURST as u64) as usize;
        self.last_refill = refill;
        self.available = (self.available + granted).min(REMOTE_BURST);
        let Some(remaining) = self.available.checked_sub(bytes) else {
            return false;
        };
        self.available = remaining;
        true
    }
}

enum Input {
    Lines(u32, u64, Vec<Vec<u8>>),
    Closed(u32, u64),
}

struct Link {
    generation: u64,
    version: u32,
    output: mpsc::Sender<Vec<u8>>,
    failed: bool,
}

impl Link {
    fn send(&mut self, data: Vec<u8>) {
        if self.output.try_send(data).is_err() {
            self.failed = true;
        }
    }

    fn event(&mut self, event: &Event<'_>) {
        if self.version != 0
            && let Some(data) = event.encode(self.version)
        {
            self.send(data);
        }
    }
}

/// Run one arena until the listener fails or the caller shuts this task down.
pub async fn run(
    listener: TcpListener,
    spectators: Spectators,
    play_seconds: NonZeroU16,
    end_card_seconds: u16,
) -> io::Result<()> {
    let mut arena = Arena::new(play_seconds, end_card_seconds);
    let mut links = BTreeMap::<u32, Link>::new();
    let (send, mut input) = mpsc::channel(256);
    let mut generation = 0;
    let network_ticks = Arc::new(AtomicU64::new(0));
    let mut ticks = TickSchedule::new(Instant::now());
    let publisher = spectators.publisher()?;
    publisher.capture(&arena, false);

    loop {
        tokio::select! {
            _ = sleep_until(ticks.next) => {
                for _ in 0..ticks.take_due(Instant::now()) {
                    // Count ticks the server actually runs, across all rounds.
                    network_ticks.fetch_add(1, Ordering::Relaxed);
                    // Finish each read together. At most one bounded batch crosses the limit.
                    let mut remaining = MAX_INPUTS_PER_TICK;
                    while remaining > 0 {
                        let Ok(message) = input.try_recv() else { break };
                        let (id, received_generation, count) = match &message {
                            Input::Lines(id, generation, lines) => (*id, *generation, lines.len()),
                            Input::Closed(id, generation) => (*id, *generation, 1),
                        };
                        remaining = remaining.saturating_sub(count);
                        if !links.get(&id).is_some_and(|link| link.generation == received_generation && !link.failed) {
                            continue;
                        }
                        match message {
                            Input::Closed(..) => leave(&mut arena, &mut links, id),
                            Input::Lines(_, _, lines) => {
                                for line in lines {
                                    process_line(&mut arena, &mut links, id, &line);
                                    if !links.get(&id).is_some_and(|link| !link.failed) {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    let failed: Vec<_> = links.iter().filter_map(|(&id, link)| link.failed.then_some(id)).collect();
                    for id in failed {
                        leave(&mut arena, &mut links, id);
                    }
                    let updates = arena.step_with_round_end(|arena| publisher.capture(arena, true));
                    for update in updates {
                        broadcast_update(&arena, &mut links, update);
                    }
                    if arena.tick.is_multiple_of(6) {
                        publisher.capture(&arena, false);
                    }
                }
            }
            accepted = listener.accept() => {
                let (socket, peer) = accepted?;
                let Some(id) = (0..CAPACITY).find(|id| !links.contains_key(id)) else { continue };
                generation += 1;
                arena.add_player(id);
                let position = arena.player(id).unwrap().position;
                broadcast(&mut links, &Event::Position(id, position));
                let (tx, rx) = mpsc::channel(OUTPUT_LIMIT);
                links.insert(id, Link { generation, version: 0, output: tx, failed: false });
                let send = send.clone();
                let network_ticks = Arc::clone(&network_ticks);
                tokio::spawn(async move {
                    let remote_ticks = (!is_local_peer(peer.ip())).then_some(network_ticks.as_ref());
                    let _ = connection(socket, id, generation, remote_ticks, &send, rx).await;
                    let _ = send.send(Input::Closed(id, generation)).await;
                });
            }
        }
    }
}

fn is_local_peer(ip: IpAddr) -> bool {
    matches!(
        ip.to_canonical(),
        IpAddr::V4(Ipv4Addr::LOCALHOST) | IpAddr::V6(Ipv6Addr::LOCALHOST)
    )
}

fn broadcast_update(arena: &Arena, links: &mut BTreeMap<u32, Link>, update: Update) {
    match update {
        Update::Launched {
            player,
            angle,
            speed,
        } => {
            broadcast(links, &Event::Launch(player, angle, speed));
        }
        Update::Finished(trace) => {
            broadcast(
                links,
                &Event::Trace(trace.owner, trace.angle, trace.speed, &trace.points),
            );
        }
        Update::Repositioned { player, position } => {
            broadcast(links, &Event::Position(player, position));
        }
        Update::NewRound => {
            for player in arena.players() {
                broadcast(links, &Event::Position(player.id, player.position));
            }
        }
    }
}

fn broadcast(links: &mut BTreeMap<u32, Link>, event: &Event<'_>) {
    for link in links.values_mut() {
        link.event(event);
    }
}

fn leave(arena: &mut Arena, links: &mut BTreeMap<u32, Link>, id: u32) {
    links.remove(&id);
    arena.remove_player(id);
    broadcast(links, &Event::Leave(id));
}

fn process_line(arena: &mut Arena, links: &mut BTreeMap<u32, Link>, id: u32, line: &[u8]) {
    let link = links.get_mut(&id).unwrap();
    match parse(line) {
        Some(Command::Name(name)) => arena.player(id).unwrap().name = name.to_owned(),
        Some(Command::BotMode(version)) => {
            link.version = if link.version == 0 { version } else { 0 };
            link.event(&Event::Mode(id));
            link.event(&Event::Identity(id));
            for player in arena.players() {
                link.event(&Event::Position(player.id, player.position));
            }
        }
        Some(Command::Velocity(speed)) => arena.player(id).unwrap().speed = speed.clamp(1.0, 50.0),
        Some(Command::Aim(angle)) => {
            let angle = if link.version == 0 {
                90.0 - angle
            } else {
                angle
            };
            let angle = if angle > -720.0 && angle < 720.0 {
                angle
            } else {
                0.0
            };
            arena.queue_aim(id, angle);
        }
        Some(Command::Energy) => {
            let energy = arena.player(id).unwrap().energy;
            if link.version == 0 {
                link.send(format!("{energy:.0}\r\n").into_bytes());
            } else {
                link.event(&Event::Energy(id, energy));
            }
        }
        Some(Command::Clear) => arena.clear_traces(id),
        Some(Command::Quit) => {
            leave(arena, links, id);
            return;
        }
        None => {}
    }
    let link = links.get_mut(&id).unwrap();
    if link.version == 0 {
        link.send(b"> ".to_vec());
    }
}

async fn connection(
    mut socket: TcpStream,
    id: u32,
    generation: u64,
    remote_ticks: Option<&AtomicU64>,
    tx: &mpsc::Sender<Input>,
    mut rx: mpsc::Receiver<Vec<u8>>,
) -> io::Result<()> {
    socket.set_nodelay(true)?;
    let (mut reader, mut writer) = socket.split();
    timeout(WRITE_TIMEOUT, writer.write_all(WELCOME)).await??;
    let mut input = [0; MAX_READ_BYTES];
    let mut line = Vec::new();
    let mut remote =
        remote_ticks.map(|ticks| (ticks, RemoteBudget::new(ticks.load(Ordering::Relaxed))));
    let deadline = sleep(STARTUP_TIMEOUT);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => return Ok(()),
            read = reader.read(&mut input) => {
                let count = read?;
                if count == 0 { return Ok(()) }
                if let Some((ticks, budget)) = &mut remote
                    && !budget.charge(ticks.load(Ordering::Relaxed), count)
                {
                    return Ok(());
                }
                match submit_read(&input[..count], &mut line, id, generation, tx) {
                    Some(true) => deadline.as_mut().reset(Instant::now() + IDLE_TIMEOUT),
                    Some(false) => {}
                    None => return Ok(()),
                }
            }
            outgoing = rx.recv() => {
                let Some(data) = outgoing else { return Ok(()) };
                timeout(WRITE_TIMEOUT, writer.write_all(&data)).await??;
            }
        }
    }
}

fn submit_read(
    bytes: &[u8],
    line: &mut Vec<u8>,
    id: u32,
    generation: u64,
    tx: &mpsc::Sender<Input>,
) -> Option<bool> {
    let mut lines = Vec::new();
    let mut recognized = false;
    for &byte in bytes {
        match byte {
            b'\r' | b'\n' if line.is_empty() => {}
            b'\r' | b'\n' => {
                recognized = recognized || parse(line).is_some();
                lines.push(std::mem::take(line));
            }
            // Legacy clients retain a printable prefix of each line.
            b' '..=b'~' if line.len() < MAX_LINE_BYTES => line.push(byte),
            _ => {}
        }
    }
    if !lines.is_empty() {
        tx.try_send(Input::Lines(id, generation, lines)).ok()?;
    }
    Some(recognized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_read_submits_complete_lines_together_and_leaves_partial_input_buffered() {
        // The arena can tick between queue entries. A launch and energy poll
        // read together must reach it before that tick can execute the launch.
        let (input, mut commands) = mpsc::channel(1);
        let mut partial = Vec::new();
        assert_eq!(
            submit_read(b"v 18\r\n30\nu\nn bot", &mut partial, 1, 2, &input),
            Some(true),
            "all complete lines from one read must fit in one queue entry"
        );
        assert_eq!(partial, b"n bot");
        assert!(matches!(
            commands.try_recv(),
            Ok(Input::Lines(1, 2, lines)) if lines == [b"v 18".to_vec(), b"30".to_vec(), b"u".to_vec()]
        ));
        assert_eq!(submit_read(b"\r\n", &mut partial, 1, 2, &input), Some(true));
        assert!(matches!(
            commands.try_recv(),
            Ok(Input::Lines(1, 2, lines)) if lines == [b"n bot".to_vec()]
        ));
        assert!(partial.is_empty());
    }

    #[test]
    fn only_legacy_localhost_addresses_are_unmetered() {
        for (address, local) in [
            ("127.0.0.1", true),
            ("::ffff:127.0.0.1", true),
            ("::1", true),
            ("127.0.0.2", false),
            ("::ffff:127.0.0.2", false),
            ("192.0.2.1", false),
            ("2001:db8::1", false),
        ] {
            assert_eq!(is_local_peer(address.parse().unwrap()), local, "{address}");
        }
    }

    #[test]
    fn short_stalls_catch_up_without_moving_the_next_deadline() {
        let start = Instant::now();
        let mut schedule = TickSchedule::new(start);
        assert_eq!(schedule.take_due(start), 1);
        let after_stall = start + TICK_PERIOD * 5 + Duration::from_millis(2);
        assert_eq!(schedule.take_due(after_stall), 5);
        assert_eq!(schedule.next, start + TICK_PERIOD * 6);
        assert_eq!(schedule.take_due(after_stall), 0);
    }

    #[test]
    fn a_backlog_longer_than_five_ticks_resets_the_deadline() {
        let start = Instant::now();
        let mut schedule = TickSchedule::new(start);
        assert_eq!(schedule.take_due(start), 1);

        let after_stall = start + TICK_PERIOD * 6 + Duration::from_millis(2);
        assert_eq!(schedule.take_due(after_stall), 1);
        assert_eq!(schedule.next, after_stall + TICK_PERIOD);
        assert_eq!(schedule.take_due(after_stall), 0);
        assert_eq!(schedule.take_due(after_stall + TICK_PERIOD), 1);
    }

    #[test]
    fn remote_budget_refills_on_every_third_shared_tick_up_to_a_burst() {
        let mut budget = RemoteBudget::new(1);
        assert!(budget.charge(1, 512));
        assert!(!budget.charge(2, 1));
        assert!(budget.charge(3, 1));
        assert!(!budget.charge(5, 1));
        assert!(budget.charge(6, 1));
        assert!(budget.charge(3_000, 512));
        assert!(!budget.charge(3_000, 1));
    }

    #[tokio::test]
    async fn remote_socket_replenishes_its_byte_budget_from_network_ticks() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listener.accept().await.unwrap();

        let ticks = Arc::new(AtomicU64::new(0));
        let network_ticks = Arc::clone(&ticks);
        let (input, mut commands) = mpsc::channel(4);
        let (_output, output) = mpsc::channel(4);
        let worker = tokio::spawn(async move {
            connection(server, 0, 0, Some(&network_ticks), &input, output).await
        });

        timeout(Duration::from_secs(2), async {
            let mut welcome = vec![0; WELCOME.len()];
            client.read_exact(&mut welcome).await.unwrap();
            let mut burst = vec![b'\n'; 510];
            burst.extend_from_slice(b"u\n");
            client.write_all(&burst).await.unwrap();
            assert!(matches!(commands.recv().await, Some(Input::Lines(0, 0, lines)) if lines == [b"u".to_vec()]));

            // Refill a complete burst using tick progress, without 25 seconds of waiting.
            ticks.store(512 * 3, Ordering::Relaxed);
            client.write_all(&burst).await.unwrap();
            assert!(matches!(commands.recv().await, Some(Input::Lines(0, 0, lines)) if lines == [b"u".to_vec()]));
        })
        .await
        .unwrap();
        worker.abort();
    }
    #[tokio::test]
    async fn a_hit_writes_the_finished_trace_before_the_targets_new_position() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listener.accept().await.unwrap();

        let (input, _commands) = mpsc::channel(4);
        let (output, outgoing) = mpsc::channel(4);
        let worker =
            tokio::spawn(async move { connection(server, 0, 0, None, &input, outgoing).await });
        let mut links = BTreeMap::from([(
            0,
            Link {
                generation: 0,
                version: 9,
                output,
                failed: false,
            },
        )]);
        let mut arena = Arena::new(NonZeroU16::MIN, 7);
        arena.add_player(0);
        arena.add_player(1);
        let shooter = arena.player(0).unwrap();
        shooter.position = [100.0, 100.0];
        shooter.energy = 60.0;
        shooter.speed = 50.0;
        arena.player(1).unwrap().position = [120.0, 100.0];
        arena.queue_aim(0, 0.0);

        for update in arena.step() {
            broadcast_update(&arena, &mut links, update);
        }
        let moved_to = arena.player(1).unwrap().position;

        timeout(Duration::from_secs(2), async {
            let mut welcome = vec![0; WELCOME.len()];
            client.read_exact(&mut welcome).await.unwrap();
            assert_eq!(client.read_u32_le().await.unwrap(), 5);
            assert_eq!(client.read_u32_le().await.unwrap(), 0);
            assert_eq!(client.read_f64_le().await.unwrap(), 0.0);
            assert_eq!(client.read_f64_le().await.unwrap(), 50.0);
            assert_eq!(client.read_u32_le().await.unwrap(), 6);
            assert_eq!(client.read_u32_le().await.unwrap(), 0);
            assert_eq!(client.read_f64_le().await.unwrap(), 0.0);
            assert_eq!(client.read_f64_le().await.unwrap(), 50.0);
            assert_eq!(client.read_u32_le().await.unwrap(), 2);
            assert_eq!(client.read_f32_le().await.unwrap(), 100.0);
            assert_eq!(client.read_f32_le().await.unwrap(), 100.0);
            let x = client.read_f32_le().await.unwrap();
            let y = client.read_f32_le().await.unwrap();
            assert!((f64::from(x) - 120.0).hypot(f64::from(y) - 100.0) <= 4.0);
            assert_eq!(client.read_u32_le().await.unwrap(), 3);
            assert_eq!(client.read_u32_le().await.unwrap(), 1);
            assert_eq!(
                [
                    client.read_f32_le().await.unwrap(),
                    client.read_f32_le().await.unwrap()
                ],
                moved_to
            );
            assert_ne!(moved_to, [120.0, 100.0]);
        })
        .await
        .unwrap();
        worker.abort();
    }
}
