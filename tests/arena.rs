use std::num::NonZeroU16;

use neumannwars::{
    arena::{Arena, Update},
    round_clock::Phase,
};

#[test]
fn a_fast_shot_that_crosses_a_probe_scores_and_stops_at_contact() {
    let mut arena = Arena::new(NonZeroU16::MIN, 7);
    arena.add_player(0);
    arena.add_player(1);
    let player = arena.player(0).unwrap();
    player.position = [100.0, -400.0];
    player.energy = 200.01;
    player.speed = 50.0;
    let target = arena.player(1).unwrap();
    target.position = [120.0, -400.0];
    target.energy = 120.0;

    arena.queue_aim(0, 0.0);
    let updates = arena.step();
    let [
        Update::Launched {
            player: 0,
            angle: 0.0,
            speed: 50.0,
        },
        Update::Finished(trace),
        ..,
        Update::Repositioned {
            player: 1,
            position,
        },
    ] = updates.as_slice()
    else {
        panic!("shot crossed the probe but did not end this tick");
    };
    let shooter = arena.player(0).unwrap();
    assert_eq!(shooter.score, 1);
    // Pay for the shot, refill both players, then award half the target's balance.
    assert!((shooter.energy - 210.06).abs() < 1e-10);
    assert_eq!(arena.player(1).unwrap().energy, 20.0);
    assert_eq!(
        arena.player(1).unwrap().position.map(|x| x as f32),
        *position
    );
    assert_ne!(*position, [120.0, -400.0]);
    let contact = trace.points.last().unwrap();
    assert!((116.0..118.01).contains(&contact[0]));
    assert!((f64::from(contact[0]) - 120.0).hypot(f64::from(contact[1]) + 400.0) <= 4.0);

    // A hit can take the shooter above the cap until the next refill.
    arena.step();
    assert_eq!(arena.player(0).unwrap().energy, 200.01);
}

#[test]
fn an_unaffordable_aim_does_not_carry_into_the_next_round() {
    let mut arena = Arena::new(NonZeroU16::MIN, 0);
    arena.add_player(0);
    arena.player(0).unwrap().speed = 50.0;
    arena.queue_aim(0, 30.0);
    for _ in 0..59 {
        assert!(arena.step().is_empty());
    }
    assert!(matches!(arena.step().as_slice(), [Update::NewRound]));

    arena.player(0).unwrap().speed = 2.0;
    assert!(arena.step().is_empty());
    assert_eq!(arena.in_flight().count(), 0);
}

#[test]
fn two_shots_in_one_tick_cannot_both_score_at_the_targets_old_berth() {
    let mut arena = Arena::new(NonZeroU16::MIN, 7);
    for id in 0..3 {
        arena.add_player(id);
        arena.player(id).unwrap().energy = 60.0;
    }
    arena.player(0).unwrap().position = [100.0, -400.0];
    arena.player(0).unwrap().speed = 50.0;
    arena.player(1).unwrap().position = [120.0, -400.0];
    arena.player(2).unwrap().position = [135.0, -400.0];
    arena.player(2).unwrap().speed = 15.0;
    arena.queue_aim(0, 0.0);
    arena.queue_aim(2, 180.0);

    let results = arena.step();
    assert!(matches!(
        results.as_slice(),
        [
            Update::Launched { player: 0, .. },
            Update::Launched { player: 2, .. },
            Update::Finished(_),
            ..,
            Update::Repositioned { player: 1, .. },
        ]
    ));
    assert_eq!(arena.player(0).unwrap().score, 1);
    assert_eq!(arena.player(2).unwrap().score, 0);
    assert_eq!(arena.in_flight().filter(|t| t.owner == 2).count(), 1);
}

#[test]
fn the_same_shot_sees_the_same_gravity_later_in_the_round() {
    // Bots reuse observations across shots until the next round starts.
    let mut arena = Arena::new(NonZeroU16::new(30).unwrap(), 7);
    arena.add_player(0);
    let initial_wells = arena
        .wells()
        .iter()
        .map(|well| well.position)
        .collect::<Vec<_>>();

    let probe = arena.player(0).unwrap();
    probe.position = [200.0, -400.0];
    probe.speed = 12.0;
    probe.energy = 100.0;

    let fire_and_collect = |arena: &mut Arena| {
        arena.queue_aim(0, 90.0);
        (0..500)
            .find_map(|_| {
                arena.step().into_iter().find_map(|item| match item {
                    Update::Finished(trace) => Some(trace.points),
                    _ => None,
                })
            })
            .expect("the shot should finish during play")
    };

    let first = fire_and_collect(&mut arena);
    for _ in 0..120 {
        arena.step();
    }
    let second = fire_and_collect(&mut arena);
    assert_eq!(first, second);
    assert_eq!(
        arena
            .wells()
            .iter()
            .map(|well| well.position)
            .collect::<Vec<_>>(),
        initial_wells
    );
}

#[test]
fn energy_refills_at_the_legacy_rate_during_play_and_the_end_card() {
    let mut arena = Arena::new(NonZeroU16::MIN, 7);
    arena.add_player(0);
    for _ in 0..60 {
        arena.step();
    }
    assert_eq!(arena.clock.phase(), Phase::EndCard);
    assert!((arena.player(0).unwrap().energy - 22.0).abs() < 1e-10);
    for _ in 0..60 {
        arena.step();
    }
    assert!((arena.player(0).unwrap().energy - 24.0).abs() < 1e-10);
}

