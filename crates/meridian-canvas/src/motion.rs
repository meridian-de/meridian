//! Where an animated channel is at a time: what the compositor draws, and
//! what a client works out from the time a commit's animations started.

use std::time::{Duration, Instant};

use meridian_motion::{Animated, Leap, Shake, Sine, Spring, Sweep, Wave};

use crate::{Animation, Curve};

const NEAR: f64 = 0.001;
const DECAY_PIXEL_REST: f64 = 0.5;

/// How many of a finger's places are kept: more than come in a frame's
/// lead and the time between two of them together.
const PLACES: usize = 8;
/// A finger's places nearer than this come many a frame, the newest young
/// enough as it is; further apart, it moves too seldom to tell its path.
const NEAREST: Duration = Duration::from_millis(2);
const FURTHEST: Duration = Duration::from_millis(40);
const FORESEEN: Duration = Duration::from_millis(8);
/// How long the refreshes a finger is drawn for are looked back on for the
/// time to draw it at, as far as a frame's lead looks back.
const LATELY: Duration = Duration::from_secs(1);

/// An animation of each value of a channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    parts: [Part; 4],
    count: usize,
    cookie: u32,
    curve: Curve,
    target: [f32; 4],
    from: [f32; 4],
    hand: Option<Hand>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Hand {
    places: [Place; PLACES],
    count: usize,
    lately: Option<Lately>,
}

type Place = (Instant, [f32; 4]);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Lately {
    since: Instant,
    longest: Duration,
    before: Duration,
}

/// How long after its newest place a finger drawn `longest` before each
/// refresh, its places `apart`, rests: once two more would have come
/// since it was drawn there.
fn rest_after(longest: Duration, apart: Duration) -> Duration {
    longest.max(apart / 2) + apart * 2
}

impl Hand {
    fn new(at: Instant, place: [f32; 4]) -> Self {
        Self {
            places: [(at, place); PLACES],
            count: 1,
            lately: None,
        }
    }

    fn push(&mut self, at: Instant, place: [f32; 4]) {
        if at < self.places[self.count - 1].0 {
            *self = Self::new(at, place);
            return;
        }
        if self.count == PLACES {
            self.places.copy_within(1.., 0);
            self.count -= 1;
        }
        self.places[self.count] = (at, place);
        self.count += 1;
    }

    fn last_two(&self) -> Option<(Place, Place, Duration)> {
        let newest = self.places[self.count - 1];
        let before = self.places[self.count.checked_sub(2)?];
        Some((newest, before, newest.0.saturating_duration_since(before.0)))
    }

    fn delay(&self, shown: Instant) -> Option<Duration> {
        let ((newest_at, _), _, apart) = self.last_two()?;
        Some(
            shown
                .saturating_duration_since(newest_at)
                .saturating_sub(apart / 2),
        )
    }

    fn longest(&self, shown: Instant) -> Duration {
        self.lately.map_or(Duration::ZERO, |lately| {
            let since = shown.saturating_duration_since(lately.since);
            if since >= LATELY * 2 {
                Duration::ZERO
            } else if since >= LATELY {
                lately.longest
            } else {
                lately.longest.max(lately.before)
            }
        })
    }

    fn behind(&self, shown: Instant) -> Option<Duration> {
        let ((newest_at, _), _, apart) = self.last_two()?;
        let longest = self.longest(shown);
        let resting = shown.saturating_duration_since(newest_at) > rest_after(longest, apart);
        if resting || !(NEAREST..=FURTHEST).contains(&apart) {
            return None;
        }
        Some(longest.max(self.delay(shown)?))
    }

    fn drawn_at(&mut self, shown: Instant) {
        let Some(delay) = self.behind(shown).and(self.delay(shown)) else {
            self.lately = None;
            return;
        };
        self.lately = Some(match self.lately {
            Some(lately) if shown.saturating_duration_since(lately.since) < LATELY => Lately {
                longest: lately.longest.max(delay),
                ..lately
            },
            Some(lately) => Lately {
                since: shown,
                longest: delay,
                before: lately.longest,
            },
            None => Lately {
                since: shown,
                longest: delay,
                before: Duration::ZERO,
            },
        });
    }

