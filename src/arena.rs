use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroU16,
};

use serde::Serialize;

use crate::round_clock::{Phase, RoundClock, TICKS_PER_SECOND};

pub const SIZE: [f32; 2] = [1885.6, 1060.7];
pub const CAPACITY: u32 = 12;
const START_ENERGY: f64 = 20.0;
const ENERGY_REFILL_PER_TICK: f64 = 2.0 / TICKS_PER_SECOND as f64;
const ENERGY_CAP: f64 = 200.01;
const SHOT_SLOTS: usize = 16;
const MAX_PATH: usize = 2_000;
const FLIGHT_MARGIN: f32 = 500.0;
const MAX_VISIBLE_TRACES: usize = 36;
const WELL_RADIUS: f32 = 28.0;
const PROBE_RADIUS: f32 = 4.0;
const INNER_BERTH: f32 = 0.30;
const OUTER_BERTH: f32 = 0.40;

#[derive(Clone, Serialize)]
pub struct Player {
    pub id: u32,
    pub name: String,
    pub position: [f32; 2],
    pub score: u32,
    pub energy: f64,
    pub speed: f64,
    #[serde(skip)]
    pending_aim: Option<f64>,
    #[serde(skip)]
    next_shot_slot: usize,
}

#[derive(Clone, Serialize)]
pub struct Trace {
    pub owner: u32,
    pub angle: f64,
    pub speed: f64,
    pub points: Vec<[f32; 2]>,
}

struct Shot {
    trace: Trace,
    velocity: [f32; 2],
    slot: usize,
}

#[derive(Clone, Copy, Serialize)]
pub struct Well {
    pub position: [f32; 2],
    pub radius: f32,
}

pub enum Update {
    NewRound,
    Launched { player: u32, angle: f64, speed: f64 },
    Finished(Trace),
    Repositioned { player: u32, position: [f32; 2] },
}

pub struct Arena {
    pub clock: RoundClock,
    pub tick: u64,
    wells: [Well; 2],
    players: BTreeMap<u32, Player>,
    shots: Vec<Shot>,
    traces: VecDeque<Trace>,
}

impl Arena {
    pub fn new(play_seconds: NonZeroU16, end_card_seconds: u16) -> Self {
        Self {
            clock: RoundClock::new(play_seconds, end_card_seconds),
            tick: 0,
            wells: generate_wells(),
            players: BTreeMap::new(),
            shots: Vec::new(),
            traces: VecDeque::new(),
        }
    }

    pub fn players(&self) -> impl Iterator<Item = &Player> {
        self.players.values()
    }

    pub fn player(&mut self, id: u32) -> Option<&mut Player> {
        self.players.get_mut(&id)
    }

    pub fn add_player(&mut self, id: u32) {
        self.players.insert(
            id,
            Player {
                id,
                name: format!("Probe {id}"),
                position: berth(id, self.clock.round(), OUTER_BERTH),
                score: 0,
                energy: START_ENERGY,
                speed: 10.0,
                pending_aim: None,
                next_shot_slot: 0,
            },
        );
    }

    pub fn remove_player(&mut self, id: u32) {
        self.players.remove(&id);
        self.clear_traces(id);
        self.shots.retain(|shot| shot.trace.owner != id);
    }

    pub fn clear_traces(&mut self, id: u32) {
        self.traces.retain(|trace| trace.owner != id);
    }

    pub fn traces(&self) -> impl Iterator<Item = &Trace> {
        self.traces.iter()
    }

    pub fn in_flight(&self) -> impl Iterator<Item = &Trace> {
        self.shots.iter().map(|shot| &shot.trace)
    }

    pub fn wells(&self) -> [Well; 2] {
        self.wells
    }

    /// Hold the last requested aim until a playing tick can launch it.
    pub fn queue_aim(&mut self, id: u32, angle: f64) {
        if angle.is_finite()
            && let Some(player) = self.players.get_mut(&id)
        {
            player.pending_aim = Some(angle);
        }
    }

    fn fire(&mut self, id: u32, angle: f64) -> Option<f64> {
        let player = self.players.get_mut(&id)?;
        let speed = player.speed;
        if !(1.0..=50.0).contains(&speed) || player.energy < speed {
            return None;
        }
        let slot = player.next_shot_slot;
        player.next_shot_slot = (slot + 1) % SHOT_SLOTS;
        // A launch replaces the previous occupant without reporting a finished trace.
        self.shots
            .retain(|shot| shot.trace.owner != id || shot.slot != slot);
        let heading = angle.to_radians();
        player.energy -= speed;
        player.pending_aim = None;
        self.shots.push(Shot {
            slot,
            trace: Trace {
                owner: id,
                angle,
                speed,
                points: vec![player.position],
            },
            velocity: [
                (heading.cos() * speed) as f32,
                (-heading.sin() * speed) as f32,
            ],
        });
        Some(speed)
    }

