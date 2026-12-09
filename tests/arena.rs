use std::num::NonZeroU16;

use neumannwars::arena::{Arena, Update};

#[test]
fn a_fast_shot_that_crosses_a_probe_scores_and_stops_at_contact() {
    let mut arena = Arena::new(NonZeroU16::MIN, 7);
    arena.add_player(0);
    arena.add_player(1);
    let player = arena.player(0).unwrap();
    player.position = [100.0, 100.0];
    player.energy = 60.0;
    player.speed = 50.0;
    arena.player(1).unwrap().position = [120.0, 100.0];

    arena.queue_aim(0, 0.0);
    let updates = arena.step();
    let [
        Update::Launched {
            player: 0,
            angle: 0.0,
            speed: 50.0,
        },
        Update::Finished(trace),
    ] = updates.as_slice()
    else {
        panic!("shot crossed the probe but did not end this tick");
    };
    assert_eq!(arena.player(0).unwrap().score, 1);
    let contact = trace.points.last().unwrap();
    assert!((contact[0] - 112.0).abs() < 0.01);
    assert!((contact[1] - 100.0).abs() < 0.01);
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
