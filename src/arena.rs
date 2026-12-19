use rand::{Rng, SeedableRng, rngs::StdRng};
use std::{collections::BTreeMap, num::NonZeroU16};

use crate::recording::{Outcome, Recorder};
use serde::Serialize;

use crate::{
    layout::{self, Layout, distance},
    round_clock::{Phase, RoundClock, TICKS_PER_SECOND},
    trajectory::{Motion, SUBSTEPS_PER_TICK},
};

pub use crate::trajectory::Well;

pub const SIZE: [f32; 2] = [layout::SIZE[0] as f32, layout::SIZE[1] as f32];
pub const CAPACITY: u32 = 12;
const DEFAULT_LAUNCH_SPEED: f64 = 10.0;
pub(crate) const DEBRIS_SPEED: f64 = 3.0;
const START_ENERGY: f64 = 20.0;
const ENERGY_REFILL_PER_TICK: f64 = 2.0 / TICKS_PER_SECOND as f64;
const ENERGY_CAP: f64 = 200.01;
pub(crate) const SHOT_SLOTS: usize = 16;
const MAX_PATH: usize = 2_000;
const FLIGHT_MARGIN: f64 = 500.0;
const PROBE_RADIUS: f64 = 4.0;
const LAUNCH_CLEARANCE: f64 = 5.0;

#[derive(Clone, Serialize)]
pub struct Player {
    pub id: u32,
    pub name: String,
    pub position: [f64; 2],
    pub deaths: u32,
    pub bonus: bool,
    pub score: u32,
    pub energy: f64,
    pub speed: f64,
    #[serde(skip)]
    pending_aim: Option<f64>,
    #[serde(skip)]
    pub(crate) current_slot: usize,
}

#[derive(Clone, Serialize)]
pub struct Trace {
    pub owner: u32,
    pub angle: f64,
    pub speed: f64,
    pub points: Vec<[f32; 2]>,
}

#[derive(Default)]
struct Slot {
    active: Option<Shot>,
    completed: Option<Trace>,
    acceleration: [f64; 2],
}

struct Shot {
    trace: Trace,
    motion: Motion,
    cleared_launcher: bool,
    deaths_at_launch: u32,
}

impl Slot {
    fn finish(&mut self, shot: Shot, deaths: u32, updates: &mut Vec<Update>) {
        if shot.deaths_at_launch == deaths {
            self.completed = Some(shot.trace.clone());
        }
        updates.push(Update::Finished(shot.trace));
    }
}

pub enum Update {
    NewRound,
    Launched { player: u32, angle: f64, speed: f64 },
    Finished(Trace),
    Repositioned { player: u32, position: [f32; 2] },
}

#[derive(Serialize)]
pub(crate) struct Hit {
    pub step: u64,
    pub killer: u32,
    pub victim: u32,
    pub points: u32,
}

pub struct Arena {
    pub(crate) recording: Option<Recorder>,
    rng: StdRng,
    pub(crate) hits: Option<Vec<Hit>>,
    pub clock: RoundClock,
    pub tick: u64,
    layout: Layout,
    players: BTreeMap<u32, Player>,
    slots: Vec<[Slot; SHOT_SLOTS]>,
}

impl Arena {
    pub fn new(play_seconds: NonZeroU16, end_card_seconds: u16) -> Self {
        Self::with_rng(play_seconds, end_card_seconds, StdRng::from_os_rng())
    }

    pub(crate) fn tournament(play_seconds: NonZeroU16, seed: u64) -> Self {
        let mut arena = Self::with_rng(play_seconds, 0, StdRng::seed_from_u64(seed));
        arena.hits = Some(Vec::new());
        arena
    }

    fn with_rng(play_seconds: NonZeroU16, end_card_seconds: u16, mut rng: StdRng) -> Self {
        Self {
            clock: RoundClock::new(play_seconds, end_card_seconds),
            tick: 0,
            layout: Layout::new(&mut rng),
            rng,
            hits: None,
            recording: None,
            players: BTreeMap::new(),
            slots: (0..CAPACITY)
                .map(|_| std::array::from_fn(|_| Slot::default()))
                .collect(),
        }
    }