    fn at(&self, shown: Instant) -> Option<[f32; 4]> {
        let delay = self.behind(shown)?;
        let ((newest_at, newest), (_, before), apart) = self.last_two()?;
        let sample = shown.checked_sub(delay)?;
        let between = |from: [f32; 4], to: [f32; 4], share: f64| {
            let mut value = [0.0; 4];
            for ((value, from), to) in value.iter_mut().zip(from).zip(to) {
                *value = (f64::from(from) + (f64::from(to) - f64::from(from)) * share) as f32;
            }
            value
        };
        if sample >= newest_at {
            let ahead = (sample - newest_at).min(apart / 2).min(FORESEEN);
            return Some(between(
                newest,
                between(before, newest, 2.0),
                ahead.div_duration_f64(apart),
            ));
        }
        let places = &self.places[..self.count];
        for pair in places.windows(2).rev() {
            let [(from_at, from), (to_at, to)] = [pair[0], pair[1]];
            if from_at <= sample {
                let share = (sample - from_at).div_duration_f64(to_at - from_at);
                return Some(between(from, to, share));
            }
        }
        Some(places[0].1)
    }

    fn velocity(&self) -> [f32; 4] {
        let mut velocity = [0.0; 4];
        if let Some(((_, newest), (_, before), apart)) = self.last_two()
            && !apart.is_zero()
        {
            for ((value, newest), before) in velocity.iter_mut().zip(newest).zip(before) {
                *value = (newest - before) / apart.as_secs_f32();
            }
        }
        velocity
    }

