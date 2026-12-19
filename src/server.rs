use std::{collections::BTreeMap, io, num::NonZeroU16, time::Duration};

use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream, tcp::OwnedReadHalf},
    sync::mpsc,
    time::{Instant, sleep_until, timeout},
};

use crate::{
    arena::{Arena, CAPACITY, Update},
    bot_protocol::{Command, Event, parse},
    round_clock::{Phase, TICKS_PER_SECOND},
    spectator::Spectators,
};

const TICK_PERIOD: Duration = Duration::from_micros(1_000_000 / TICKS_PER_SECOND as u64);
const MAX_CATCH_UP_TICKS: u32 = 5;

const OUTPUT_LIMIT: usize = 256;
const MAX_READ_BYTES: usize = 128;
const MAX_LINE_BYTES: usize = 126;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const IDLE_TICKS: u32 = 300 * TICKS_PER_SECOND;
const INPUT_BURST: usize = 512;
const TICKS_PER_BYTE: u64 = 3;
const WELCOME: &[u8] = b"\r\nVonNeumannWars. Use b 8 or b 9 for bot mode.\r\n> ";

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

struct InputBudget {
    available: usize,
    last_refill: u64,
}

impl InputBudget {
    fn new(network_tick: u64) -> Self {
        Self {
            available: INPUT_BURST,
            last_refill: network_tick / TICKS_PER_BYTE,
        }
    }

    fn charge(&mut self, network_tick: u64, bytes: usize) -> bool {
        let refill = network_tick / TICKS_PER_BYTE;
        let granted = (refill - self.last_refill).min(INPUT_BURST as u64) as usize;
        self.last_refill = refill;
        self.available = (self.available + granted).min(INPUT_BURST);
        let Some(remaining) = self.available.checked_sub(bytes) else {
            return false;
        };
        self.available = remaining;
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum MapVisibility {
    #[default]
    Blind,
    EndCard,
    Training,
}

struct Link {
    reader: OwnedReadHalf,
    partial: Vec<u8>,
    budget: InputBudget,
    version: u32,
    echo: bool,
    idle_ticks: u32,
    output: mpsc::Sender<Vec<u8>>,
    failed: bool,
    tournament: bool,
    visibility: MapVisibility,
}

impl Link {
    fn new(socket: TcpStream, budget: InputBudget) -> io::Result<Self> {
        socket.set_nodelay(true)?;
        let (reader, mut writer) = socket.into_split();
        let (output, mut outgoing) = mpsc::channel::<Vec<u8>>(OUTPUT_LIMIT);
        tokio::spawn(async move {
            while let Some(data) = outgoing.recv().await {
                if !matches!(
                    timeout(WRITE_TIMEOUT, writer.write_all(&data)).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        });
        let mut link = Self {
            reader,
            partial: Vec::new(),
            budget,
            version: 0,
            echo: false,
            idle_ticks: 0,
            output,
            failed: false,
            tournament: false,
            visibility: MapVisibility::Blind,
        };
        link.send(WELCOME.to_vec());
        Ok(link)
    }

    fn read_tick(&mut self, tick: u64, playing: bool) -> Vec<Vec<u8>> {
        if self.failed || self.output.is_closed() {
            self.failed = true;
            return Vec::new();
        }
        let mut bytes = [0; MAX_READ_BYTES];
        let count = match self.reader.try_read(&mut bytes) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if playing {
                    self.idle_ticks += 1;
                    self.failed = self.idle_ticks >= IDLE_TICKS;
                }
                return Vec::new();
            }
            Ok(0) | Err(_) => {
                self.failed = true;
                return Vec::new();
            }
            Ok(count) => count,
        };
        if !self.budget.charge(tick, count) {
            self.failed = true;
            return Vec::new();
        }
        self.idle_ticks = 0;
        parse_read(&bytes[..count], &mut self.partial)
    }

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
    run_until(
        listener,
        spectators,
        play_seconds,
        end_card_seconds,
        MapVisibility::Blind,
        std::future::pending(),
    )
    .await
}

/// Stop admitting players on shutdown, finish the playing phase, then flush history.
pub async fn run_until(
    listener: TcpListener,
    spectators: Spectators,
    play_seconds: NonZeroU16,
    end_card_seconds: u16,
    visibility: MapVisibility,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    if spectators.full_live() && visibility != MapVisibility::Training {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "blind play requires bot-only live viewing",
        ));
    }
    tokio::pin!(shutdown);
    let mut listener = Some(listener);
    let mut arena = Arena::new(play_seconds, end_card_seconds);
    let mut links = BTreeMap::<u32, Link>::new();
    let mut network_tick = 0;
    let mut ticks = TickSchedule::new(Instant::now());
    let activity = spectators.activity.clone();
    let history = spectators.history_writer()?;
    let publisher = spectators.publisher()?;
    arena.start_recording("arena", visibility == MapVisibility::Training);
    publisher.capture(&arena);
    activity.lock().unwrap().ready = true;