    pub(crate) fn start_recording(&mut self, format: &'static str, map_visible: bool) {
        let mut recording = Recorder::new(
            self.clock.round(),
            self.wells(),
            self.clock.ticks_remaining(),
            format,
            map_visible,
        );
        recording.sample(self.tick, &self.players);
        self.recording = Some(recording);
    }

    pub(crate) fn reset_empty_round(&mut self) {
        debug_assert!(self.players.is_empty());
        self.tick = 0;
        self.clock.next_round();
        self.layout = Layout::new(&mut self.rng);
    }

    pub fn players(&self) -> impl Iterator<Item = &Player> {
        self.players.values()
    }

    pub fn player(&mut self, id: u32) -> Option<&mut Player> {
        self.players.get_mut(&id)
    }

    pub fn add_player(&mut self, id: u32) {
        let position = spawn(&mut self.rng, &self.layout, &self.players, id);
        self.players.insert(
            id,
            Player {
                id,
                name: "Anonymous".into(),
                position,
                deaths: 0,
                bonus: false,
                score: 0,
                energy: START_ENERGY,
                speed: DEFAULT_LAUNCH_SPEED,
                pending_aim: None,
                current_slot: 0,
            },
        );
    }

    pub fn remove_player(&mut self, id: u32) {
        if let Some(r) = &mut self.recording {
            r.clear(id, self.tick + 1, true);
        }
        self.players.remove(&id);
        for slot in &mut self.slots[id as usize] {
            slot.active = None;
            slot.completed = None;
        }
    }

    pub fn clear_traces(&mut self, id: u32) {
        if let Some(r) = &mut self.recording {
            r.clear(id, self.tick + 1, false);
        }
        for slot in &mut self.slots[id as usize] {
            slot.completed = None;
        }
    }

    pub fn traces(&self) -> impl Iterator<Item = &Trace> {
        self.slots
            .iter()
            .flatten()
            .filter_map(|s| s.completed.as_ref())
    }

    pub fn in_flight(&self) -> impl Iterator<Item = &Trace> {
        self.slots
            .iter()
            .flatten()
            .filter_map(|s| s.active.as_ref().map(|shot| &shot.trace))
    }

    pub fn wells(&self) -> &[Well] {
        &self.layout.wells
    }

    /// Keep the last aim until the player has enough energy to launch.
    pub fn queue_aim(&mut self, id: u32, angle: f64) {
        if let Some(player) = self.players.get_mut(&id) {
            player.pending_aim = Some(if angle.abs() < 720.0 { angle } else { 0.0 });
        }
    }

    fn launch(
        &mut self,
        id: u32,
        angle: f64,
        debris_origin: Option<[f64; 2]>,
        updates: &mut Vec<Update>,
    ) {
        let player = self.players.get_mut(&id).unwrap();
        let (origin, speed) = if let Some(origin) = debris_origin {
            (origin, DEBRIS_SPEED)
        } else {
            if !(0.0..=50.0).contains(&player.speed) || player.energy < player.speed {
                return;
            }
            player.energy -= player.speed;
            player.pending_aim = None;
            (player.position, player.speed)
        };
        player.current_slot = (player.current_slot + 1) % SHOT_SLOTS;
        let slot = &mut self.slots[id as usize][player.current_slot];
        if let Some(r) = &mut self.recording {
            r.launch(
                self.tick + 1,
                player,
                origin,
                angle,
                debris_origin.is_some(),
                slot.acceleration,
            );
        }
        let mut motion = Motion::launch(origin, angle, speed, &self.layout.wells);
        if debris_origin.is_some() {
            // Debris reuses the slot's last acceleration. New slots start at zero.
            motion.acceleration = slot.acceleration;
        }
        slot.acceleration = motion.acceleration;
        slot.completed = None;
        slot.active = Some(Shot {
            trace: Trace {
                owner: id,
                angle,
                speed,
                points: vec![origin.map(|x| x as f32)],
            },
            motion,
            cleared_launcher: false,
            deaths_at_launch: player.deaths,
        });
        updates.push(Update::Launched {
            player: id,
            angle,
            speed,
        });
    }

