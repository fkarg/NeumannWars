//! One entry per flight in launch order. Ticks are one-based, as in live frames.
use crate::{
    arena::{CAPACITY, DEBRIS_SPEED, Player, SHOT_SLOTS, SIZE},
    layout::distance,
    trajectory::{Motion, SUBSTEPS_PER_TICK, Well},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io};

#[derive(Serialize, Deserialize)]
pub(crate) struct Game {
    version: u8,
    checksum: u64,
    round: u64,
    ticks: u64,
    // Legacy archives predate the visibility and format split.
    #[serde(default)]
    duration_ticks: u32,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    map_visible: Option<bool>,
    wells: Vec<Well>,
    roster: Vec<Roster>,
    players: Vec<Stats>,
    flights: Vec<Flight>,
}

#[derive(Default, Serialize, Deserialize)]
struct Accuracy {
    shots: u32,
    hits: u32,
}

#[derive(Default, Serialize, Deserialize)]
struct Opponent {
    session: usize,
    kills: u32,
    deaths: u32,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Stats {
    id: u32,
    name: String,
    playing_ticks: u64,
    points: u32,
    kills: u32,
    deaths: u32,
    shots: u32,
    hits: u32,
    debris_kills: u32,
    self_hits: u32,
    energy_spent: f64,
    energy_earned: f64,
    distance: f64,
    longest_hit: f64,
    longest_hit_tick: u64,
    points_tick: u64,
    kills_tick: u64,
    self_hits_tick: u64,
    overwritten: u32,
    unfinished: u32,
    disconnected: u32,
    quarters: [Accuracy; 4],
    by_speed: [Accuracy; 3],
    by_distance: [Accuracy; 3],
    mean_life_ticks: Option<f64>,
    median_life_ticks: Option<f64>,
    first_kill_ticks: Option<u64>,
    first_kill_tick: u64,
    revenge_ticks: Option<u64>,
    revenge_tick: u64,
    kill_streak: u32,
    kill_streak_tick: u64,
    energy_wasted: f64,
    pacifist_energy: f64,
    pacifist_energy_tick: u64,
    planet_hits: u32,
    planet_hits_tick: u64,
    escapes: u32,
    limits: u32,
    shot_self_hits: u32,
    posthumous_kills: u32,
    posthumous_kills_tick: u64,
    longest_miss: f64,
    longest_miss_tick: u64,
    opponents: Vec<Opponent>,
    #[serde(skip)]
    streak: u32,
    #[serde(skip)]
    last_killer: Option<usize>,
    #[serde(skip)]
    last_death: u64,
    #[serde(skip)]
    lives: Vec<u64>,
}

impl Stats {
    fn opponent(&mut self, session: usize) -> &mut Opponent {
        // Session indices survive a slot being reassigned after a disconnect.
        match self.opponents.binary_search_by_key(&session, |o| o.session) {
            Ok(i) => &mut self.opponents[i],
            Err(i) => {
                self.opponents.insert(
                    i,
                    Opponent {
                        session,
                        ..Opponent::default()
                    },
                );
                &mut self.opponents[i]
            }
        }
    }