    'serve: loop {
        tokio::select! {
            _ = &mut shutdown, if listener.is_some() => {
                activity.lock().unwrap().ready = false;
                listener.take();
                if links.is_empty() || arena.clock.phase() == Phase::EndCard {
                    break;
                }
            }
            _ = sleep_until(ticks.next), if !links.is_empty() => {
                for _ in 0..ticks.take_due(Instant::now()) {
                    network_tick += 1;
                    let playing = arena.clock.phase() == Phase::Playing;
                    read_commands(&mut arena, &mut links, network_tick, playing);
                    let finish = |arena: &mut Arena| {
                        if let Some(game) = arena.recording.take().and_then(|r| r.finish(arena.tick)) {
                            history.enqueue(game);
                        }
                    };
                    let updates = arena.step_with_round_end(finish);
                    // A final empty sample records disconnects before parking. Do not
                    // carry the old map or an unfinished end card into the next session.
                    if links.is_empty() && arena.tick != 0 {
                        finish(&mut arena);
                        arena.reset_empty_round();
                    }
                    if listener.is_none() && arena.tick == 0 {
                        break 'serve;
                    }
                    if arena.tick == 0 {
                        arena.start_recording("arena", visibility == MapVisibility::Training);
                    }
                    for update in updates {
                        broadcast_update(&arena, &mut links, update);
                    }
                    if playing && arena.clock.phase() == Phase::EndCard && visibility == MapVisibility::EndCard {
                        broadcast(&mut links, &Event::Planets(arena.wells()));
                    }
                    if listener.is_none() && arena.clock.phase() == Phase::EndCard {
                        break 'serve;
                    }
                    if arena.tick.is_multiple_of(6) {
                        publisher.capture(&arena);
                    }
                    if links.is_empty() {
                        break;
                    }
                }
            }
            accepted = async { listener.as_ref().unwrap().accept().await }, if listener.is_some() => {
                let (socket, _) = accepted?;
                let Some(id) = (0..CAPACITY).find(|id| !links.contains_key(id)) else { continue };
                let budget = InputBudget::new(network_tick);
                let Ok(mut link) = Link::new(socket, budget) else { continue };
                link.visibility = visibility;
                if links.is_empty() {
                    ticks = TickSchedule::new(Instant::now());
                }
                arena.add_player(id);
                let position = arena.player(id).unwrap().position.map(|x| x as f32);
                broadcast(&mut links, &Event::Position(id, position));
                links.insert(id, link);
            }
        }
        let mut a = activity.lock().unwrap();
        a.connections = links.len();
        a.playing = !links.is_empty() && arena.clock.phase() == Phase::Playing;
    }
    drop(links);
    {
        let mut a = activity.lock().unwrap();
        a.connections = 0;
        a.playing = false;
    }
    history.drain().await
}

fn read_commands(
    arena: &mut Arena,
    links: &mut BTreeMap<u32, Link>,
    network_tick: u64,
    playing: bool,
) {
    // One bounded, nonblocking read per slot. A second batch
    // must not replace the first aim before this step fires it.
    for id in 0..CAPACITY {
        let Some(link) = links.get_mut(&id) else {
            continue;
        };
        let lines = link.read_tick(network_tick, playing);
        if link.failed {
            leave(arena, links, id);
            continue;
        }
        for line in lines {
            process_line(arena, links, id, &line);
            let Some(link) = links.get(&id) else { break };
            if link.failed {
                leave(arena, links, id);
                break;
            }
        }
    }
}

