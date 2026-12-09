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

    assert_eq!(arena.fire(0, 0.0), Some(50.0));
    let updates = arena.step();
    let [Update::Finished(trace)] = updates.as_slice() else {
        panic!("shot crossed the probe but did not end this tick");
    };
    assert_eq!(arena.player(0).unwrap().score, 1);
    let contact = trace.points.last().unwrap();
    assert!((contact[0] - 112.0).abs() < 0.01);
    assert!((contact[1] - 100.0).abs() < 0.01);
}
