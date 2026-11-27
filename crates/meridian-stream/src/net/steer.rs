//! Keeps pictures arriving just before the client's display takes them: the
//! PC's display is moved to where pictures committed here wait the least for the
//! screen, as they are spread by what they go through on the way.
//!
//! Nothing here is told how long the compositor needs before a refresh, as that
//! differs for each of them and with what they have to draw. A picture that came
//! too late shows it: it waits a refresh, less how late it was, more than it
//! would have had to.
//!
//! The period sent is measured from the times pictures were shown. The one a
//! compositor tells comes from the display's mode, a few microseconds off what
//! its panel does, which would take the PC's display round a whole refresh in
//! under a minute.

use std::time::{Duration, Instant};

use super::wire::{Reader, STEER};

const EVERY: Duration = Duration::from_secs(2);
const FEWEST: usize = 40;
const MARGIN_US: i64 = 500;
/// One picture may come too late for the place chosen in this many refreshes: a
/// place that no picture misses at all is often much later than need be. Each
/// one shows the picture before it a refresh longer, so this keeps that under
/// 10 ms a second at any rate and however many refreshes a picture takes.
const REFRESHES_A_STRAGGLER: u64 = 100;
const MOST_AT_ONCE_US: i64 = 3000;
/// What is known of the compositor's need is forgotten this fast, for it to be
/// found again should it have become less.
const FORGOTTEN_A_STEP_US: i64 = 2;
const STALE_GAP_US: i64 = 60_000_000;

/// What to tell the PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Steer {
    pub period_ns: u32,
    /// How much later the PC's display is to show frames, or if less than none,
    /// sooner.
    pub shift_ns: i32,
}

impl Steer {
    pub fn datagram(self) -> Vec<u8> {
        let mut out = vec![STEER];
        out.extend_from_slice(&self.period_ns.to_le_bytes());
        out.extend_from_slice(&self.shift_ns.to_le_bytes());
        out
    }

    pub fn read(plain: &[u8]) -> Option<Self> {
        let mut reader = Reader(plain);
        if reader.u8()? != STEER {
            return None;
        }
        Some(Self {
            period_ns: reader.u32()?,
            shift_ns: reader.u32()?.cast_signed(),
        })
    }
}

/// What the last while of pictures came to.
#[derive(Debug)]
pub struct Steering {
    from: Instant,
    refreshes: Option<u32>,
    period_ns: u32,
    waits_us: Vec<i64>,
    need_us: i64,
    measured_from_us: Option<i64>,
    last_shown_us: i64,
    told_period_ns: u32,
    measured_period_ns: f64,
}

fn time_to_spare(waits: &[i64], need: i64, period: i64, refreshes: u64) -> Option<i64> {
    let mut spare: Vec<i64> = waits
        .iter()
        .map(|&wait| (wait - need).rem_euclid(period))
        .collect();
    spare.sort_unstable();
    let count = spare.len();
    let stragglers = usize::try_from(refreshes / REFRESHES_A_STRAGGLER)
        .unwrap_or(usize::MAX)
        .min(count.saturating_sub(1));
    let (quiet, first) = (0..count)
        .map(|from| {
            let to = from + stragglers + 1;
            let past = if to < count { 0 } else { period };
            let first = spare[to % count];
            (first + past - spare[from], first)
        })
        .max()?;
    (quiet >= 2 * MARGIN_US).then_some(first)
}

fn move_for(spare: i64, period: i64) -> i64 {
    if (MARGIN_US..=2 * MARGIN_US).contains(&spare) {
        return 0;
    }
    let aim = MARGIN_US * 3 / 2;
    let later = (spare - aim + period / 2).rem_euclid(period) - period / 2;
    if later > 0 { later / 2 } else { later }.clamp(-MOST_AT_ONCE_US, MOST_AT_ONCE_US)
}

/// How many refreshes of a display at `panel_millihertz` a picture every
/// `millihertz` takes, if it comes to a whole number.
pub fn refreshes_a_picture(panel_millihertz: u32, millihertz: u32) -> Option<u32> {
    let refreshes = (f64::from(panel_millihertz) / f64::from(millihertz.max(1))).round();
    let fits = (f64::from(panel_millihertz) / refreshes / f64::from(millihertz) - 1.0).abs() < 0.01;
    (refreshes >= 1.0 && fits).then_some(refreshes as u32)
}

