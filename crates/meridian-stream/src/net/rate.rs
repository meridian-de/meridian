//! How many bits a second the link takes, worked out from how each picture
//! arrived: cut to what got through once pictures start to queue, raised
//! while they go through with time to spare.
//!
//! A picture's first shard waited behind what was sent before it for as long
//! as its delay is over the shortest seen lately (the two clocks differ by an
//! amount that stays the same, so only that difference means anything), and
//! the link took from its first shard to its last to deliver it. Pictures
//! that keep the link busy for longer than a picture's period queue up on
//! the way, and what got through over those is what the link takes.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use super::{
    shards::{self, Recovery},
    wire::{Arrival, Report},
};

const OVERRUNS_TO_CUT: u32 = 3;
/// Floor on queue buildup before a high-rate link is called full, above
/// normal wireless jitter.
const QUEUE_CUT_FLOOR_US: i64 = 8_000;
const QUEUED_LITTLE_US: i64 = 4_000;
/// What got through counts for this long at most when the link is full.
const GOT_THROUGH_OVER: Duration = Duration::from_millis(250);
/// Of what got through, what is asked of the link after a cut, the rest
/// left for the queue to drain.
const BELOW_WHAT_GOT_THROUGH: f64 = 0.85;
/// How long the queue is given to drain after a cut, before pictures that
/// still queue count again.
const DRAINING: Duration = Duration::from_millis(200);
/// How long after a cut the rate is not raised.
const STILL_AFTER_CUT: Duration = Duration::from_millis(500);
const RISE_EVERY: Duration = Duration::from_millis(100);
const RISE_FAR: f64 = 1.06;
const RISE_NEAR: f64 = 0.01;
const NEAR_UNDER: f64 = 0.9;
const NEAR_OVER: f64 = 1.1;
const CUT_REMEMBERED_FOR: Duration = Duration::from_secs(5);
const SHORTEST_FOR: Duration = Duration::from_secs(10);
const LEAST_BITS: u64 = 250_000;

const TELL_UNDER: f64 = 0.92;
const TELL_OVER: f64 = 1.15;
const TELL_RISES_EVERY: Duration = Duration::from_secs(1);

const SHARDS_GIVEN_UP_TOO_MANY: f32 = 0.02;
const SHARDS_LOST_MANY: f32 = 0.01;
const LOSS_COUNTS_FOR: Duration = Duration::from_secs(2);
const CALM_AFTER_LOSS_CUT: Duration = Duration::from_millis(400);
const LOSS_CUT: f64 = 0.85;

const CALM: Recovery = Recovery {
    share: 0.12,
    least: 1,
};
const LOSSY: Recovery = Recovery {
    share: 0.30,
    least: 2,
};

pub struct RateControl {
    bits: u64,
    most: u64,
    period_us: i64,
    shard: usize,
    delays: VecDeque<(Instant, i64)>,
    through: VecDeque<(u32, u64, u64, u32)>,
    last_number: Option<u32>,
    last_came_us: Option<u64>,
    last_queued_us: i64,
    overruns: u32,
    cut: Option<(Instant, u64)>,
    draining_until: Instant,
    last_rise: Instant,
    told: u64,
    told_at: Instant,
    losses: VecDeque<(Instant, u64, u64)>,
    last_got: u64,
    last_lost: u64,
    last_given_up: u64,
    calm_until: Instant,
    lossy: bool,
    queueing: bool,
}

impl RateControl {
    /// From `start` bits a second, never more than `most`, for pictures every
    /// `period` in shards of at most `shard` bytes.
    pub fn new(start: u64, most: u64, period: Duration, shard: usize, now: Instant) -> Self {
        let bits = start.min(most);
        Self {
            bits,
            most,
            period_us: i64::try_from(period.as_micros()).unwrap_or(i64::MAX).max(1),
            shard,
            delays: VecDeque::new(),
            through: VecDeque::new(),
            last_number: None,
            last_came_us: None,
            last_queued_us: 0,
            overruns: 0,
            cut: None,
            draining_until: now,
            last_rise: now,
            told: bits,
            told_at: now,
            losses: VecDeque::new(),
            last_got: 0,
            last_lost: 0,
            last_given_up: 0,
            calm_until: now,
            lossy: false,
            queueing: false,
        }
    }

