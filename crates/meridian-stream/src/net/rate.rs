//! How many bits a second the link takes, worked out from what a client reports:
//! backing off as soon as pictures start to queue or go missing, creeping up
//! while neither happens.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use super::wire::Report;

const QUEUED_TOO_LONG_US: i64 = 8_000;
const QUEUED_LITTLE_US: i64 = 3_000;
const SHARDS_LOST_TOO_MANY: f32 = 0.02;
const BACK_OFF: f64 = 0.85;
const CREEP: f64 = 1.05;
const CREEP_EVERY: Duration = Duration::from_millis(250);
const CALM_AFTER_BACK_OFF: Duration = Duration::from_millis(400);
const SHORTEST_FOR: Duration = Duration::from_secs(10);
const LEAST_BITS: u64 = 2_000_000;

const OVERHEAD_CALM: f32 = 0.12;
const OVERHEAD_LOSSY: f32 = 0.30;

pub struct RateControl {
    bits: u64,
    most: u64,
    calm_until: Instant,
    last_creep: Instant,
    /// The delays of pictures lately, against when each was measured, for the
    /// shortest of them.
    delays: VecDeque<(Instant, i64)>,
    last_got: u64,
    last_missed: u64,
    lossy: bool,
}

impl RateControl {
    pub fn new(start: u64, most: u64, now: Instant) -> Self {
        Self {
            bits: start.min(most),
            most,
            calm_until: now,
            last_creep: now,
            delays: VecDeque::new(),
            last_got: 0,
            last_missed: 0,
            lossy: false,
        }
    }

    pub fn bits(&self) -> u64 {
        self.bits
    }

    pub fn most(&self) -> u64 {
        self.most
    }

    /// How much more than a picture to send to get it through what is lost.
    pub fn overhead(&self) -> f32 {
        if self.lossy {
            OVERHEAD_LOSSY
        } else {
            OVERHEAD_CALM
        }
    }

    /// A picture was given up on.
    pub fn lost_a_picture(&mut self, now: Instant) {
        self.back_off(now);
    }

    fn back_off(&mut self, now: Instant) {
        if now >= self.calm_until {
            self.bits = ((self.bits as f64 * BACK_OFF) as u64).max(LEAST_BITS);
            self.calm_until = now + CALM_AFTER_BACK_OFF;
            self.last_creep = now;
        }
    }

    /// Takes in a report: whether the rate changed.
    pub fn report(&mut self, report: &Report, now: Instant) -> bool {
        let before = self.bits;
        // The clocks differ by some amount that stays the same, so only how
        // far this is over the shortest means anything.
        let delay = report.came_us.cast_signed() - report.sent_us.cast_signed();
        while self
            .delays
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) > SHORTEST_FOR)
        {
            self.delays.pop_front();
        }
        while self.delays.back().is_some_and(|(_, late)| *late >= delay) {
            self.delays.pop_back();
        }
        self.delays.push_back((now, delay));
        let queued = delay - self.delays.front().map_or(delay, |(_, shortest)| *shortest);

        let got = report.shards_got.saturating_sub(self.last_got);
        let missed = report.shards_missed.saturating_sub(self.last_missed);
        (self.last_got, self.last_missed) = (report.shards_got, report.shards_missed);
        let lost = if got + missed == 0 {
            0.0
        } else {
            missed as f32 / (got + missed) as f32
        };
        if missed > 0 {
            self.lossy = lost > SHARDS_LOST_TOO_MANY / 2.0;
        }
        if queued > QUEUED_TOO_LONG_US || lost > SHARDS_LOST_TOO_MANY {
            self.back_off(now);
        } else if queued < QUEUED_LITTLE_US
            && now >= self.calm_until
            && now.duration_since(self.last_creep) >= CREEP_EVERY
        {
            self.bits = ((self.bits as f64 * CREEP) as u64 + 1).min(self.most);
            self.last_creep = now;
        }
        self.bits != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 40_000_000;

    fn report(delay_us: u64, got: u64, missed: u64) -> Report {
        Report {
            sent_us: 1_000_000,
            came_us: 1_000_000 + delay_us,
            shards_got: got,
            shards_missed: missed,
            ..Report::default()
        }
    }

    #[test]
    fn a_calm_link_creeps_up_to_the_most() {
        let mut now = Instant::now();
        let mut rate = RateControl::new(START, START * 2, now);
        for at in 0..100 {
            now += CREEP_EVERY;
            rate.report(&report(500, at * 100, 0), now);
        }
        assert_eq!(rate.bits(), START * 2);
    }

    #[test]
    fn a_queue_building_backs_off_once_for_a_while() {
        let now = Instant::now();
        let mut rate = RateControl::new(START, START * 2, now);
        rate.report(&report(1000, 100, 0), now);
        assert_eq!(rate.bits(), START);
        rate.report(&report(1000 + 20_000, 200, 0), now);
        let once = rate.bits();
        assert!(once < START);
        rate.report(&report(1000 + 20_000, 300, 0), now);
        assert_eq!(rate.bits(), once, "not again so soon");
        rate.report(&report(1000 + 20_000, 400, 0), now + CALM_AFTER_BACK_OFF);
        assert!(rate.bits() < once);
    }

    #[test]
    fn shards_lost_back_off_and_send_more_to_recover_from() {
        let now = Instant::now();
        let mut rate = RateControl::new(START, START * 2, now);
        assert!((rate.overhead() - OVERHEAD_CALM).abs() < f32::EPSILON);
        rate.report(&report(1000, 90, 10), now);
        assert!(rate.bits() < START);
        assert!((rate.overhead() - OVERHEAD_LOSSY).abs() < f32::EPSILON);
    }

    #[test]
    fn it_never_goes_below_what_shows_a_picture_at_all() {
        let mut now = Instant::now();
        let mut rate = RateControl::new(START, START, now);
        for _ in 0..200 {
            now += CALM_AFTER_BACK_OFF;
            rate.lost_a_picture(now);
        }
        assert_eq!(rate.bits(), LEAST_BITS);
    }
}
