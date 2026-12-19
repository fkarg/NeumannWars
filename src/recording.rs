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
    wells: Vec<Well>,
    roster: Vec<Roster>,
    players: Vec<Stats>,
    flights: Vec<Flight>,
}

#[derive(Default, Serialize, Deserialize)]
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
    pub fn new(round: u64, wells: &[Well]) -> Self {
        Self {
            game: Game {
                version: 1,
                checksum: 0,
                round,
                ticks: 0,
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

    pub fn sample(&mut self, tick: u64, players: &BTreeMap<u32, Player>) {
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
        let stats = &mut self.game.players[self.sessions[id].unwrap()];
        if let Some(i) = prev {
            let old = &mut self.game.flights[i];
            if old.hide == 0 {
                old.hide = tick;
            }
            if old.end == 0 {
                old.end = tick;
                old.outcome = Outcome::Replaced;
                if !old.debris {
                    stats.overwritten += 1;
                }
            }
        }
        let speed = if debris { DEBRIS_SPEED } else { p.speed };
        if !debris {
            stats.shots += 1;
            stats.energy_spent += speed;
        }
        self.game.flights.push(Flight {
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
            let delta = distance(prev, point);
            f.distance += delta;
            self.game.players[self.sessions[owner].unwrap()].distance += delta;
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
            let stats = &mut self.game.players[self.sessions[owner].unwrap()];
            if victim as usize == owner {
                stats.self_hits += 1;
                stats.self_hits_tick = tick;
            } else if f.debris {
                stats.debris_kills += 1;
            } else {
                stats.hits += 1;
                if f.distance > stats.longest_hit {
                    stats.longest_hit = f.distance;
                    stats.longest_hit_tick = tick;
                }
            }
        }
    }

    pub fn hit(&mut self, tick: u64, owner: u32, victim: u32, points: u32, reward: f64) {
        self.game.players[self.sessions[victim as usize].unwrap()].deaths += 1;
        if owner != victim {
            let p = &mut self.game.players[self.sessions[owner as usize].unwrap()];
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
                if !f.debris {
                    self.game.players[self.sessions[id as usize].unwrap()].disconnected += 1;
                }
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
                if !f.debris {
                    self.game.players[self.sessions[f.owner as usize].unwrap()].unfinished += 1;
                }
            }
            if f.hide == 0 {
                f.hide = ticks + 1;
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
        serde_json::json!({"round":self.round,"ticks":self.ticks,"players":self.players})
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