    pub fn bits(&self) -> u64 {
        self.bits
    }

    /// The recovery shards to send with a picture to get it through what is
    /// lost.
    pub fn overhead(&self) -> Recovery {
        if self.lossy { LOSSY } else { CALM }
    }

    /// A picture was given up on.
    pub fn lost_a_picture(&mut self, now: Instant) {
        self.loss_cut(now);
    }

    fn loss_cut(&mut self, now: Instant) {
        if now >= self.calm_until {
            self.cut_to((self.bits as f64 * LOSS_CUT) as u64, self.bits, now);
            self.calm_until = now + CALM_AFTER_LOSS_CUT;
        }
    }

    fn cut_to(&mut self, bits: u64, took: u64, now: Instant) {
        if bits < self.bits {
            self.bits = bits.max(LEAST_BITS);
            self.cut = Some((now, took));
            self.last_rise = now;
        }
    }

    /// The rate the encoder is to be told now, if any: each time it is told,
    /// it starts over.
    pub fn tell_encoder(&mut self, now: Instant) -> Option<u64> {
        let bits = self.bits;
        let fell = (bits as f64) < self.told as f64 * TELL_UNDER;
        let rose = (bits as f64 >= self.told as f64 * TELL_OVER
            || (bits == self.most && bits > self.told))
            && now.duration_since(self.told_at) >= TELL_RISES_EVERY;
        (fell || rose).then(|| {
            self.told = bits;
            self.told_at = now;
            bits
        })
    }

    /// Takes in a report.
    pub fn report(&mut self, report: &Report, now: Instant) {
        if let Some(arrival) = report.arrival
            && self.last_number.is_none_or(|last| arrival.number > last)
        {
            self.last_number = Some(arrival.number);
            self.arrived(&arrival, now);
        }
        self.count_losses(report, now);
    }

    fn arrived(&mut self, arrival: &Arrival, now: Instant) {
        let delay = arrival.first_came_us.cast_signed() - arrival.first_sent_us.cast_signed();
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
        let busy = arrival
            .last_came_us
            .saturating_sub(arrival.first_came_us)
            .cast_signed();

        let queue_limit = (self.period_us / 2).max(QUEUE_CUT_FLOOR_US);
        let span_limit = self.period_us.max(QUEUE_CUT_FLOOR_US * 3 / 2);
        let period_u64 = self.period_us.unsigned_abs();
        // A transient radio pause leaves queued frames that flush out together
        // once the link resumes: frames arrive back-to-back faster than half a
        // period while queue delay falls.
        let draining_burst = self
            .last_came_us
            .is_some_and(|prev| arrival.last_came_us.saturating_sub(prev) < period_u64 / 2)
            && queued < self.last_queued_us - 1_000
            && busy < self.period_us;
        self.last_came_us = Some(arrival.last_came_us);
        self.last_queued_us = queued;
        let queued_up = queued > queue_limit || queued + busy > span_limit;
        let overran = queued_up && !draining_burst;
        self.queueing = queued_up;
        if overran {
            let gap_limit = period_u64 * 3;
            if let Some(&(prev_num, prev_sent, prev_came, _)) = self.through.back() {
                if arrival.number == prev_num.saturating_add(1)
                    && arrival.first_sent_us.saturating_sub(prev_sent) > gap_limit
                {
                    self.through.clear();
                    self.overruns = 0;
                } else if arrival.number > prev_num.saturating_add(1)
                    && arrival.first_came_us.saturating_sub(prev_came) > gap_limit
                {
                    self.through.clear();
                }
            }
            let sent = shards::bytes_through(
                arrival.bytes as usize,
                arrival.shards,
                self.overhead(),
                self.shard,
            );
            self.through.push_back((
                arrival.number,
                arrival.first_sent_us,
                arrival.last_came_us,
                u32::try_from(sent).unwrap_or(u32::MAX),
            ));
            let over = u64::try_from(GOT_THROUGH_OVER.as_micros()).unwrap_or(u64::MAX);
            while self
                .through
                .front()
                .is_some_and(|&(_, _, came, _)| arrival.last_came_us.saturating_sub(came) > over)
            {
                self.through.pop_front();
            }
        } else {
            self.through.clear();
        }
        if now < self.draining_until {
            return;
        }
        if overran {
            self.overruns += 1;
            if self.overruns >= OVERRUNS_TO_CUT {
                self.overruns = 0;
                if let Some(through) = self.got_through() {
                    let bits = self
                        .pictures_going_in((through as f64 * BELOW_WHAT_GOT_THROUGH) as u64)
                        .max(self.bits / 4);
                    self.cut_to(bits, self.pictures_going_in(through).max(bits), now);
                } else {
                    self.cut_to((self.bits as f64 * LOSS_CUT) as u64, self.bits, now);
                }
                self.draining_until = now + DRAINING;
            }
            return;
        }
        self.overruns = 0;
        if queued < QUEUED_LITTLE_US {
            self.rise(arrival.bytes, now);
        }
    }

