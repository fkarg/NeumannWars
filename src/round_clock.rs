use std::num::NonZeroU16;

pub const TICKS_PER_SECOND: u32 = 60;
pub const DEFAULT_END_CARD_SECONDS: u16 = 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Playing,
    EndCard,
}

/// Advance this clock once per simulation tick, independent of rendering and network I/O.
pub struct RoundClock {
    phase: Phase,
    round: u64,
    ticks_remaining: u32,
    play_ticks: u32,
    end_card_ticks: u32,
}

impl RoundClock {
    pub fn new(play_seconds: NonZeroU16, end_card_seconds: u16) -> Self {
        let play_ticks = u32::from(play_seconds.get()) * TICKS_PER_SECOND;
        Self {
            phase: Phase::Playing,
            round: 1,
            ticks_remaining: play_ticks,
            play_ticks,
            end_card_ticks: u32::from(end_card_seconds) * TICKS_PER_SECOND,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn round(&self) -> u64 {
        self.round
    }

    pub fn ticks_remaining(&self) -> u32 {
        self.ticks_remaining
    }

    pub fn step(&mut self) {
        self.ticks_remaining -= 1;
        if self.ticks_remaining != 0 {
            return;
        }

        if self.phase == Phase::Playing && self.end_card_ticks > 0 {
            self.phase = Phase::EndCard;
            self.ticks_remaining = self.end_card_ticks;
        } else {
            self.next_round();
        }
    }

    pub(crate) fn next_round(&mut self) {
        self.round += 1;
        self.phase = Phase::Playing;
        self.ticks_remaining = self.play_ticks;
    }
}