    pub fn step(&mut self) -> Vec<Update> {
        self.step_with_round_end(|_| {})
    }

    pub(crate) fn step_with_round_end(
        &mut self,
        final_state: impl FnOnce(&mut Self),
    ) -> Vec<Update> {
        if let Some(r) = &mut self.recording {
            r.begin_tick(&self.players);
        }
        let mut updates = Vec::new();
        let pending: Vec<_> = self
            .players
            .values()
            .filter_map(|player| player.pending_aim.map(|angle| (player.id, angle)))
            .collect();
        for (player, angle) in pending {
            self.launch(player, angle, None, &mut updates);
        }

        // Launches spend the previous balance. Refilling happens before any hit resets.
        for player in self.players.values_mut() {
            let refilled = player.energy + ENERGY_REFILL_PER_TICK;
            player.energy = refilled.min(ENERGY_CAP);
            if refilled > ENERGY_CAP
                && let Some(r) = &mut self.recording
            {
                r.waste(player.id, refilled - ENERGY_CAP);
            }
        }

        if self.clock.phase() == Phase::Playing {
            self.simulate(&mut updates);
        }

        if (self.clock.ticks_remaining() - 1).is_multiple_of(64) {
            let best = self
                .players
                .values()
                .map(|p| (p.score, std::cmp::Reverse(p.deaths)))
                .max();
            for p in self.players.values_mut() {
                p.bonus = (p.score != 0 || p.deaths != 0)
                    && Some((p.score, std::cmp::Reverse(p.deaths))) == best;
            }
        }

        self.tick += 1;
        if let Some(r) = &mut self.recording {
            r.sample(self.tick, &self.players);
        }
        if self.clock.phase() == Phase::Playing && self.clock.ticks_remaining() == 1 {
            final_state(self);
        }
        let round = self.clock.round();
        self.clock.step();
        if self.clock.round() != round {
            self.tick = 0;
            self.layout = Layout::new(&mut self.rng);
            for id in self.players.keys().copied().collect::<Vec<_>>() {
                let name = std::mem::take(&mut self.players.get_mut(&id).unwrap().name);
                self.remove_player(id);
                self.add_player(id);
                self.players.get_mut(&id).unwrap().name = name;
            }
            updates.push(Update::NewRound);
        }
        updates
    }