    fn pictures_going_in(&self, sent: u64) -> u64 {
        let period_us = self.period_us.unsigned_abs();
        let budget = sent * period_us / 8 / 1_000_000;
        let picture = shards::fitting(
            usize::try_from(budget).unwrap_or(usize::MAX),
            self.overhead(),
            self.shard,
        );
        picture as u64 * 8 * 1_000_000 / period_us
    }

    fn got_through(&self) -> Option<u64> {
        let &(_, _, from, _) = self.through.front()?;
        let &(_, _, to, _) = self.through.back()?;
        let took = to.checked_sub(from).filter(|took| *took > 0)?;
        let bytes: u64 = self
            .through
            .iter()
            .skip(1)
            .map(|&(_, _, _, bytes)| u64::from(bytes))
            .sum();
        Some(bytes * 8 * 1_000_000 / took)
    }

    fn rise(&mut self, bytes: u32, now: Instant) {
        let cut = self
            .cut
            .filter(|(at, _)| now.duration_since(*at) < CUT_REMEMBERED_FOR);
        if cut.is_some_and(|(at, _)| now.duration_since(at) < STILL_AFTER_CUT)
            || now.duration_since(self.last_rise) < RISE_EVERY
        {
            return;
        }
        self.last_rise = now;
        let carried = f64::from(bytes) * 8.0 * 1e6 / self.period_us as f64;
        let near = cut.filter(|(_, took)| {
            let took = *took as f64;
            let bits = self.bits as f64;
            bits >= took * NEAR_UNDER && bits <= took * NEAR_OVER && carried <= took * NEAR_OVER
        });
        let raised = match near {
            Some((_, took)) => self.bits + (took as f64 * RISE_NEAR) as u64,
            None => (self.bits as f64 * RISE_FAR) as u64,
        };
        self.bits = (raised + 1).min(self.most);
    }