impl Steering {
    /// For pictures every so many `refreshes` of the display.
    pub fn new(now: Instant, refreshes: Option<u32>) -> Self {
        Self {
            from: now,
            refreshes,
            period_ns: 0,
            waits_us: Vec::new(),
            need_us: 0,
            measured_from_us: None,
            last_shown_us: 0,
            told_period_ns: 0,
            measured_period_ns: 0.0,
        }
    }

    /// Discards samples collected before a pause or hide.
    pub fn reset(&mut self, now: Instant) {
        self.from = now;
        self.waits_us.clear();
        self.measured_from_us = None;
    }

    /// A picture committed `took_us` before it went on the display at
    /// `shown_us`, which is told to refresh every `period_ns`; zero for one
    /// with no such thing.
    pub fn shown(&mut self, took_us: i64, shown_us: i64, period_ns: u32) {
        if period_ns != self.told_period_ns {
            self.told_period_ns = period_ns;
            self.measured_period_ns = f64::from(period_ns);
            self.measured_from_us = None;
        }
        if self.measured_from_us.is_some()
            && (shown_us < self.last_shown_us || shown_us - self.last_shown_us > STALE_GAP_US)
        {
            self.measured_from_us = None;
        }
        self.period_ns = period_ns;
        self.measured_from_us.get_or_insert(shown_us);
        self.last_shown_us = shown_us;
        if took_us >= 0 {
            self.waits_us.push(took_us);
        }
    }

    fn measure(&mut self) -> u32 {
        let Some(from) = self.measured_from_us else {
            return self.period_ns;
        };
        let nanos = (self.last_shown_us - from) as f64 * 1000.0;
        let refreshes = (nanos / self.measured_period_ns).round();
        if refreshes >= 1.0 {
            self.measured_period_ns = nanos / refreshes;
        }
        self.measured_period_ns.round() as u32
    }

    /// What a picture has lately been seen to need, from commit to the screen.
    pub fn need_us(&self) -> i64 {
        self.need_us
    }