    fn simulate(&mut self, updates: &mut Vec<Update>) {
        // A hit can populate later slots that still get their turn this tick.
        for owner in 0..self.slots.len() {
            for index in 0..SHOT_SLOTS {
                // A self-hit can replace even this slot. Its debris gets the
                // remaining substeps, while a dead slot stops immediately.
                for _ in 0..SUBSTEPS_PER_TICK {
                    let slot = &mut self.slots[owner][index];
                    let Some(shot) = slot.active.as_mut() else {
                        break;
                    };
                    let prev = shot.motion.position();
                    let point = shot.motion.advance(&self.layout.wells);
                    if let Some(r) = &mut self.recording {
                        r.advance(self.tick + 1, owner, index, prev, point);
                    }
                    slot.acceleration = shot.motion.acceleration;
                    let victim = self
                        .players
                        .values()
                        .find(|player| {
                            let d = distance(point, player.position);
                            if player.id == shot.trace.owner && d > LAUNCH_CLEARANCE {
                                shot.cleared_launcher = true;
                            }
                            shot.cleared_launcher && d <= PROBE_RADIUS
                        })
                        .map(|p| p.id);
                    if victim.is_none()
                        && point
                            .iter()
                            .zip(layout::SIZE)
                            .all(|(&x, side)| (-FLIGHT_MARGIN..=side + FLIGHT_MARGIN).contains(&x))
                        && self
                            .layout
                            .wells
                            .iter()
                            .all(|w| distance(point, w.position) > w.radius)
                    {
                        continue;
                    }
                    if let Some(r) = &mut self.recording {
                        let outcome = if let Some(id) = victim {
                            Outcome::Hit(id)
                        } else if self
                            .layout
                            .wells
                            .iter()
                            .any(|w| distance(point, w.position) <= w.radius)
                        {
                            Outcome::Planet
                        } else {
                            Outcome::Escape
                        };
                        r.terminate(
                            self.tick + 1,
                            owner,
                            index,
                            outcome,
                            self.players[&shot.trace.owner].deaths != shot.deaths_at_launch,
                        );
                    }
                    let mut shot = slot.active.take().unwrap();
                    let id = shot.trace.owner;
                    shot.trace.points.push(point.map(|x| x as f32));
                    slot.finish(shot, self.players[&id].deaths, updates);
                    if let Some(target) = victim {
                        self.hit(id, target, updates);
                    }
                }
            }
        }
        // Even flights created in slots already visited get a sample this tick.
        for (i, slot) in self.slots.iter_mut().flatten().enumerate() {
            let Some(shot) = slot.active.as_mut() else {
                continue;
            };
            let point = shot.motion.position().map(|x| x as f32);
            shot.trace.points.push(point);
            if shot.trace.points.len() == MAX_PATH - 1 {
                shot.trace.points.push(point);
                let shot = slot.active.take().unwrap();
                let deaths = self.players[&shot.trace.owner].deaths;
                if let Some(r) = &mut self.recording {
                    r.terminate(
                        self.tick + 1,
                        i / SHOT_SLOTS,
                        i % SHOT_SLOTS,
                        Outcome::Limit,
                        deaths != shot.deaths_at_launch,
                    );
                }
                slot.finish(shot, deaths, updates);
            }
        }
    }

    fn hit(&mut self, owner: u32, id: u32, updates: &mut Vec<Update>) {
        let points = if owner == id {
            0
        } else {
            1 + u32::from(self.players[&id].bonus)
        };
        if let Some(hits) = &mut self.hits {
            hits.push(Hit {
                step: self.tick,
                killer: owner,
                victim: id,
                points,
            });
        }
        let reward = self.players[&id].energy / 2.0;
        if let Some(r) = &mut self.recording {
            r.hit(self.tick + 1, owner, id, points, reward);
        }
        if owner != id {
            let shooter = self.players.get_mut(&owner).unwrap();
            shooter.score += points;
            shooter.energy += reward;
        }
        self.clear_traces(id);
        let position = spawn(&mut self.rng, &self.layout, &self.players, id);
        let target = self.players.get_mut(&id).unwrap();
        let origin = target.position;
        target.deaths += 1;
        target.bonus = false;
        target.position = position;
        target.energy = START_ENERGY;
        target.pending_aim = None;
        for _ in 0..10 {
            let angle = self.rng.random_range(0.0..=360.0);
            self.launch(id, angle, Some(origin), updates);
        }
        updates.push(Update::Repositioned {
            player: id,
            position: position.map(|x| x as f32),
        });
    }
}