#[test]
fn an_end_card_launch_spends_energy_but_never_advances() {
    let mut arena = Arena::new(NonZeroU16::MIN, 1);
    arena.add_player(0);
    for _ in 0..60 {
        arena.step();
    }
    assert_eq!(arena.clock.phase(), Phase::EndCard);
    let origin = arena.player(0).unwrap().position;

    arena.queue_aim(0, 0.0);
    assert!(matches!(
        arena.step().as_slice(),
        [Update::Launched {
            player: 0,
            angle: 0.0,
            speed: 10.0
        }]
    ));
    assert!((arena.player(0).unwrap().energy - (12.0 + 1.0 / 30.0)).abs() < 1e-10);
    for _ in 0..58 {
        assert!(arena.step().is_empty());
    }
    assert_eq!(
        arena.in_flight().next().unwrap().points,
        [origin.map(|x| x as f32)]
    );
    assert!(matches!(arena.step().as_slice(), [Update::NewRound]));
    assert_eq!(arena.in_flight().count(), 0);
    assert!(arena.step().is_empty());
}

#[test]
fn refilling_stops_at_the_legacy_energy_cap() {
    let mut arena = Arena::new(NonZeroU16::MIN, 7);
    arena.add_player(0);
    arena.player(0).unwrap().energy = 200.0;
    arena.step();
    assert_eq!(arena.player(0).unwrap().energy, 200.01);
    arena.step();
    assert_eq!(arena.player(0).unwrap().energy, 200.01);
}

#[test]
fn a_shot_can_leave_the_visible_board_before_reaching_the_flight_boundary() {
    let mut arena = Arena::new(NonZeroU16::new(30).unwrap(), 7);
    arena.add_player(0);
    let probe = arena.player(0).unwrap();
    probe.position = [2.0, 0.0];
    probe.speed = 20.0;
    arena.queue_aim(0, 180.0);

    let updates = arena.step();
    assert!(matches!(
        updates.as_slice(),
        [Update::Launched { player: 0, .. }]
    ));
    let trace = arena.in_flight().next().unwrap();
    assert!(trace.points.last().unwrap()[0] < 0.0);

    let finished = (0..60)
        .find_map(|_| {
            arena.step().into_iter().find_map(|update| match update {
                Update::Finished(trace) => Some(trace),
                _ => None,
            })
        })
        .expect("shot should finish once it leaves the flight boundary");
    let last = finished.points.last().unwrap()[0];
    assert!(last < -500.0);
    assert!(finished.points[finished.points.len() - 2][0] >= -500.0);
}

#[test]
fn the_seventeenth_launch_reuses_the_first_slot_even_if_another_is_empty() {
    for an_early_finish in [false, true] {
        let mut arena = Arena::new(NonZeroU16::new(30).unwrap(), 7);
        arena.add_player(0);
        let probe = arena.player(0).unwrap();
        probe.position = [2.0, -400.0];
        probe.speed = 1.0;
        probe.energy = 200.0;

        arena.queue_aim(0, 0.0);
        arena.step();
        if an_early_finish {
            arena.player(0).unwrap().speed = 50.0;
            arena.queue_aim(0, 180.0);
            arena.step();
            for _ in 0..12 {
                arena.step();
            }
            assert_eq!(arena.traces().next().unwrap().angle, 180.0);
            assert_eq!(arena.in_flight().count(), 1);
            arena.player(0).unwrap().speed = 1.0;
        } else {
            arena.queue_aim(0, 1.0);
            arena.step();
        }
        for launch in 2..16 {
            arena.queue_aim(0, f64::from(launch));
            let updates = arena.step();
            assert!(
                matches!(updates.as_slice(), [Update::Launched { player: 0, .. }]),
                "launch {launch} was delayed"
            );
        }
        assert_eq!(
            arena.in_flight().count(),
            if an_early_finish { 15 } else { 16 }
        );

        arena.queue_aim(0, 16.0);
        assert!(matches!(
            arena.step().as_slice(),
            [Update::Launched {
                player: 0,
                angle: 16.0,
                ..
            }]
        ));
        let mut remaining: Vec<_> = arena.in_flight().map(|trace| trace.angle as u32).collect();
        remaining.sort_unstable();
        let wanted = if an_early_finish { 2..=16 } else { 1..=16 };
        assert_eq!(remaining, wanted.collect::<Vec<_>>());
    }
}

#[test]
fn the_highest_scoring_survivor_is_worth_two_points_after_the_bonus_tick() {
    let mut arena = Arena::new(NonZeroU16::new(2).unwrap(), 0);
    arena.add_player(0);
    arena.add_player(1);
    arena.player(1).unwrap().score = 1;
    for _ in 0..56 {
        arena.step();
    }
    // Just beyond the left edge, away from all generated planets.
    arena.player(0).unwrap().position = [-100.0, -400.0];
    arena.player(1).unwrap().position = [-90.0, -400.0];
    arena.queue_aim(0, 0.0);
    arena.step();
    assert_eq!(arena.player(0).unwrap().score, 2);
}