    fn ends(&self) -> Instant {
        let newest_at = self.places[self.count - 1].0;
        match self.last_two() {
            Some((_, _, apart)) => newest_at + rest_after(self.longest(newest_at), apart) + NEAREST,
            None => newest_at + FURTHEST + NEAREST,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Part {
    Spring(Animated),
    Decay(Decay),
    Shake(Shake),
    Leap(Leap),
    Sweep(Sweep),
    Wave(Wave),
    Followed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Decay {
    to: f64,
    aim: f64,
    away: f64,
    rate: f64,
    start: Instant,
    ends: Instant,
}

impl Decay {
    fn new(
        from: f64,
        to: f64,
        velocity: Option<f64>,
        rate: f64,
        pixel: bool,
        start: Instant,
        pace: f64,
    ) -> Self {
        let delta = to - from;
        if !from.is_finite()
            || !to.is_finite()
            || delta == 0.0
            || !pace.is_finite()
            || !rate.is_finite()
            || rate <= 0.0
        {
            return Self {
                to,
                aim: to,
                away: 0.0,
                rate,
                start,
                ends: start,
            };
        }
        // When an explicit initial velocity exceeds the unclamped decay speed
        // `rate * delta` in the same direction, the target was clamped at an
        // edge: coast at full speed and stop on hitting `to`.
        let clamped =
            velocity.filter(|&v| v.is_finite() && v * delta > 0.0 && v.abs() > rate * delta.abs());
        let (aim, away, hit) = match clamped {
            Some(v0) => {
                let aim = from + v0 / rate;
                let ratio = (1.0 - delta * rate / v0).clamp(f64::MIN_POSITIVE, 1.0);
                (aim, from - aim, Some(-ratio.ln() / rate))
            }
            None => (to, from - to, None),
        };
        let threshold = if pixel {
            DECAY_PIXEL_REST
        } else {
            away.abs() * NEAR
        };
        let settle = if away.abs() <= threshold {
            0.0
        } else {
            (away.abs() / threshold).ln() / rate
        };
        let duration = hit.map_or(settle, |hit| hit.min(settle));
        let span = Duration::try_from_secs_f64(duration.max(0.0)).unwrap_or(Duration::ZERO);
        Self {
            to,
            aim,
            away,
            rate,
            start,
            ends: start.checked_add(span).unwrap_or(start),
        }
    }

    fn left(&self, now: Instant) -> f64 {
        (-self.rate * now.saturating_duration_since(self.start).as_secs_f64()).exp()
    }

    fn value(&self, now: Instant) -> f64 {
        if self.done(now) {
            self.to
        } else {
            self.aim + self.away * self.left(now)
        }
    }

    fn velocity(&self, now: Instant) -> f64 {
        if self.done(now) {
            0.0
        } else {
            -self.rate * self.away * self.left(now)
        }
    }

    fn ends(&self) -> Instant {
        self.ends
    }

    fn done(&self, now: Instant) -> bool {
        now >= self.ends
    }
}

impl Motion {
    /// `animation` starting at `now` from `value`, moving at `velocity`
    /// where it gives none, at `pace` times its usual speed: there at once
    /// at an infinite pace.
    pub fn new(
        animation: &Animation,
        value: [f32; 4],
        velocity: [f32; 4],
        now: Instant,
        pace: f64,
    ) -> Self {
        let velocity = animation.velocity.unwrap_or(velocity);
        let part = |index: usize| {
            let from = f64::from(value[index]);
            let to = f64::from(animation.target[index]);
            match animation.curve {
                Curve::Spring { response } => Part::Spring(Animated::let_go(
                    from,
                    f64::from(velocity[index]),
                    to,
                    Spring::new(f64::from(response)).at_speed(pace),
                    now,
                )),
                Curve::Decay { rate } => Part::Decay(Decay::new(
                    from,
                    to,
                    animation.velocity.map(|v| f64::from(v[index])),
                    f64::from(rate),
                    matches!(
                        animation.channel,
                        crate::Channel::Translation | crate::Channel::Bounds
                    ),
                    now,
                    pace,
                )),
                Curve::Shake { swing } => {
                    Part::Shake(Shake::new(from, to, f64::from(swing[index]), now, pace))
                }
                Curve::Leap {
                    height,
                    period,
                    leaps,
                } => Part::Leap(Leap::new(
                    from,
                    to,
                    f64::from(height[index]),
                    f64::from(period),
                    (leaps > 0).then_some(leaps),
                    now,
                    pace,
                )),
                Curve::Sweep { span, travel, wait } => Part::Sweep(Sweep::new(
                    from,
                    to,
                    f64::from(span[index]),
                    (f64::from(travel), f64::from(wait)),
                    now,
                    pace,
                )),
                Curve::Wave { swing, sines } => Part::Wave(Wave::new(
                    from,
                    to,
                    f64::from(swing[index]),
                    sines.map(|sine| Sine {
                        frequency: f64::from(sine.frequency),
                        amplitude: f64::from(sine.amplitude),
                        phase: f64::from(sine.phase),
                    }),
                    now,
                    pace,
                )),
                Curve::Follow { .. } => Part::Followed,
            }
        };
        let hand = match animation.curve {
            Curve::Follow { ago } => Some(Hand::new(
                now.checked_sub(Duration::from_secs_f32(ago)).unwrap_or(now),
                animation.target,
            )),
            _ => None,
        };
        Self {
            parts: [part(0), part(1), part(2), part(3)],
            count: animation.channel.count(),
            cookie: animation.cookie,
            curve: animation.curve,
            target: animation.target,
            from: value,
            hand,
        }
    }

    /// A refresh at `shown` drew it, which tells how long before each a
    /// finger it follows is drawn where it had it.
    pub fn drawn_at(&mut self, shown: Instant) {
        if let Some(hand) = &mut self.hand {
            hand.drawn_at(shown);
        }
    }

    /// Takes `animation` in its own place, at `now`, where it only changes
    /// how many leaps this one lands after: whether it did.
    pub fn amend(&mut self, animation: &Animation, now: Instant) -> bool {
        if let (Some(hand), Curve::Follow { ago }) = (&mut self.hand, animation.curve) {
            let at = now.checked_sub(Duration::from_secs_f32(ago)).unwrap_or(now);
            hand.push(at, animation.target);
            self.curve = animation.curve;
            self.target = animation.target;
            self.cookie = animation.cookie;
            return true;
        }
        let (
            Curve::Leap { height, period, .. },
            Curve::Leap {
                height: asked,
                period: asked_period,
                leaps,
            },
        ) = (self.curve, animation.curve)
        else {
            return false;
        };
        let bits = |values: [f32; 4]| values.map(f32::to_bits);
        if bits(height) != bits(asked)
            || period.to_bits() != asked_period.to_bits()
            || bits(self.target) != bits(animation.target)
        {
            return false;
        }
        for part in &mut self.parts[..self.count] {
            if let Part::Leap(leap) = part {
                leap.land_after((leaps > 0).then_some(leaps), now);
            }
        }
        self.curve = animation.curve;
        self.cookie = animation.cookie;
        true
    }

    /// The values at `now`, as many as the channel has, the rest 0.
    pub fn value(&self, now: Instant) -> [f32; 4] {
        if let Some(hand) = &self.hand {
            return hand.at(now).unwrap_or(self.target);
        }
        self.each(|part| match part {
            Part::Spring(spring) => spring.value(now),
            Part::Decay(decay) => decay.value(now),
            Part::Shake(shake) => shake.value(now),
            Part::Leap(leap) => leap.value(now),
            Part::Sweep(sweep) => sweep.value(now),
            Part::Wave(wave) => wave.value(now),
            Part::Followed => 0.0,
        })
    }

    /// How fast each value goes at `now`, a second.
    pub fn velocity(&self, now: Instant) -> [f32; 4] {
        if let Some(hand) = &self.hand {
            return hand.velocity();
        }
        self.each(|part| match part {
            Part::Followed => 0.0,
            Part::Spring(spring) => spring.velocity(now),
            Part::Decay(decay) => decay.velocity(now),
            Part::Shake(shake) => shake.velocity(now),
            Part::Leap(leap) => leap.velocity(now),
            Part::Sweep(sweep) => sweep.velocity(now),
            Part::Wave(wave) => wave.velocity(now),
        })
    }

    /// When every value has come to rest; none while one leaps, sweeps or
    /// waves on.
    pub fn ends(&self) -> Option<Instant> {
        if let Some(hand) = &self.hand {
            return Some(hand.ends());
        }
        let ends = |part: &Part| match part {
            Part::Spring(spring) => Some(spring.ends()),
            Part::Decay(decay) => Some(decay.ends()),
            Part::Shake(shake) => Some(shake.ends()),
            Part::Leap(leap) => leap.ends(),
            Part::Sweep(sweep) => sweep.ends(),
            Part::Wave(wave) => wave.ends(),
            Part::Followed => None,
        };
        self.parts[..self.count]
            .iter()
            .try_fold(None, |last: Option<Instant>, part| {
                let ends = ends(part)?;
                Some(Some(last.map_or(ends, |last| last.max(ends))))
            })
            .flatten()
    }

    pub fn done(&self, now: Instant) -> bool {
        self.ends().is_some_and(|ends| now >= ends)
    }

    /// The values it started from.
    pub fn started_from(&self) -> [f32; 4] {
        self.from
    }

    /// What its end is told by, if anything: 0 for nothing.
    pub fn cookie(&self) -> u32 {
        self.cookie
    }

    fn each(&self, of: impl Fn(&Part) -> f64) -> [f32; 4] {
        let mut values = [0.0; 4];
        for (value, part) in values.iter_mut().zip(&self.parts[..self.count]) {
            *value = of(part) as f32;
        }
        values
    }
}