/// Run a fixed roster on loopback. Seat order follows connection order.
/// Simulation time stays frozen until every connection has entered bot mode.
pub async fn tournament(
    listener: TcpListener,
    count: u32,
    seconds: NonZeroU16,
    seed: u64,
) -> io::Result<serde_json::Value> {
    use serde_json::json;
    let mut arena = Arena::tournament(seconds, seed);
    let mut links = BTreeMap::new();
    for id in 0..count {
        let (socket, _) = timeout(Duration::from_secs(30), listener.accept()).await??;
        let mut link = Link::new(socket, InputBudget::new(0))?;
        link.tournament = true;
        links.insert(id, link);
        arena.add_player(id);
        println!("SEAT {id}");
    }
    drop(listener);
    let spawns: Vec<_> = arena.players().map(|p| p.position).collect();
    let mut ticks = TickSchedule::new(Instant::now());
    let mut network_tick = 0;
    let mut started = None;
    loop {
        sleep_until(ticks.next).await;
        for _ in 0..ticks.take_due(Instant::now()) {
            network_tick += 1;
            read_commands(&mut arena, &mut links, network_tick, started.is_some());
            if links.len() != count as usize {
                return Err(io::Error::other("entrant disconnected"));
            }
            if links.values().any(|l| l.version == 0) {
                if started.is_some() || network_tick > 30 * TICKS_PER_SECOND as u64 {
                    return Err(io::Error::other("entrant outside bot mode"));
                }
                continue;
            }
            // Release the roster to all bots together so the first connection
            // cannot aim while a slower entrant is still negotiating.
            if started.is_none() {
                for player in arena.players() {
                    broadcast(
                        &mut links,
                        &Event::Position(player.id, player.position.map(|x| x as f32)),
                    );
                }
                arena.start_recording("tournament", false);
                started = Some(Instant::now());
                continue;
            }
            let start = started.unwrap();
            let mut result = None;
            let updates = arena.step_with_round_end(|a| {
                let players: Vec<_> = a
                    .players()
                    .map(|p| json!({"slot":p.id,"name":p.name,"points":p.score,"deaths":p.deaths}))
                    .collect();
                let summary = a
                    .recording
                    .take()
                    .and_then(|r| r.finish(a.tick))
                    .map(|game| game.summary());
                result = Some(
                    json!({"summary":summary,"seed":seed, "seconds":seconds, "ticks":a.tick,
                    "wall_ms":start.elapsed().as_millis(), "spawns":spawns,
                    "players":players,"hits":a.hits,"wells":a.wells()}),
                );
            });
            if let Some(result) = result {
                return Ok(result);
            }
            for update in updates {
                broadcast_update(&arena, &mut links, update);
            }
        }
    }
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
                broadcast(
                    links,
                    &Event::Position(player.id, player.position.map(|x| x as f32)),
                );
                // Rollover interleaves each slot's own planet frame with the roster.
                let link = links.get_mut(&player.id).unwrap();
                if link.visibility == MapVisibility::Training {
                    link.event(&Event::Planets(arena.wells()));
                }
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
    if link.echo {
        let mut echoed = line.to_vec();
        echoed.extend(b"\r\n");
        link.send(echoed);
    }
    match parse(line) {
        Some(Command::Echo) => link.echo = !link.echo,
        Some(Command::Color) => {
            // Legacy slot colors returned by g, independent of the spectator theme.
            const COLORS: [[u8; 3]; CAPACITY as usize] = [
                [255, 51, 51],
                [255, 255, 51],
                [51, 255, 51],
                [51, 255, 255],
                [51, 51, 255],
                [255, 51, 255],
                [255, 153, 51],
                [153, 255, 51],
                [51, 255, 153],
                [51, 153, 255],
                [153, 51, 255],
                [255, 51, 153],
            ];
            let [r, g, b] = COLORS[id as usize];
            link.send(format!("{r:3} {g:3} {b:3}\n").into_bytes());
        }
        Some(Command::Name(name)) => arena.player(id).unwrap().name = name.to_owned(),
        Some(Command::BotMode(version)) => {
            link.version = if link.version == 0 { version } else { 0 };
            link.event(&Event::Mode(id));
            link.event(&Event::Identity(id));
            if link.tournament {
                return;
            }
            if link.visibility == MapVisibility::Training
                || (link.visibility == MapVisibility::EndCard
                    && arena.clock.phase() == Phase::EndCard)
            {
                link.event(&Event::Planets(arena.wells()));
            }
            for player in arena.players() {
                link.event(&Event::Position(
                    player.id,
                    player.position.map(|x| x as f32),
                ));
            }
        }
        Some(Command::Velocity(speed)) => arena.player(id).unwrap().speed = speed.clamp(0.0, 50.0),
        Some(Command::Aim(angle)) => {
            let angle = if link.version == 0 {
                90.0 - angle
            } else {
                angle
            };
            arena.queue_aim(id, angle);
        }
        Some(Command::Energy) => {
            let energy = arena.player(id).unwrap().energy;
            if link.version == 0 {
                link.send(format!("{:4}\n", energy as u32).into_bytes());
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

fn parse_read(bytes: &[u8], line: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    for &byte in bytes {
        match byte {
            b'\r' | b'\n' if line.is_empty() => {}
            b'\r' | b'\n' => {
                lines.push(std::mem::take(line));
            }
            // Legacy clients retain a printable prefix of each line.
            b' '..=b'~' if line.len() < MAX_LINE_BYTES => line.push(byte),
            _ => {}
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[test]
    fn one_read_submits_complete_lines_together_and_leaves_partial_input_buffered() {
        // A launch and energy poll read together must both reach the
        // arena before that tick can execute the launch.
        let mut partial = Vec::new();
        assert_eq!(
            parse_read(b"v 18\r\n30\nu\nn bot", &mut partial),
            [b"v 18".to_vec(), b"30".to_vec(), b"u".to_vec()]
        );
        assert_eq!(partial, b"n bot");
        assert_eq!(parse_read(b"\r\n", &mut partial), [b"n bot".to_vec()]);
        assert!(partial.is_empty());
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
    fn input_budget_refills_on_every_third_shared_tick_up_to_a_burst() {
        let mut budget = InputBudget::new(1);
        assert!(budget.charge(1, 512));
        assert!(!budget.charge(2, 1));
        assert!(budget.charge(3, 1));
        assert!(!budget.charge(5, 1));
        assert!(budget.charge(6, 1));
        assert!(budget.charge(3_000, 512));
        assert!(!budget.charge(3_000, 1));
    }

    #[tokio::test]
    async fn socket_replenishes_its_byte_budget_from_network_ticks() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listener.accept().await.unwrap();

        let mut link = Link::new(server, InputBudget::new(0)).unwrap();
        timeout(Duration::from_secs(2), async {
            let mut welcome = vec![0; WELCOME.len()];
            client.read_exact(&mut welcome).await.unwrap();
            let mut burst = vec![b'\n'; 510];
            burst.extend_from_slice(b"u\n");
            // Refill a complete burst using tick progress, without 25 seconds of waiting.
            for tick in [0, 512 * 3] {
                client.write_all(&burst).await.unwrap();
                loop {
                    link.reader.readable().await.unwrap();
                    let lines = link.read_tick(tick, true);
                    assert!(!link.failed);
                    if !lines.is_empty() {
                        assert_eq!(lines, [b"u".to_vec()]);
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn idle_limit_counts_playing_ticks_since_the_last_received_byte() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listener.accept().await.unwrap();
        let mut link = Link::new(server, InputBudget::new(0)).unwrap();

        link.idle_ticks = IDLE_TICKS - 1;
        client.write_all(b"v").await.unwrap();
        // Confirm the partial command has arrived before testing the last
        // tick. A readiness notification alone can still yield WouldBlock.
        let mut pending = [0; 1];
        timeout(Duration::from_secs(2), link.reader.peek(&mut pending))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&pending, b"v");
        assert!(link.read_tick(18_000, true).is_empty());
        assert_eq!(
            link.idle_ticks, 0,
            "an incomplete command still counts as activity"
        );
        for tick in 18_001..36_000 {
            link.read_tick(tick, true);
        }
        link.read_tick(36_000, false);
        assert!(!link.failed, "idle timeout must pause during the end card");
        link.read_tick(36_001, true);
        assert!(
            link.failed,
            "idle timeout should fire on the last playing tick"
        );
    }

    #[tokio::test]
    async fn a_hit_writes_the_finished_trace_before_the_targets_new_position() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listener.accept().await.unwrap();

        let mut link = Link::new(server, InputBudget::new(0)).unwrap();
        link.version = 9;
        let mut links = BTreeMap::from([(0, link)]);
        let mut arena = Arena::new(NonZeroU16::MIN, 7);
        arena.add_player(0);
        arena.add_player(1);
        let shooter = arena.player(0).unwrap();
        // Keep this test lane clear of every randomized planet.
        shooter.position = [100.0, -100.0];
        shooter.energy = 60.0;
        shooter.speed = 50.0;
        arena.player(1).unwrap().position = [120.0, -100.0];
        arena.queue_aim(0, 0.0);

        for update in arena.step() {
            broadcast_update(&arena, &mut links, update);
        }
        let moved_to = arena.player(1).unwrap().position.map(|x| x as f32);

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
            assert_eq!(client.read_f32_le().await.unwrap(), -100.0);
            let x = client.read_f32_le().await.unwrap();
            let y = client.read_f32_le().await.unwrap();
            assert!((f64::from(x) - 120.0).hypot(f64::from(y) + 100.0) <= 4.0);
            for _ in 0..10 {
                assert_eq!(client.read_u32_le().await.unwrap(), 5);
                assert_eq!(client.read_u32_le().await.unwrap(), 1);
                assert!((0.0..=360.0).contains(&client.read_f64_le().await.unwrap()));
                assert_eq!(client.read_f64_le().await.unwrap(), 3.0);
            }
            assert_eq!(client.read_u32_le().await.unwrap(), 3);
            assert_eq!(client.read_u32_le().await.unwrap(), 1);
            assert_eq!(
                [
                    client.read_f32_le().await.unwrap(),
                    client.read_f32_le().await.unwrap()
                ],
                moved_to
            );
            assert_ne!(moved_to, [120.0, -100.0]);
        })
        .await
        .unwrap();
    }
}