    fn count_shot(&mut self, f: &Flight, duration: u32) {
        let quarter = ((f.start - 1) * 4 / u64::from(duration)) as usize;
        let speed = [10., 20.].partition_point(|&n| n <= f.speed);
        let length = [500., 1500.].partition_point(|&n| n <= f.distance);
        for bucket in [
            &mut self.quarters[quarter],
            &mut self.by_speed[speed],
            &mut self.by_distance[length],
        ] {
            bucket.shots += 1;
            if matches!(f.outcome, Outcome::Hit(victim) if victim != f.owner) {
                bucket.hits += 1;
            }
        }
        match f.outcome {
            Outcome::RoundEnd => self.unfinished += 1,
            Outcome::Left => self.disconnected += 1,
            Outcome::Replaced => self.overwritten += 1,
            Outcome::Hit(victim) if victim == f.owner => self.shot_self_hits += 1,
            Outcome::Hit(_) => {
                self.hits += 1;
                if f.distance > self.longest_hit {
                    self.longest_hit = f.distance;
                    self.longest_hit_tick = f.end;
                }
            }
            Outcome::Planet => {
                self.planet_hits += 1;
                // Flight order reflects launches, not impacts.
                self.planet_hits_tick = self.planet_hits_tick.max(f.end);
            }
            Outcome::Escape => self.escapes += 1,
            Outcome::Limit => self.limits += 1,
        }
        if matches!(
            f.outcome,
            Outcome::Planet | Outcome::Escape | Outcome::Limit
        ) && f.distance > self.longest_miss
        {
            self.longest_miss = f.distance;
            self.longest_miss_tick = f.end;
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Roster {
    tick: u64,
    players: Vec<Seat>,
}
#[derive(Serialize, Deserialize)]
struct Seat {
    id: u32,
    name: String,
    position: [f64; 2],
    score: u32,
}

#[derive(Serialize, Deserialize)]
struct Flight {
    #[serde(skip)]
    session: usize,
    owner: u32,
    slot: usize,
    start: u64,
    end: u64,
    hide: u64,
    origin: [f64; 2],
    angle: f64,
    speed: f64,
    debris: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    inherited: Option<[f64; 2]>,
    // Substeps before the first tick sample, then 25 per playing tick.
    first: u8,
    steps: u32,
    outcome: Outcome,
    #[serde(skip)]
    checksum: u64,
    #[serde(skip)]
    distance: f64,
}
#[derive(Serialize, Deserialize, PartialEq, Clone, Copy)]
pub(crate) enum Outcome {
    RoundEnd,
    Replaced,
    Left,
    Limit,
    Planet,
    Escape,
    Hit(u32),
}

type Slots<T> = [[T; SHOT_SLOTS]; CAPACITY as usize];
pub(crate) struct Recorder {
    game: Game,
    current: Slots<Option<usize>>,
    sessions: [Option<usize>; CAPACITY as usize],
}

impl Recorder {
    pub fn new(
        round: u64,
        wells: &[Well],
        duration_ticks: u32,
        format: &str,
        map_visible: bool,
    ) -> Self {
        Self {
            game: Game {
                version: 1,
                checksum: 0,
                round,
                ticks: 0,
                duration_ticks,
                format: Some(format.into()),
                map_visible: Some(map_visible),
                wells: wells.to_vec(),
                roster: vec![],
                players: vec![],
                flights: vec![],
            },
            current: [[None; SHOT_SLOTS]; CAPACITY as usize],
            sessions: [None; CAPACITY as usize],
        }
    }

    pub fn begin_tick(&mut self, players: &BTreeMap<u32, Player>) {
        for (&id, p) in players {
            let i = *self.sessions[id as usize].get_or_insert_with(|| {
                self.game.players.push(Stats {
                    id,
                    ..Stats::default()
                });
                self.game.players.len() - 1
            });
            let stats = &mut self.game.players[i];
            stats.playing_ticks += 1;
            // Freeze the session identity on first launch or death.
            if stats.shots == 0 && stats.deaths == 0 && stats.name != p.name {
                stats.name.clone_from(&p.name);
            }
        }
    }

    pub fn waste(&mut self, id: u32, energy: f64) {
        self.game.players[self.sessions[id as usize].unwrap()].energy_wasted += energy;
    }

    pub fn sample(&mut self, tick: u64, players: &BTreeMap<u32, Player>) {
        if tick > 0 {
            for (&id, player) in players {
                let stats = &mut self.game.players[self.sessions[id as usize].unwrap()];
                if stats.shots == 0 && player.energy > stats.pacifist_energy {
                    stats.pacifist_energy = player.energy;
                    stats.pacifist_energy_tick = tick;
                }
            }
        }
        if self.game.roster.last().is_some_and(|last| {
            last.players.len() == players.len()
                && last.players.iter().zip(players.values()).all(|(s, p)| {
                    s.id == p.id
                        && s.name == p.name
                        && s.position == p.position
                        && s.score == p.score
                })
        }) {
            return;
        }
        self.game.roster.push(Roster {
            tick,
            players: players
                .values()
                .map(|p| Seat {
                    id: p.id,
                    name: p.name.clone(),
                    position: p.position,
                    score: p.score,
                })
                .collect(),
        });
    }

    pub fn launch(
        &mut self,
        tick: u64,
        p: &Player,
        origin: [f64; 2],
        angle: f64,
        debris: bool,
        acc: [f64; 2],
    ) {
        let id = p.id as usize;
        let slot = p.current_slot;
        let prev = self.current[id][slot].replace(self.game.flights.len());
        let session = self.sessions[id].unwrap();
        let stats = &mut self.game.players[session];
        if let Some(i) = prev {
            let old = &mut self.game.flights[i];
            if old.hide == 0 {
                old.hide = tick;
            }
            if old.end == 0 {
                old.end = tick;
                old.outcome = Outcome::Replaced;
            }
        }
        let speed = if debris { DEBRIS_SPEED } else { p.speed };
        if !debris {
            stats.pacifist_energy = 0.;
            stats.pacifist_energy_tick = 0;
            stats.shots += 1;
            stats.energy_spent += speed;
        }
        self.game.flights.push(Flight {
            session,
            owner: p.id,
            slot,
            start: tick,
            end: 0,
            hide: 0,
            origin,
            angle,
            speed,
            debris,
            inherited: (debris && prev.is_none()).then_some(acc),
            first: 0,
            steps: 0,
            outcome: Outcome::RoundEnd,
            checksum: 0,
            distance: 0.,
        });
    }

    pub fn advance(
        &mut self,
        tick: u64,
        owner: usize,
        slot: usize,
        prev: [f64; 2],
        point: [f64; 2],
    ) {
        let f = &mut self.game.flights[self.current[owner][slot].unwrap()];
        f.checksum = sample_checksum(f.checksum, point);
        f.steps += 1;
        if f.start == tick {
            f.first += 1;
        }
        if !f.debris {
            f.distance += distance(prev, point);
        }
    }

    pub fn terminate(
        &mut self,
        tick: u64,
        owner: usize,
        slot: usize,
        outcome: Outcome,
        stale: bool,
    ) {
        let f = &mut self.game.flights[self.current[owner][slot].unwrap()];
        f.end = tick;
        f.outcome = outcome;
        if stale {
            f.hide = tick;
        }
        if let Outcome::Hit(victim) = outcome {
            let stats = &mut self.game.players[f.session];
            if victim as usize == owner {
                stats.self_hits += 1;
                stats.self_hits_tick = tick;
            } else if f.debris {
                stats.debris_kills += 1;
            } else if stale {
                stats.posthumous_kills += 1;
                stats.posthumous_kills_tick = tick;
            }
        }
    }

    pub fn hit(&mut self, tick: u64, owner: u32, victim: u32, points: u32, reward: f64) {
        let killer = self.sessions[owner as usize].unwrap();
        let target = self.sessions[victim as usize].unwrap();
        let lost = &mut self.game.players[target];
        lost.deaths += 1;
        lost.lives.push(lost.playing_ticks - lost.last_death);
        lost.last_death = lost.playing_ticks;
        lost.last_killer = (killer != target).then_some(killer);
        lost.streak = 0;
        if owner != victim {
            lost.opponent(killer).deaths += 1;
            let p = &mut self.game.players[killer];
            p.opponent(target).kills += 1;
            if p.kills == 0 {
                p.first_kill_ticks = Some(p.playing_ticks);
                p.first_kill_tick = tick;
            }
            if p.last_killer == Some(target) {
                let elapsed = p.playing_ticks - p.last_death;
                if p.revenge_ticks.is_none_or(|best| elapsed < best) {
                    p.revenge_ticks = Some(elapsed);
                    p.revenge_tick = tick;
                }
                p.last_killer = None;
            }
            p.streak += 1;
            if p.streak > p.kill_streak {
                p.kill_streak = p.streak;
                p.kill_streak_tick = tick;
            }
            p.points += points;
            p.kills += 1;
            p.energy_earned += reward;
            p.points_tick = tick;
            p.kills_tick = tick;
        }
    }

    pub fn clear(&mut self, id: u32, tick: u64, leaving: bool) {
        for &idx in self.current[id as usize].iter().flatten() {
            let f = &mut self.game.flights[idx];
            if leaving && f.end == 0 {
                f.end = tick;
                f.outcome = Outcome::Left;
            }
            if f.end != 0 && f.hide == 0 {
                f.hide = tick;
            }
        }
        if leaving {
            self.sessions[id as usize] = None;
        }
    }

    pub fn finish(mut self, ticks: u64) -> Option<Game> {
        if self.game.flights.is_empty() {
            return None;
        }
        self.game.ticks = ticks;
        for f in &mut self.game.flights {
            self.game.checksum = self.game.checksum.rotate_left(7) ^ f.checksum;
            if f.end == 0 {
                f.end = ticks + 1;
            }
            if !f.debris {
                let stats = &mut self.game.players[f.session];
                stats.distance += f.distance;
                stats.count_shot(f, self.game.duration_ticks);
            }
            if f.hide == 0 {
                f.hide = ticks + 1;
            }
        }
        // Only lives ending in death have a known lifetime.
        for p in &mut self.game.players {
            let n = p.lives.len();
            if n > 0 {
                p.lives.sort_unstable();
                p.mean_life_ticks = Some(p.last_death as f64 / n as f64);
                p.median_life_ticks = Some((p.lives[(n - 1) / 2] + p.lives[n / 2]) as f64 / 2.);
                p.lives = Vec::new();
            }
        }
        Some(self.game)
    }
}

#[derive(Serialize)]
pub(crate) struct Playback<'a> {
    round: u64,
    ticks: u64,
    size: [f32; 2],
    wells: &'a [Well],
    roster: &'a [Roster],
    pub flights: Vec<Path>,
}
#[derive(Serialize)]
pub(crate) struct Path {
    pub owner: u32,
    pub slot: usize,
    angle: f64,
    speed: f64,
    distance: f64,
    start: u64,
    end: u64,
    hide: u64,
    debris: bool,
    outcome: Outcome,
    pub points: Vec<[f32; 2]>,
}

// Fold each flight independently so live interleaving and sequential playback agree.
fn sample_checksum(previous: u64, [x, y]: [f64; 2]) -> u64 {
    previous.rotate_left(13).wrapping_add(x.to_bits()) ^ y.to_bits().rotate_left(29)
}

impl Game {
    pub fn summary(&self) -> serde_json::Value {
        serde_json::json!({
            "round": self.round, "ticks": self.ticks, "players": self.players,
            "duration_ticks": self.duration_ticks,
            "format": self.format.as_deref().unwrap_or("arena"),
            "map_visible": self.map_visible.unwrap_or(true)
        })
    }
    pub fn pack(&self) -> io::Result<Vec<u8>> {
        let mut writer = zstd::Encoder::new(Vec::new(), 3)?;
        serde_json::to_writer(&mut writer, self)?;
        writer.finish()
    }
    pub fn unpack(data: &[u8]) -> io::Result<Self> {
        let game: Self = serde_json::from_slice(&zstd::decode_all(data)?)?;
        if game.version != 1 {
            return Err(io::Error::other("unsupported recording version"));
        }
        Ok(game)
    }
    pub fn render(&self) -> io::Result<Playback<'_>> {
        let mut acceleration: Slots<[f64; 2]> = [[[0.; 2]; SHOT_SLOTS]; CAPACITY as usize];
        let mut checksum = 0u64;
        let mut flights = Vec::with_capacity(self.flights.len());
        for f in &self.flights {
            let acc = &mut acceleration[f.owner as usize][f.slot];
            let mut m = Motion::launch(f.origin, f.angle, f.speed, &self.wells);
            if f.debris {
                m.acceleration = f.inherited.unwrap_or(*acc);
            }
            let mut points = vec![f.origin.map(|x| x as f32)];
            let mut length = 0.;
            let mut flight_checksum = 0;
            let mut steps = 0;
            // A slot already visited when debris spawns samples its origin twice.
            if f.first == 0 && f.start < f.hide {
                points.push(points[0]);
            }
            while steps < f.steps {
                let count = if steps == 0 && f.first > 0 {
                    u32::from(f.first)
                } else {
                    SUBSTEPS_PER_TICK as u32
                };
                for _ in 0..count.min(f.steps - steps) {
                    let prev = m.position();
                    let point = m.advance(&self.wells);
                    length += distance(prev, point);
                    flight_checksum = sample_checksum(flight_checksum, point);
                    steps += 1;
                }
                points.push(m.position().map(|x| x as f32));
            }
            // Replacement can happen after movement but before the tick sample.
            if f.outcome == Outcome::Replaced {
                points.truncate((f.hide - f.start + 1) as usize);
            }
            if f.outcome == Outcome::Limit {
                points.push(*points.last().unwrap());
            }
            checksum = checksum.rotate_left(7) ^ flight_checksum;
            *acc = m.acceleration;
            flights.push(Path {
                owner: f.owner,
                slot: f.slot,
                angle: f.angle,
                speed: f.speed,
                distance: length,
                start: f.start,
                end: f.end,
                hide: f.hide,
                debris: f.debris,
                outcome: f.outcome,
                points,
            });
        }
        if checksum != self.checksum {
            return Err(io::Error::other(
                "reconstructed motion differs from recorded game",
            ));
        }
        Ok(Playback {
            round: self.round,
            ticks: self.ticks,
            size: SIZE,
            wells: &self.wells,
            roster: &self.roster,
            flights,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arena::Arena;
    use serde_json::json;
    use std::num::NonZeroU16;

    #[test]
    fn accuracy_uses_launch_time_and_full_flight_distance_even_after_disconnect() {
        let mut a = Arena::tournament(NonZeroU16::MIN, 17);
        a.add_player(0);
        a.add_player(1);
        let mut players: BTreeMap<_, _> = a.players().map(|p| (p.id, p.clone())).collect();
        let mut r = Recorder::new(1, &[], 60, "arena", false);
        for t in 1..=49 {
            if t == 20 {
                r.clear(0, t, true);
            }
            r.begin_tick(&players);
            if let Some((speed, slot, length)) = match t {
                15 => Some((10., 1, 500.)),
                16 => Some((9.99, 2, 499.)),
                18 => Some((20., 3, 1500.)),
                19 => Some((19.99, 4, 0.)),
                31 => Some((0., 5, 10.)),
                46 => Some((5., 6, 0.)),
                47 => Some((10., 7, 75.)),
                _ => None,
            } {
                let p = players.get_mut(&0).unwrap();
                p.current_slot = slot;
                p.speed = speed;
                r.launch(t, p, [0.; 2], 0., false, [0.; 2]);
                r.advance(t, 0, slot, [0.; 2], [length, 0.]);
            }
            match t {
                16 => {
                    r.terminate(t, 0, 1, Outcome::Hit(1), false);
                    r.hit(t, 0, 1, 1, 1.);
                    r.terminate(t, 0, 2, Outcome::Planet, false);
                }
                18 => r.terminate(t, 0, 3, Outcome::Escape, false),
                31 => r.terminate(t, 0, 5, Outcome::Limit, false),
                47 => r.terminate(t, 0, 7, Outcome::Hit(0), false),
                _ => (),
            }
        }
        let summary = r.finish(49).unwrap().summary();
        let p = &summary["players"][0];
        let hit = json!({"shots":1,"hits":1});
        let empty = json!({"shots":0,"hits":0});
        let miss = json!({"shots":1,"hits":0});
        assert_eq!(p["quarters"], json!([hit,{"shots":3,"hits":0},empty,empty]));
        assert_eq!(p["by_speed"], json!([miss,{"shots":2,"hits":1},miss]));
        assert_eq!(p["by_distance"], json!([{"shots":2,"hits":0},hit,miss]));
        assert_eq!(p["longest_miss"], 1500.);
        assert_eq!(p["longest_miss_tick"], 18);
        assert_eq!(p["planet_hits"], 1);
        assert_eq!(p["escapes"], 1);
        assert_eq!(p["disconnected"], 1);
        let next = &summary["players"][2];
        assert_eq!(
            next["quarters"],
            json!([empty, empty, miss, {"shots":2,"hits":0}])
        );
        assert_eq!(next["shot_self_hits"], 1);
        assert_eq!(next["limits"], 1);
        assert_eq!(next["unfinished"], 1);
    }

    #[test]
    fn combat_tracks_completed_lives_and_opponents_by_session() {
        let mut a = Arena::tournament(NonZeroU16::MIN, 17);
        a.add_player(0);
        a.add_player(1);
        let players: BTreeMap<_, _> = a.players().map(|p| (p.id, p.clone())).collect();
        let mut r = Recorder::new(1, &[], 60, "arena", false);
        for t in 1..=20 {
            if t == 12 {
                r.clear(1, t, true);
            }
            r.begin_tick(&players);
            match t {
                1 => r.launch(t, &players[&0], [0.; 2], 0., false, [0.; 2]),
                2 | 9 => r.hit(t, 1, 0, 1, 1.),
                5 => {
                    r.terminate(t, 0, 0, Outcome::Hit(1), true);
                    r.hit(t, 0, 1, 1, 1.);
                }
                6 | 10 | 12 => r.hit(t, 0, 1, 1, 1.),
                _ => (),
            }
        }
        let summary = r.finish(20).unwrap().summary();
        let p = &summary["players"][0];
        assert_eq!(p["mean_life_ticks"], 4.5);
        assert_eq!(p["median_life_ticks"], 4.5);
        assert_eq!(p["first_kill_ticks"], 5);
        assert_eq!(p["kill_streak"], 2);
        assert_eq!(p["kill_streak_tick"], 6);
        assert_eq!(p["posthumous_kills"], 1);
        assert_eq!(p["revenge_ticks"], 1);
        assert_eq!(p["revenge_tick"], 10);
        let other = &summary["players"][1];
        assert_eq!(other["median_life_ticks"], 4.);
        assert_eq!(other["mean_life_ticks"], json!(10. / 3.));
        assert_eq!(
            p["opponents"],
            json!([{"session":1,"kills":3,"deaths":2},{"session":2,"kills":1,"deaths":0}])
        );
        assert_eq!(
            summary["players"][2]["first_kill_ticks"],
            serde_json::Value::Null
        );
    }
}