    pub fn step(&mut self) -> Vec<Update> {
        self.step_with_round_end(|_| {})
    }

    pub(crate) fn step_with_round_end(&mut self, final_state: impl FnOnce(&Self)) -> Vec<Update> {
        let mut updates = Vec::new();
        let playing = self.clock.phase() == Phase::Playing;
        if playing {
            let pending: Vec<_> = self
                .players
                .values()
                .filter_map(|player| player.pending_aim.map(|angle| (player.id, angle)))
                .collect();
            for (player, angle) in pending {
                if let Some(speed) = self.fire(player, angle) {
                    updates.push(Update::Launched {
                        player,
                        angle,
                        speed,
                    });
                }
            }
        }

        // Launches spend the previous balance. Refilling happens before any hit resets.
        for player in self.players.values_mut() {
            player.energy = (player.energy + ENERGY_REFILL_PER_TICK).min(ENERGY_CAP);
        }

        if playing {
            let wells = self.wells();
            let round = self.clock.round();
            self.shots.retain_mut(|shot| {
                let owner = shot.trace.owner;
                let [x, y] = *shot.trace.points.last().unwrap();
                for well in wells {
                    let dx = well.position[0] - x;
                    let dy = well.position[1] - y;
                    let gravity = 22_000.0 / (dx * dx + dy * dy + 400.0).powf(1.5);
                    shot.velocity[0] += dx * gravity;
                    shot.velocity[1] += dy * gravity;
                }
                let next = [x + shot.velocity[0], y + shot.velocity[1]];
                let contacts = wells
                    .iter()
                    .map(|well| (well.position, well.radius, None))
                    .chain(
                        self.players
                            .values()
                            .filter(|target| target.id != owner)
                            .map(|target| (target.position, PROBE_RADIUS, Some(target.id))),
                    );
                let contact = contacts
                    .filter_map(|(center, radius, target)| {
                        contact_time([x, y], next, center, radius)
                            .map(|t| (t, center, radius, target))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                let end = contact.map_or(next, |(t, center, radius, _)| {
                    contact_point([x, y], next, center, radius, t)
                });
                shot.trace.points.push(end);
                if contact.is_none()
                    && shot.trace.points.len() < MAX_PATH
                    && (-FLIGHT_MARGIN..=SIZE[0] + FLIGHT_MARGIN).contains(&next[0])
                    && (-FLIGHT_MARGIN..=SIZE[1] + FLIGHT_MARGIN).contains(&next[1])
                {
                    return true;
                }

                let trace = Trace {
                    points: std::mem::take(&mut shot.trace.points),
                    ..shot.trace
                };
                if self.traces.len() == MAX_VISIBLE_TRACES {
                    self.traces.pop_front();
                }
                self.traces.push_back(trace.clone());
                updates.push(Update::Finished(trace));
                if let Some((_, _, _, Some(id))) = contact {
                    self.players.get_mut(&owner).unwrap().score += 1;
                    let target = self.players.get_mut(&id).unwrap();
                    let outer = berth(id, round, OUTER_BERTH);
                    target.position = if target.position == outer {
                        berth(id, round, INNER_BERTH)
                    } else {
                        outer
                    };
                    target.energy = START_ENERGY;
                    target.pending_aim = None;
                    updates.push(Update::Repositioned {
                        player: id,
                        position: target.position,
                    });
                }
                false
            });
        }

        self.tick += 1;
        if self.clock.phase() == Phase::Playing && self.clock.ticks_remaining() == 1 {
            final_state(self);
        }
        let round = self.clock.round();
        self.clock.step();
        if self.clock.round() != round {
            self.tick = 0;
            self.wells = generate_wells();
            self.shots.clear();
            self.traces.clear();
            for player in self.players.values_mut() {
                player.position = berth(player.id, self.clock.round(), OUTER_BERTH);
                player.score = 0;
                player.energy = START_ENERGY;
                player.pending_aim = None;
                player.next_shot_slot = 0;
            }
            updates.push(Update::NewRound);
        }
        updates
    }
}

fn generate_wells() -> [Well; 2] {
    let phase = rand::random_range(0.0..std::f32::consts::TAU);
    [phase, phase + std::f32::consts::PI].map(|phase| Well {
        position: [
            SIZE[0] * 0.5 + phase.cos() * 360.0,
            SIZE[1] * 0.5 + phase.sin() * 210.0,
        ],
        radius: WELL_RADIUS,
    })
}

/// Earliest intersection of a traveled segment with a circular target.
fn contact_time(start: [f32; 2], end: [f32; 2], center: [f32; 2], radius: f32) -> Option<f64> {
    let [sx, sy] = start.map(f64::from);
    let [ex, ey] = end.map(f64::from);
    let [cx, cy] = center.map(f64::from);
    let radius = f64::from(radius);
    let [dx, dy] = [ex - sx, ey - sy];
    let [x, y] = [sx - cx, sy - cy];
    let c = x * x + y * y - radius * radius;
    if c <= 0.0 {
        return Some(0.0);
    }
    let a = dx * dx + dy * dy;
    let b = x * dx + y * dy;
    let discriminant = b * b - a * c;
    if a == 0.0 || discriminant < 0.0 {
        return None;
    }
    let entry = (-b - discriminant.sqrt()) / a;
    (0.0..=1.0).contains(&entry).then_some(entry)
}

fn contact_point(
    start: [f32; 2],
    end: [f32; 2],
    center: [f32; 2],
    radius: f32,
    t: f64,
) -> [f32; 2] {
    let point = std::array::from_fn(|axis| {
        let start = f64::from(start[axis]);
        (start + (f64::from(end[axis]) - start) * t) as f32
    });
    let dx = f64::from(point[0]) - f64::from(center[0]);
    let dy = f64::from(point[1]) - f64::from(center[1]);
    if dx.hypot(dy) <= f64::from(radius) {
        return point;
    }

    // The binary protocol rounds coordinates to f32. When rounding puts the
    // contact outside the circle, use the adjacent representable position inward.
    std::array::from_fn(|axis| {
        if point[axis] < center[axis] {
            point[axis].next_up()
        } else if point[axis] > center[axis] {
            point[axis].next_down()
        } else {
            point[axis]
        }
    })
}

fn berth(id: u32, round: u64, radius: f32) -> [f32; 2] {
    let bearing = id as f32 / CAPACITY as f32 * std::f32::consts::TAU + round as f32 * 0.415;
    [
        SIZE[0] * (0.5 + radius * bearing.cos()),
        SIZE[1] * (0.5 + radius * bearing.sin()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_flight_records_the_full_legacy_trace_budget() {
        let mut arena = Arena::new(NonZeroU16::new(60).unwrap(), 7);
        arena.add_player(0);
        // Keep a shot in equilibrium between equal wells to exercise the trace limit.
        arena.wells = [800.0, 1000.0].map(|x| Well {
            position: [x, 500.0],
            radius: WELL_RADIUS,
        });
        arena.shots.push(Shot {
            slot: 0,
            trace: Trace {
                owner: 0,
                angle: 0.0,
                speed: 0.0,
                points: vec![[900.0, 500.0]],
            },
            velocity: [0.0, 0.0],
        });

        for tick in 1..1999 {
            assert!(arena.step().is_empty(), "flight ended early on tick {tick}");
        }
        let updates = arena.step();
        let [Update::Finished(trace)] = updates.as_slice() else {
            panic!("shot should finish on the 2,000th trace point");
        };
        assert_eq!(trace.points.len(), 2000);
        assert!(arena.in_flight().next().is_none());
    }

    #[test]
    fn rounded_wire_endpoint_stays_inside_the_hit_radius() {
        let start = [1180.0, 1000.1];
        let end = [1220.0, 1000.1];
        let center = [1200.0, 1000.0];
        let time = contact_time(start, end, center, 4.0).unwrap();
        let rounded = (1180.0 + 40.0 * time) as f32;
        let dy = f64::from(start[1]) - 1000.0;
        assert!((f64::from(rounded) - 1200.0).hypot(dy) > 4.0);

        let point = contact_point(start, end, center, 4.0, time);
        assert_eq!(point, [rounded.next_up(), start[1].next_down()]);
        assert!((f64::from(point[0]) - 1200.0).hypot(f64::from(point[1]) - 1000.0) <= 4.0);
    }

    #[test]
    fn round_end_captures_a_last_tick_hit_before_resetting_scores() {
        let mut arena = Arena::new(NonZeroU16::MIN, 0);
        arena.add_player(0);
        arena.add_player(1);
        let shooter = arena.player(0).unwrap();
        shooter.position = [100.0, 100.0];
        shooter.energy = 60.0;
        shooter.speed = 50.0;
        arena.player(1).unwrap().position = [120.0, 100.0];
        for _ in 0..59 {
            arena.step_with_round_end(|_| panic!("early final frame"));
        }
        arena.queue_aim(0, 0.0);
        let mut final_score = None;
        arena.step_with_round_end(|finished| {
            assert_eq!(finished.clock.round(), 1);
            assert_eq!(finished.tick, 60);
            assert_eq!(finished.traces().count(), 1);
            final_score = Some(finished.players().next().unwrap().score);
        });
        assert_eq!(final_score, Some(1));
        assert_eq!(arena.clock.round(), 2);
        assert_eq!(arena.tick, 0);
        assert_eq!(arena.players().next().unwrap().score, 0);
    }
}