    fn count_losses(&mut self, report: &Report, now: Instant) {
        let got = report.shards_got.saturating_sub(self.last_got);
        let lost = report.shards_lost.saturating_sub(self.last_lost);
        let given_up = report.shards_given_up.saturating_sub(self.last_given_up);
        (self.last_got, self.last_lost, self.last_given_up) = (
            report.shards_got,
            report.shards_lost,
            report.shards_given_up,
        );
        self.losses
            .push_back((now, got, if self.queueing { 0 } else { lost }));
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
        if share(given_up, got) > SHARDS_GIVEN_UP_TOO_MANY {
            self.loss_cut(now);
        }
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

    const START: u64 = 20_000_000;
    const PERIOD: Duration = Duration::from_micros(11_111);
    const SHARD: usize = shards::SHARD_BYTES;
    const QUEUE_US: f64 = 50_000.0;

    struct Link {
        start: Instant,
        sent: u32,
        free_us: f64,
        base_us: f64,
        got: u64,
        lost: u64,
    }

    impl Link {
        fn new() -> Self {
            Self {
                start: Instant::now(),
                sent: 0,
                free_us: 0.0,
                base_us: 1500.0,
                got: 0,
                lost: 0,
            }
        }

        /// Sends the next picture, of the rate's share up to what the content
        /// needs, `jitter_us` added to when it arrives; what the client says.
        fn send(
            &mut self,
            rate: &RateControl,
            capacity: f64,
            needs: u64,
            jitter_us: f64,
        ) -> (Report, Instant) {
            let at_us = f64::from(self.sent) * PERIOD.as_micros() as f64;
            let bytes = (rate.bits() / 90).min(needs) / 8;
            let (originals, recovery) = shards::counts(bytes as usize, rate.overhead(), SHARD);
            let each = shards::sent_bytes(bytes as usize, rate.overhead(), SHARD) as f64
                / (originals + recovery) as f64;
            let starts = self.free_us.max(at_us);
            let room = (QUEUE_US - (starts - at_us)) * capacity / 8e6;
            let came = ((room / each).floor().max(0.0) as usize).min(originals + recovery);
            let number = self.sent;
            self.sent += 1;
            let sent = came as f64 * each;
            let pace = rate.bits() as f64 * 4.0;
            let sending_us = sent * 8.0 / pace * 1e6;
            let on_link_us = sent * 8.0 / capacity * 1e6;
            let done = (starts + on_link_us).max(at_us + sending_us);
            self.free_us = done;
            let first_came = starts + self.base_us + jitter_us + each * 8.0 / capacity * 1e6;
            let last_came = done + self.base_us + jitter_us;
            self.got += came as u64;
            self.lost += (originals + recovery - came) as u64;
            let whole = came >= originals;
            let report = Report {
                good: whole.then_some(number),
                lost: (!whole).then_some(number),
                shards_got: self.got,
                shards_lost: self.lost,
                arrival: (came > 0).then(|| Arrival {
                    number,
                    first_sent_us: at_us as u64 + 1_000_000,
                    first_came_us: first_came as u64 + 5_000_000,
                    last_came_us: last_came as u64 + 5_000_000,
                    bytes: u32::try_from(bytes).unwrap(),
                    shards: u16::try_from(came).unwrap(),
                }),
                ..Report::default()
            };
            let heard = self.start + Duration::from_micros((last_came + self.base_us) as u64);
            (report, heard)
        }
    }

    fn run(
        rate: &mut RateControl,
        link: &mut Link,
        pictures: u32,
        capacity: f64,
        jitter: impl Fn(u32) -> f64,
    ) -> Vec<u64> {
        (0..pictures)
            .map(|at| {
                let (report, heard) = link.send(rate, capacity, u64::MAX, jitter(at));
                rate.report(&report, heard);
                rate.bits()
            })
            .collect()
    }

    #[test]
    fn a_link_with_room_raises_the_rate_to_the_most_in_seconds() {
        let mut link = Link::new();
        let mut rate = RateControl::new(START, START * 2, PERIOD, SHARD, link.start);
        let bits = run(&mut rate, &mut link, 180, 200e6, |_| 0.0);
        assert_eq!(bits.last(), Some(&(START * 2)));
    }

    #[test]
    fn a_link_cut_to_a_third_is_followed_within_a_few_pictures() {
        let mut link = Link::new();
        let mut rate = RateControl::new(START, START * 2, PERIOD, SHARD, link.start);
        run(&mut rate, &mut link, 270, 120e6, |_| 0.0);
        assert_eq!(rate.bits(), START * 2);
        let capacity = START as f64 * 2.0 / 3.0;
        let bits = run(&mut rate, &mut link, 30, capacity, |_| 0.0);
        let under = bits.iter().position(|&bits| (bits as f64) < capacity);
        // Three pictures overrun before the cut, and those queued before it
        // was heard of take a few more to arrive.
        assert!(under.is_some_and(|at| at <= 6), "{bits:?}");
        // And it stays under while the queue drains.
        let bits = run(&mut rate, &mut link, 90, capacity, |_| 0.0);
        assert!(
            bits.iter().all(|&bits| (bits as f64) < capacity * 1.05),
            "{bits:?}"
        );
    }

    #[test]
    fn a_link_thinner_than_a_few_megabits_is_followed_down_too() {
        let start = 4_500_000;
        let mut link = Link::new();
        let mut rate = RateControl::new(start, start * 2, PERIOD, SHARD, link.start);
        let capacity = 1.5e6;
        run(&mut rate, &mut link, 90, capacity, |_| 0.0);
        let bits = run(&mut rate, &mut link, 90, capacity, |_| 0.0);
        assert!(
            bits.iter().all(|&bits| (bits as f64) < capacity),
            "{bits:?}"
        );
    }

    #[test]
    fn small_pictures_filling_a_thin_link_are_cut_to_what_their_shards_take_of_it() {
        let start = 4_500_000;
        let mut link = Link::new();
        let mut rate = RateControl::new(start, start * 2, PERIOD, SHARD, link.start);
        let capacity = 1.2e6;
        // A window moving, its pictures under a shard each, which go with a
        // recovery shard: twice their bytes. Over the last second, as the
        // rate rises to the link and is cut again.
        let mut sent = 0.0;
        for at in 0..360 {
            let (report, heard) = link.send(&rate, capacity, 900 * 8, 0.0);
            rate.report(&report, heard);
            if at >= 270 {
                let picture = (rate.bits() / 90 / 8) as usize;
                sent += shards::sent_bytes(picture, rate.overhead(), SHARD) as f64 * 8.0;
            }
        }
        assert!(
            (capacity * 0.6..capacity).contains(&sent),
            "{} bits a second of pictures, {sent} sent",
            rate.bits()
        );
    }

    #[test]
    fn a_link_too_thin_for_any_picture_to_come_whole_is_followed_down() {
        let mut link = Link::new();
        let mut rate = RateControl::new(START, START, PERIOD, SHARD, link.start);
        run(&mut rate, &mut link, 90, 200e6, |_| 0.0);
        // Under a third of the rate: pictures of many shards lose most of
        // them once the queue is full, and none comes whole.
        let capacity = START as f64 / 3.5;
        let bits = run(&mut rate, &mut link, 45, capacity, |_| 0.0);
        assert!(
            bits.iter().skip(20).all(|&bits| (bits as f64) < capacity),
            "{bits:?}"
        );
    }

    #[test]
    fn arrivals_spread_by_a_few_milliseconds_never_cut_the_rate() {
        let mut link = Link::new();
        let mut rate = RateControl::new(START, START * 2, PERIOD, SHARD, link.start);
        // Up to four milliseconds late, in no order.
        let bits = run(&mut rate, &mut link, 900, 200e6, |at| {
            f64::from(at * 37 % 41) * 100.0
        });
        assert!(bits.windows(2).all(|pair| pair[1] >= pair[0]), "{bits:?}");
        assert_eq!(rate.bits(), START * 2);
    }

    #[test]
    fn after_a_cut_the_rate_comes_back_near_it_slowly() {
        let mut link = Link::new();
        let mut rate = RateControl::new(START, START * 4, PERIOD, SHARD, link.start);
        let capacity = START as f64 * 1.5;
        run(&mut rate, &mut link, 900, capacity, |_| 0.0);
        // Over ten seconds it stays near what the link takes, never far over.
        let bits = run(&mut rate, &mut link, 900, capacity, |_| 0.0);
        let mean = bits.iter().sum::<u64>() as f64 / bits.len() as f64;
        assert!(mean > capacity * 0.6 && mean < capacity, "{mean}");
        assert!(
            bits.iter().all(|&bits| (bits as f64) < capacity * 1.2),
            "{bits:?}"
        );
    }

    #[test]
    fn a_link_back_whole_after_a_step_down_is_taken_up_again_in_seconds() {
        let mut link = Link::new();
        let mut rate = RateControl::new(START, START * 2, PERIOD, SHARD, link.start);
        run(&mut rate, &mut link, 270, 120e6, |_| 0.0);
        let thin = START as f64 / 6.0;
        run(&mut rate, &mut link, 270, thin, |_| 0.0);
        assert!((rate.bits() as f64) < thin, "{}", rate.bits());
        let bits = run(&mut rate, &mut link, 720, 120e6, |_| 0.0);
        assert_eq!(bits.last(), Some(&(START * 2)), "{bits:?}");
    }

    #[test]
    fn shards_a_full_link_drops_send_no_more_recovery_shards() {
        let start = 4_500_000;
        let mut link = Link::new();
        let mut rate = RateControl::new(start, start * 2, PERIOD, SHARD, link.start);
        run(&mut rate, &mut link, 270, 120e6, |_| 0.0);
        let thin = 1e6;
        let mut sent = 0.0;
        for at in 0..270 {
            let (report, heard) = link.send(&rate, thin, 5_000 * 8, 0.0);
            rate.report(&report, heard);
            assert_eq!(rate.overhead(), CALM, "picture {at}");
            if at >= 90 {
                let picture = (rate.bits() / 90).min(5_000 * 8) as usize / 8;
                sent += shards::sent_bytes(picture, rate.overhead(), SHARD) as f64 * 8.0 / 2.0;
            }
        }
        assert!(sent < thin, "{sent} bits a second sent");
    }

    #[test]
    fn the_encoder_hears_of_falls_at_once_and_of_rises_gathered() {
        let now = Instant::now();
        let mut rate = RateControl::new(START, START * 2, PERIOD, SHARD, now);
        assert_eq!(rate.tell_encoder(now), None);
        rate.bits = START * 105 / 100;
        assert_eq!(rate.tell_encoder(now + TELL_RISES_EVERY), None);
        rate.bits = START * 12 / 10;
        assert_eq!(rate.tell_encoder(now), None, "not so soon after the last");
        assert_eq!(
            rate.tell_encoder(now + TELL_RISES_EVERY),
            Some(START * 12 / 10)
        );
        rate.bits = START;
        assert_eq!(rate.tell_encoder(now + TELL_RISES_EVERY), Some(START));
    }

    fn losses(got: u64, lost: u64, given_up: u64) -> Report {
        Report {
            shards_got: got,
            shards_lost: lost,
            shards_given_up: given_up,
            ..Report::default()
        }
    }

    #[test]
    fn pictures_given_up_on_cut_the_rate_and_send_more_to_recover_from() {
        let now = Instant::now();
        let mut rate = RateControl::new(START, START * 2, PERIOD, SHARD, now);
        assert_eq!(rate.overhead(), CALM);
        rate.report(&losses(90, 10, 10), now);
        assert!(rate.bits() < START);
        assert_eq!(rate.overhead(), LOSSY);
    }

    #[test]
    fn recovery_shards_go_back_to_calm_once_nothing_is_lost_for_a_while() {
        let mut now = Instant::now();
        let mut rate = RateControl::new(START, START * 2, PERIOD, SHARD, now);
        rate.report(&losses(90, 10, 10), now);
        assert_eq!(rate.overhead(), LOSSY);
        for at in 1..=300 {
            now += PERIOD;
            rate.report(&losses(90 + at * 30, 10, 10), now);
        }
        assert_eq!(rate.overhead(), CALM);
    }

    #[test]
    fn shards_lost_and_made_up_for_send_more_to_recover_from_without_cutting() {
        let now = Instant::now();
        let mut rate = RateControl::new(START, START * 2, PERIOD, SHARD, now);
        rate.report(
            &Report {
                shards_repaired: 5,
                ..losses(95, 5, 0)
            },
            now,
        );
        assert_eq!(rate.bits(), START);
        assert_eq!(rate.overhead(), LOSSY);
    }

    #[test]
    fn a_small_picture_goes_with_one_recovery_shard_until_shards_are_lost() {
        let now = Instant::now();
        let mut rate = RateControl::new(START, START * 2, PERIOD, SHARD, now);
        assert_eq!(shards::counts(300, rate.overhead(), SHARD), (1, 1));
        rate.report(&losses(100, 5, 0), now);
        assert_eq!(shards::counts(300, rate.overhead(), SHARD), (1, 2));
    }

    #[test]
    fn it_never_goes_below_what_shows_a_picture_at_all() {
        let mut now = Instant::now();
        let mut rate = RateControl::new(START, START, PERIOD, SHARD, now);
        for _ in 0..200 {
            now += CALM_AFTER_LOSS_CUT;
            rate.lost_a_picture(now);
        }
        assert_eq!(rate.bits(), LEAST_BITS);
    }

    #[test]
    fn sparse_jittery_pictures_do_not_collapse_the_rate() {
        let start = Instant::now();
        let period = Duration::from_micros(8_333);
        let mut rate = RateControl::new(START, START * 2, period, SHARD, start);
        let mut now = start;
        for at in 0..30_u32 {
            // 10 Hz sparse updates (100 ms apart) with 10 ms jitter spikes.
            let sent_us = u64::from(at) * 100_000 + 1_000_000;
            let jitter_us = if at == 0 { 0 } else { 10_000 };
            let came_us = sent_us + 2_000 + jitter_us;
            let report = Report {
                good: Some(at),
                shards_got: u64::from(at + 1) * 5,
                arrival: Some(Arrival {
                    number: at,
                    first_sent_us: sent_us,
                    first_came_us: came_us,
                    last_came_us: came_us + 500,
                    bytes: 4_000,
                    shards: 5,
                }),
                ..Report::default()
            };
            now += Duration::from_millis(100);
            rate.report(&report, now);
        }
        assert!(rate.bits() >= START, "{}", rate.bits());
    }

    #[test]
    fn low_motion_recovers_after_a_cut_without_waiting_ten_seconds() {
        let mut link = Link::new();
        let mut rate = RateControl::new(START, START * 2, PERIOD, SHARD, link.start);
        run(&mut rate, &mut link, 90, 120e6, |_| 0.0);
        let thin = START as f64 / 6.0;
        run(&mut rate, &mut link, 180, thin, |_| 0.0);
        let after_cut = rate.bits();
        assert!((after_cut as f64) < thin);
        // Link recovers, content only needs 5 Mbit/s: rate still climbs past
        // the old cut quickly instead of stalling near it for ten seconds.
        for _ in 0..580 {
            let (report, heard) = link.send(&rate, 120e6, 5_000_000 / 90, 0.0);
            rate.report(&report, heard);
        }
        assert!(rate.bits() > START, "{}", rate.bits());
    }

    #[test]
    fn a_transient_wifi_pause_flushing_in_a_burst_does_not_cut_the_rate() {
        let start = Instant::now();
        let period = Duration::from_micros(8_333);
        let mut rate = RateControl::new(START, START * 2, period, SHARD, start);
        let mut now = start;
        // Baseline frame establishing shortest delay.
        rate.report(
            &Report {
                good: Some(0),
                shards_got: 8,
                arrival: Some(Arrival {
                    number: 0,
                    first_sent_us: 1_000_000,
                    first_came_us: 5_002_000,
                    last_came_us: 5_002_500,
                    bytes: 8_000,
                    shards: 8,
                }),
                ..Report::default()
            },
            now,
        );
        // 45 ms radio pause: 6 frames arrive together in one burst with
        // strictly decreasing queue delay (45 -> 37 -> 28 -> 20 -> 12 -> 4 ms).
        let burst_came = 5_055_000_u64;
        for i in 1..=6_u32 {
            let sent = 1_000_000 + u64::from(i) * 8_333;
            now += Duration::from_millis(8);
            rate.report(
                &Report {
                    good: Some(i),
                    shards_got: u64::from(i + 1) * 8,
                    arrival: Some(Arrival {
                        number: i,
                        first_sent_us: sent,
                        first_came_us: burst_came + u64::from(i) * 50,
                        last_came_us: burst_came + u64::from(i) * 50 + 200,
                        bytes: 8_000,
                        shards: 8,
                    }),
                    ..Report::default()
                },
                now,
            );
        }
        assert!(rate.bits() >= START, "{}", rate.bits());
    }

    #[test]
    fn skipped_pictures_across_a_stall_do_not_collapse_the_rate() {
        let start = Instant::now();
        let period = Duration::from_micros(8_333);
        let mut rate = RateControl::new(START, START * 2, period, SHARD, start);
        let mut now = start;
        let report_at = |number, sent_us, first_came_us, last_came_us, bytes| Report {
            good: Some(number),
            shards_got: u64::from(number + 1) * 4,
            arrival: Some(Arrival {
                number,
                first_sent_us: sent_us,
                first_came_us,
                last_came_us,
                bytes,
                shards: 4,
            }),
            ..Report::default()
        };
        rate.report(&report_at(0, 1_000_000, 5_002_000, 5_002_500, 8_000), now);
        // Three overrunning reports with unreported gaps between them: rate
        // steps down gently instead of dividing one small frame by the gap.
        for (idx, (num, sent, came, bytes)) in [
            (1, 1_008_333, 5_045_000, 10_000),
            (10, 1_083_333, 5_140_000, 1_200),
            (20, 1_166_666, 5_235_000, 1_200),
        ]
        .into_iter()
        .enumerate()
        {
            now += Duration::from_millis(80 * (idx as u64 + 1));
            rate.report(&report_at(num, sent, came, came + 300, bytes), now);
        }
        assert!(rate.bits() >= START / 2, "{}", rate.bits());
    }
}