    /// What to tell the PC, once enough has been seen.
    pub fn due(&mut self, now: Instant) -> Option<Steer> {
        let looked = now.duration_since(self.from);
        if looked < EVERY {
            return None;
        }
        self.from = now;
        let waits = std::mem::take(&mut self.waits_us);
        let refreshes = self.refreshes?;
        if waits.len() < FEWEST || self.period_ns == 0 {
            return None;
        }
        let period_ns = self.measure();
        let period = i64::from(period_ns) / 1000;
        let seen = u64::try_from(looked.as_micros() / u128::from(period.unsigned_abs().max(1)))
            .unwrap_or(u64::MAX);
        let mut sorted = waits.clone();
        sorted.sort_unstable();
        let shortest = *sorted.first()?;
        let stragglers = usize::try_from(seen / REFRESHES_A_STRAGGLER)
            .unwrap_or(usize::MAX)
            .min(sorted.len().saturating_sub(1));
        let longest = sorted[..sorted.len() - stragglers]
            .iter()
            .copied()
            .rfind(|&wait| wait < period * 2)
            .unwrap_or(0);
        let need = (self.need_us - FORGOTTEN_A_STEP_US)
            .max(longest - period)
            .clamp(0, shortest.max(0));
        self.need_us = need;
        let later =
            time_to_spare(&waits, need, period, seen).map_or(0, |spare| move_for(spare, period));
        Some(Steer {
            period_ns: period_ns.saturating_mul(refreshes),
            shift_ns: i32::try_from(later * 1000).unwrap_or(0),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD: u32 = 11_111_000;
    const PERIOD_US: i64 = 11_111;

    #[test]
    fn nothing_comes_before_a_second_has_passed() {
        let start = Instant::now();
        let mut steering = Steering::new(start, Some(1));
        steering.shown(5000, 0, PERIOD);
        assert_eq!(steering.due(start + EVERY / 2), None);
    }

    #[test]
    fn too_few_pictures_say_nothing() {
        let start = Instant::now();
        let mut steering = Steering::new(start, Some(1));
        for _ in 0..FEWEST - 1 {
            steering.shown(9000, 0, PERIOD);
        }
        assert_eq!(steering.due(start + EVERY), None);
    }

    #[test]
    fn a_display_with_no_period_is_not_steered() {
        let start = Instant::now();
        let mut steering = Steering::new(start, Some(1));
        for _ in 0..90 {
            steering.shown(5000, 0, 0);
        }
        assert_eq!(steering.due(start + EVERY), None);
    }

    fn waits_at(phase: i64, spread: i64, need: i64) -> Vec<i64> {
        (0..90)
            .map(|at| {
                // Evenly over the spread, in no order.
                let late = (at * 37 % 90) * spread / 90;
                need + (phase - late - need).rem_euclid(PERIOD_US)
            })
            .collect()
    }

    fn show(steering: &mut Steering, waits: &[i64], shown_us: i64) -> i64 {
        let mut at = shown_us;
        for &wait in waits {
            steering.shown(wait, at, PERIOD);
            at += PERIOD_US;
        }
        at
    }

    fn settle_with(start_phase: i64, waits: impl Fn(i64) -> Vec<i64>) -> (i64, i64, Vec<i32>) {
        let mut now = Instant::now();
        let mut steering = Steering::new(now, Some(1));
        let mut phase = start_phase;
        let mut shifts = Vec::new();
        let mut at = 0;
        for _ in 0..40 {
            at = show(&mut steering, &waits(phase), at);
            now += EVERY;
            if let Some(steer) = steering.due(now) {
                phase -= i64::from(steer.shift_ns) / 1000;
                shifts.push(steer.shift_ns);
            }
        }
        let longest = waits(phase).into_iter().max().unwrap();
        (phase, longest, shifts)
    }

    fn settle(start_phase: i64, spread: i64, need: i64) -> (i64, i64, Vec<i32>) {
        settle_with(start_phase, |phase| waits_at(phase, spread, need))
    }

    #[test]
    fn it_settles_with_all_pictures_as_late_as_can_be_from_anywhere() {
        const NEED: i64 = 2000;
        const SPREAD: i64 = 6000;
        for start in [0, 2500, 5000, 7500, 10_000] {
            let (_, longest, shifts) = settle(start, SPREAD, NEED);
            assert!(
                longest <= NEED + SPREAD + 3 * MARGIN_US,
                "from {start}: the longest wait is {longest}, after {shifts:?}"
            );
        }
    }

    #[test]
    fn it_stays_still_once_settled() {
        let (_, _, shifts) = settle(5000, 6000, 2000);
        assert!(shifts[20..].iter().all(|&shift| shift == 0), "{shifts:?}");
    }

    #[test]
    fn a_few_pictures_coming_late_do_not_move_it() {
        const NEED: i64 = 2000;
        let waits = |phase| {
            let mut waits = waits_at(phase, 3000, NEED);
            // One picture in a hundred, held up by something on its way.
            waits[10] = NEED + (phase - 8000 - NEED).rem_euclid(PERIOD_US);
            waits
        };
        let (_, longest, shifts) = settle_with(5000, waits);
        assert!(shifts[20..].iter().all(|&shift| shift == 0), "{shifts:?}");
        assert!(longest < NEED + 3000 + PERIOD_US, "{longest}");
    }

    /// What `count` pictures over `refreshes` have to spare: a bunch with 6 to
    /// 8 ms each, and `late` of them come 2 ms after the last of it.
    fn spare_with(count: usize, late: usize, refreshes: u64) -> Option<i64> {
        let bunch = i64::try_from(count - late).unwrap();
        let waits: Vec<i64> = (0..bunch)
            .map(|at| 6000 + at * 2000 / bunch)
            .chain(std::iter::repeat_n(4000, late))
            .collect();
        time_to_spare(&waits, 0, PERIOD_US, refreshes)
    }

    #[test]
    fn a_picture_may_come_too_late_once_a_hundred_refreshes() {
        // Two seconds at 90 Hz: one late picture is let go, not two or three.
        assert_eq!(spare_with(180, 1, 180), Some(6000));
        assert_eq!(spare_with(180, 2, 180), Some(4000));
        assert_eq!(spare_with(180, 3, 180), Some(4000));
        // Half as many pictures over as many refreshes: still one.
        assert_eq!(spare_with(90, 1, 180), Some(6000));
        // Two seconds at 144 Hz: two, not three.
        assert_eq!(spare_with(288, 2, 288), Some(6000));
        assert_eq!(spare_with(288, 3, 288), Some(4000));
    }

    #[test]
    fn a_spread_too_wide_to_fit_in_a_refresh_does_not_move_it() {
        let (_, _, shifts) = settle(5000, PERIOD_US * 2, 2000);
        assert!(shifts.iter().all(|&shift| shift == 0), "{shifts:?}");
    }

    #[test]
    fn a_drifting_clock_is_followed() {
        const NEED: i64 = 2000;
        const SPREAD: i64 = 4000;
        let mut now = Instant::now();
        let mut steering = Steering::new(now, Some(1));
        let mut phase = NEED + SPREAD + 2000;
        let mut at = 0;
        let mut longest = Vec::new();
        for _ in 0..200 {
            // The PC's clock 50 parts in a million fast: pictures come sooner
            // each time.
            phase += 100;
            let waits = waits_at(phase, SPREAD, NEED);
            longest.push(waits.iter().copied().max().unwrap());
            at = show(&mut steering, &waits, at);
            now += EVERY;
            if let Some(steer) = steering.due(now) {
                phase -= i64::from(steer.shift_ns) / 1000;
            }
        }
        let settled = &longest[20..];
        assert!(
            settled
                .iter()
                .all(|&most| most <= NEED + SPREAD + 3 * MARGIN_US),
            "{settled:?}"
        );
    }

    #[test]
    fn the_period_sent_is_the_one_the_display_keeps() {
        const KEPT_NS: i64 = 11_108_500;
        let mut now = Instant::now();
        let mut steering = Steering::new(now, Some(1));
        let mut refreshes = 0;
        let mut sent = 0;
        for _ in 0..10 {
            for _ in 0..180 {
                steering.shown(5000, refreshes * KEPT_NS / 1000, PERIOD);
                refreshes += 1;
            }
            now += EVERY;
            sent = steering.due(now).unwrap().period_ns;
        }
        assert!((i64::from(sent) - KEPT_NS).abs() < 20, "{sent}");
    }

    #[test]
    fn a_rate_fitting_the_refreshes_is_kept_in_step_and_another_is_not() {
        assert_eq!(refreshes_a_picture(90_050, 90_000), Some(1));
        assert_eq!(refreshes_a_picture(120_000, 60_000), Some(2));
        assert_eq!(refreshes_a_picture(90_000, 60_000), None);
        let start = Instant::now();
        let mut steering = Steering::new(start, Some(2));
        let mut at = 0;
        for _ in 0..90 {
            steering.shown(5000, at, PERIOD);
            at += PERIOD_US * 2;
        }
        let steer = steering.due(start + EVERY).unwrap();
        assert_eq!(steer.period_ns, PERIOD * 2);
        let mut free = Steering::new(start, None);
        for _ in 0..90 {
            free.shown(5000, 0, PERIOD);
        }
        assert_eq!(free.due(start + EVERY), None);
    }

    #[test]
    fn a_steer_comes_back_as_it_went() {
        let steer = Steer {
            period_ns: PERIOD,
            shift_ns: -1500,
        };
        assert_eq!(Steer::read(&steer.datagram()), Some(steer));
        assert_eq!(Steer::read(&[0; 9]), None);
    }

    #[test]
    fn a_single_two_refresh_hitch_does_not_inflate_need() {
        let start = Instant::now();
        let mut steering = Steering::new(start, Some(1));
        let mut at = 0;
        for i in 0..90 {
            let wait = if i == 40 { PERIOD_US * 2 + 2000 } else { 5000 };
            steering.shown(wait, at, PERIOD);
            at += PERIOD_US;
        }
        assert!(steering.due(start + EVERY).is_some());
        assert_eq!(steering.need_us(), 0);
    }
}