fn spawn(rng: &mut StdRng, layout: &Layout, players: &BTreeMap<u32, Player>, id: u32) -> [f64; 2] {
    let others: Vec<_> = players
        .values()
        .filter(|p| p.id != id)
        .map(|p| p.position)
        .collect();
    layout.spawn(rng, &others)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_tournaments_repeat_geometry_and_credit_real_hits() {
        let mut a = Arena::tournament(NonZeroU16::new(2).unwrap(), 53);
        let mut b = Arena::tournament(NonZeroU16::new(2).unwrap(), 53);
        for id in 0..4 {
            a.add_player(id);
            b.add_player(id);
            assert_eq!(a.players[&id].position, b.players[&id].position);
        }
        for (x, y) in a.wells().iter().zip(b.wells()) {
            assert_eq!((x.position, x.radius), (y.position, y.radius));
        }
        a.player(1).unwrap().bonus = true;
        a.hit(0, 1, &mut vec![]);
        a.hit(0, 0, &mut vec![]);
        let hits = a.hits.as_ref().unwrap();
        assert_eq!((hits[0].killer, hits[0].victim, hits[0].points), (0, 1, 2));
        assert_eq!(hits[1].points, 0);
        assert_eq!(a.players[&0].score, 2);
    }

    #[test]
    fn a_long_flight_records_the_full_legacy_trace_budget() {
        let mut arena = Arena::new(NonZeroU16::new(60).unwrap(), 7);
        arena.add_player(0);
        arena.layout.wells.clear();
        let shooter = arena.player(0).unwrap();
        shooter.position = [900., 500.];
        shooter.speed = 0.1;
        arena.queue_aim(0, 0.);
        assert!(matches!(arena.step().as_slice(), [Update::Launched { .. }]));
        for tick in 2..1998 {
            assert!(arena.step().is_empty(), "flight ended early on tick {tick}");
        }
        let updates = arena.step();
        let [Update::Finished(trace)] = updates.as_slice() else {
            panic!("shot should finish on the 2,000th trace point");
        };
        assert_eq!(trace.points.len(), 2000);
        assert_eq!(trace.points[1998..], [[1099.8, 500.0]; 2]);
        assert!(arena.in_flight().next().is_none());
    }

    #[test]
    fn published_flight_matches_newtonwars_motion_at_wire_precision() {
        let mut arena = Arena::new(NonZeroU16::MIN, 7);
        arena.layout.min_potential = 0.0;
        arena.layout.wells = [
            Well {
                position: [950.0, 565.0],
                radius: 28.0,
            },
            Well {
                position: [1100.0, 300.0],
                radius: 32.0,
            },
        ]
        .to_vec();
        arena.add_player(0);
        let shooter = arena.player(0).unwrap();
        shooter.position = [850.0, 500.0];
        shooter.energy = 60.0;
        shooter.speed = 22.0;
        arena.queue_aim(0, 0.0);

        for _ in 0..20 {
            arena.step();
        }

        // Reference positions from NewtonWars da43e8f with -ffp-contract=off,
        // rounded to the f32 coordinates used by the bot protocol.
        let points = &arena.in_flight().next().unwrap().points;
        assert_eq!(points.len(), 21);
        for (tick, expected) in [
            (1, [0x445a_0550, 0x43fa_04ff]),
            (5, [0x4470_97f9, 0x43fb_362a]),
            (10, [0x4486_4ae0, 0x4400_283e]),
            (20, [0x44a1_6106, 0x4405_2a40]),
        ] {
            assert_eq!(points[tick].map(f32::to_bits), expected, "tick {tick}");
        }
    }

    #[test]
    fn curved_flight_hits_a_probe_that_the_tick_chord_would_miss() {
        let mut arena = Arena::new(NonZeroU16::MIN, 7);
        arena.layout.min_potential = 0.0;
        arena.layout.wells = [[950.0, 565.0], [1100.0, 300.0]]
            .map(|position| Well {
                position,
                radius: 28.0,
            })
            .to_vec();
        arena.add_player(0);
        arena.add_player(1);
        let shooter = arena.player(0).unwrap();
        shooter.position = [850.0, 500.0];
        shooter.energy = 60.0;
        shooter.speed = 22.0;
        let target = [860.56, 496.014];
        arena.player(1).unwrap().position = target;
        // The straight chord at x=860.56 is more than four units above the target.
        assert!(500.0 + 10.56 * 0.0425 / 22.0788 - target[1] > 4.0);

        arena.queue_aim(0, 0.0);
        let updates = arena.step();
        let [
            Update::Launched { .. },
            Update::Finished(trace),
            ..,
            Update::Repositioned { player: 1, .. },
        ] = updates.as_slice()
        else {
            panic!("the curved shot should hit during its first tick");
        };
        assert_eq!(trace.points.len(), 2);
        let [x, y] = trace.points[1].map(f64::from);
        assert!(x < 872.0);
        assert!((x - target[0]).hypot(y - target[1]) <= 4.0);
    }

    #[test]
    fn a_returning_shot_can_hit_its_owner_after_clearing_the_launcher() {
        let mut arena = Arena::new(NonZeroU16::MIN, 7);
        arena.layout.min_potential = 0.0;
        arena.layout.wells = [[960.0, 500.0], [1600.0, 1000.0]]
            .map(|position| Well {
                position,
                radius: 28.0,
            })
            .to_vec();
        arena.add_player(0);
        let shooter = arena.player(0).unwrap();
        shooter.position = [910.0, 500.0];
        shooter.speed = 4.0;
        arena.queue_aim(0, 180.0);

        assert!(matches!(
            arena.step().as_slice(),
            [Update::Launched { player: 0, .. }]
        ));
        let impact = (0..20)
            .map(|_| arena.step())
            .find(|updates| !updates.is_empty())
            .expect("the shot should finish during play");
        let [
            Update::Finished(trace),
            ..,
            Update::Repositioned {
                player: 0,
                position,
            },
        ] = impact.as_slice()
        else {
            panic!("the returning shot should move its owner");
        };
        let [x, y] = trace.points.last().unwrap().map(f64::from);
        assert!((x - 910.0).hypot(y - 500.0) <= 4.0);
        assert_ne!(*position, [910.0, 500.0]);
        assert_eq!(arena.player(0).unwrap().score, 0);
        assert_eq!(arena.player(0).unwrap().energy, 20.0);
    }

    #[test]
    fn impact_reports_the_first_sample_inside_the_target() {
        let mut arena = Arena::new(NonZeroU16::MIN, 0);
        arena.add_player(0);
        arena.add_player(1);
        arena.layout.wells.clear();
        arena.layout.min_potential = 0.0;
        let shooter = arena.player(0).unwrap();
        shooter.position = [100., 100.];
        shooter.speed = 50.;
        shooter.energy = 50.;
        arena.player(1).unwrap().position = [121., 100.];
        arena.queue_aim(0, 0.);
        let events = arena.step();
        let [
            Update::Launched { player: 0, .. },
            Update::Finished(_),
            debris @ ..,
            Update::Repositioned { player: 1, .. },
        ] = events.as_slice()
        else {
            panic!("expected hit and respawn")
        };
        assert_eq!(debris.len(), 10);
        assert!(debris.iter().all(|e|matches!(e,Update::Launched{player:1,speed:3.0,angle} if (0.0..=360.0).contains(angle))));
        assert_eq!(arena.in_flight().count(), 10);
        for shot in arena.in_flight() {
            assert_eq!(shot.points[0], [121., 100.]);
            assert_eq!(shot.points.len(), 2);
        }
        assert_eq!(arena.player(1).unwrap().deaths, 1);
        assert!((arena.player(0).unwrap().energy - 10.05).abs() < 1e-10);
        assert_eq!(
            arena.traces().next().unwrap().points,
            [[100., 100.], [118., 100.]]
        );
    }

    #[test]
    fn debris_in_an_earlier_slot_waits_and_a_surviving_old_shot_only_reports_its_finish() {
        let mut arena = Arena::new(NonZeroU16::MIN, 0);
        arena.layout.wells.clear();
        arena.layout.min_potential = 0.;
        arena.add_player(0);
        arena.add_player(1);
        let victim = arena.player(0).unwrap();
        victim.position = [-470., 100.];
        victim.speed = 20.;
        let shooter = arena.player(1).unwrap();
        shooter.position = [-450., 100.];
        shooter.speed = 20.;
        arena.queue_aim(0, 180.);
        arena.queue_aim(1, 180.);
        arena.step();
        let debris: Vec<_> = arena.in_flight().filter(|t| t.speed == 3.).collect();
        assert_eq!(debris.len(), 10);
        assert!(debris.iter().all(|t| t.points == [[-470., 100.]; 2]));
        assert!(
            matches!(arena.step().as_slice(),[Update::Finished(t)] if t.owner==0 && t.speed==20.)
        );
        assert!(arena.traces().all(|t| t.owner != 0));
    }

    #[test]
    fn debris_wraps_and_uses_the_previous_acceleration_in_a_replaced_slot() {
        let mut arena = Arena::new(NonZeroU16::MIN, 0);
        arena.add_player(0);
        arena.player(0).unwrap().current_slot = 14;
        arena.slots[0][0].acceleration = [12.5, -4.25];
        let mut updates = Vec::new();
        arena.hit(0, 0, &mut updates);
        assert_eq!(arena.player(0).unwrap().current_slot, 8);
        assert_eq!(
            arena.slots[0][0]
                .active
                .as_ref()
                .unwrap()
                .motion
                .acceleration,
            [12.5, -4.25]
        );
        assert_eq!(
            arena.slots[0][15]
                .active
                .as_ref()
                .unwrap()
                .motion
                .acceleration,
            [0., 0.]
        );
        assert!(arena.slots[0][9].active.is_none());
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
        arena.layout.wells.clear();
        arena.layout.min_potential = 0.0;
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

#[cfg(test)]
mod recording_tests {
    use super::*;
    #[test]
    fn pacifist_requires_a_session_without_deliberate_launches() {
        let mut a = Arena::tournament(NonZeroU16::MIN, 17);
        a.add_player(0);
        a.add_player(1);
        a.start_recording("arena", false);
        a.step();
        a.queue_aim(0, 0.);
        a.step();
        let data = a
            .recording
            .take()
            .unwrap()
            .finish(a.tick)
            .unwrap()
            .summary();
        let players = &data["players"];
        assert_eq!(players[0]["pacifist_energy"], 0.);
        assert_eq!(players[1]["pacifist_energy_tick"], 2);
        assert!(players[1]["pacifist_energy"].as_f64().unwrap() > 20.06);
    }

    #[test]
    fn partial_round_reports_configured_length_and_actual_cap_losses() {
        let mut a = Arena::tournament(NonZeroU16::MIN, 17);
        a.add_player(0);
        a.player(0).unwrap().energy = ENERGY_CAP;
        a.start_recording("tournament", false);
        a.queue_aim(0, 0.);
        a.step();
        a.player(0).unwrap().energy = ENERGY_CAP - 0.01;
        a.step();
        a.step();
        let game = a.recording.take().unwrap().finish(a.tick).unwrap();
        let summary = game.summary();
        assert_eq!(summary["duration_ticks"], 60);
        assert_eq!(summary["ticks"], 3);
        assert_eq!(summary["format"], "tournament");
        assert_eq!(summary["map_visible"], false);
        assert!(
            (summary["players"][0]["energy_wasted"].as_f64().unwrap() - (2. / 30. - 0.01)).abs()
                < 1e-10
        );
        let mut old = serde_json::to_value(game).unwrap();
        for key in ["format", "map_visible", "duration_ticks"] {
            old.as_object_mut().unwrap().remove(key);
        }
        old["players"][0]
            .as_object_mut()
            .unwrap()
            .remove("quarters");
        let archive = zstd::encode_all(serde_json::to_vec(&old).unwrap().as_slice(), 3).unwrap();
        let restored = crate::recording::Game::unpack(&archive).unwrap();
        assert_eq!(restored.render().unwrap().flights.len(), 1);
    }

    #[test]
    fn debris_replacing_a_moved_shot_omits_the_unsampled_final_position() {
        let mut a = Arena::tournament(NonZeroU16::MIN, 123);
        a.add_player(0);
        a.add_player(1);
        a.player(0).unwrap().position = [-180., 100.];
        a.player(0).unwrap().speed = 0.1;
        a.player(1).unwrap().position = [-200., 100.];
        a.player(1).unwrap().speed = 20.;
        a.start_recording("tournament", false);
        for _ in 0..6 {
            a.queue_aim(0, 0.);
            a.step();
        }
        let first = a.slots[0][1].active.as_ref().unwrap().trace.points.clone();
        a.queue_aim(0, 0.);
        a.queue_aim(1, 0.);
        a.step();
        let game = a.recording.take().unwrap().finish(a.tick).unwrap();
        assert_eq!(game.summary()["players"][0]["overwritten"], 1);
        let replay = game.render().unwrap();
        assert_eq!(replay.flights[0].points, first);
        let json = serde_json::to_value(replay).unwrap();
        assert_eq!(json["flights"][0]["speed"], 0.1);
        assert!(json["flights"][0]["distance"].as_f64().unwrap() > 0.);
    }

    #[test]
    fn disconnect_and_slot_reuse_keep_separate_statistics() {
        let mut a = Arena::tournament(NonZeroU16::MIN, 123);
        a.start_recording("tournament", false);
        a.add_player(0);
        a.player(0).unwrap().name = "First".into();
        a.player(0).unwrap().speed = 0.;
        a.queue_aim(0, 0.);
        a.step();
        a.player(0).unwrap().name = "Renamed".into();
        a.step();
        a.remove_player(0);
        a.add_player(0);
        a.step();
        let game = a.recording.take().unwrap().finish(a.tick).unwrap();
        let stats = game.summary();
        assert_eq!(stats["players"][0]["name"], "First");
        assert_eq!(stats["players"][0]["disconnected"], 1);
        assert_eq!(stats["players"][1]["shots"], 0);
        let mut json = serde_json::to_value(game).unwrap();
        json["flights"][0]["speed"] = 5.into();
        let changed: crate::recording::Game = serde_json::from_value(json).unwrap();
        assert!(changed.render().is_err());
    }

    #[test]
    fn archived_flights_match_live_samples_across_debris_and_slot_reuse() {
        let mut a = Arena::tournament(NonZeroU16::new(30).unwrap(), 123);
        a.add_player(0);
        a.add_player(1);
        a.player(0).unwrap().position = [-200., 100.];
        a.player(1).unwrap().position = [-180., 100.];
        a.slots[1][1].acceleration = [2.5, -1.25];
        a.player(0).unwrap().speed = 20.;
        a.start_recording("tournament", false);
        a.queue_aim(0, 0.);
        a.step();
        let first = a.slots[1][1].active.as_ref().unwrap().trace.points.clone();
        for t in 0..19 {
            a.player(1).unwrap().speed = 0.1;
            a.queue_aim(1, 13.3 + t as f64);
            a.step();
        }
        let game = a.recording.take().unwrap().finish(a.tick).unwrap();
        let data = game.pack().unwrap();
        let decoded = crate::recording::Game::unpack(&data).unwrap();
        let replay = decoded.render().unwrap();
        // A debris flight kills the original shooter on tick six.
        assert_eq!(replay.flights.len(), 40);
        let roster = serde_json::to_value(&replay).unwrap();
        assert_eq!(roster["roster"][0]["tick"], 0);
        assert_eq!(
            roster["roster"][0]["players"][1]["position"],
            serde_json::json!([-180.0, 100.0])
        );
        assert_eq!(&replay.flights[1].points[..first.len()], first);
        for (id, slots) in a.slots.iter().enumerate().take(2) {
            for (slot, s) in slots.iter().enumerate() {
                let Some(trace) = s.active.as_ref().map(|s| &s.trace).or(s.completed.as_ref())
                else {
                    continue;
                };
                let archived = replay
                    .flights
                    .iter()
                    .rev()
                    .find(|f| f.owner == id as u32 && f.slot == slot)
                    .unwrap();
                assert_eq!(archived.points, trace.points);
            }
        }
        let summary = game.summary();
        assert_eq!(summary["players"][0]["hits"], 1);
        assert_eq!(summary["players"][1]["shots"], 19);
        assert_eq!(summary["players"][1]["debris_kills"], 1);
        assert_eq!(summary["players"][1]["hits"], 0);
        assert_eq!(summary["players"][1]["deaths"], 1);
    }
}
