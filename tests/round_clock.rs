use std::num::NonZeroU16;

use neumannwars::round_clock::{DEFAULT_END_CARD_SECONDS, Phase, RoundClock};

#[test]
fn the_end_card_uses_the_configured_duration_between_rounds() {
    assert_eq!(DEFAULT_END_CARD_SECONDS, 10);

    for (seconds, ticks) in [(DEFAULT_END_CARD_SECONDS, 600), (20, 1200)] {
        let mut clock = RoundClock::new(NonZeroU16::MIN, seconds);
        for _ in 0..59 {
            clock.step();
        }
        assert_eq!(clock.phase(), Phase::Playing);
        assert_eq!(clock.ticks_remaining(), 1);
        clock.step();
        assert_eq!(clock.phase(), Phase::EndCard);
        assert_eq!(clock.ticks_remaining(), ticks);
        for _ in 1..ticks {
            clock.step();
        }
        assert_eq!(clock.phase(), Phase::EndCard);
        assert_eq!(clock.ticks_remaining(), 1);
        clock.step();
        assert_eq!(clock.phase(), Phase::Playing);
        assert_eq!(clock.ticks_remaining(), 60);
        assert_eq!(clock.round(), 2);
    }
}

#[test]
fn zero_seconds_skips_the_end_card() {
    let mut clock = RoundClock::new(NonZeroU16::MIN, 0);
    for _ in 0..60 {
        clock.step();
    }
    assert_eq!(clock.phase(), Phase::Playing);
    assert_eq!(clock.ticks_remaining(), 60);
    assert_eq!(clock.round(), 2);
}
