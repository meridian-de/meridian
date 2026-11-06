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
const SHARDS_GIVEN_UP_TOO_MANY: f32 = 0.02;
const SHARDS_LOST_MANY: f32 = 0.01;
const LOSS_COUNTS_FOR: Duration = Duration::from_secs(2);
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
    losses: VecDeque<(Instant, u64, u64)>,
    last_got: u64,
    last_lost: u64,
    last_given_up: u64,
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
            losses: VecDeque::new(),
            last_got: 0,
            last_lost: 0,
            last_given_up: 0,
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
        let lost = report.shards_lost.saturating_sub(self.last_lost);
        let given_up = report.shards_given_up.saturating_sub(self.last_given_up);
        (self.last_got, self.last_lost, self.last_given_up) = (
            report.shards_got,
            report.shards_lost,
            report.shards_given_up,
        );
        self.losses.push_back((now, got, lost));
        while self
            .losses
            .front()
            .is_some_and(|(at, _, _)| now.duration_since(*at) > LOSS_COUNTS_FOR)
        {
            self.losses.pop_front();
        }
        let (got_lately, lost_lately) = self
            .losses
            .iter()
            .fold((0, 0), |(got, lost), (_, more, less)| {
                (got + more, lost + less)
            });
        self.lossy = share(lost_lately, got_lately) > SHARDS_LOST_MANY;
        if queued > QUEUED_TOO_LONG_US || share(given_up, got) > SHARDS_GIVEN_UP_TOO_MANY {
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

fn share(part: u64, rest: u64) -> f32 {
    if part + rest == 0 {
        0.0
    } else {
        part as f32 / (part + rest) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 40_000_000;

    fn report(delay_us: u64, got: u64, given_up: u64) -> Report {
        Report {
            sent_us: 1_000_000,
            came_us: 1_000_000 + delay_us,
            shards_got: got,
            shards_given_up: given_up,
            shards_lost: given_up,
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
    fn recovery_shards_go_back_to_calm_once_nothing_is_lost_for_a_while() {
        let mut now = Instant::now();
        let mut rate = RateControl::new(START, START * 2, now);
        rate.report(&report(1000, 90, 10), now);
        assert!((rate.overhead() - OVERHEAD_LOSSY).abs() < f32::EPSILON);
        for at in 1..=300 {
            now += Duration::from_millis(11);
            rate.report(&report(1000, 90 + at * 30, 10), now);
        }
        assert!((rate.overhead() - OVERHEAD_CALM).abs() < f32::EPSILON);
    }

    #[test]
    fn shards_lost_and_made_up_for_send_more_to_recover_from_without_backing_off() {
        let now = Instant::now();
        let mut rate = RateControl::new(START, START * 2, now);
        rate.report(
            &Report {
                shards_got: 95,
                shards_lost: 5,
                shards_repaired: 5,
                ..report(1000, 0, 0)
            },
            now,
        );
        assert_eq!(rate.bits(), START);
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
