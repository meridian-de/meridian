//! Where an animated channel is at a time: what the compositor draws, and
//! what a client works out from the time a commit's animations started.

use std::time::{Duration, Instant};

use meridian_motion::{Animated, Leap, Shake, Sine, Spring, Sweep, Wave};

use crate::{Animation, Curve, Driver, Drives};

const NEAR: f64 = 0.001;

/// An animation of each value of a channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    parts: [Part; 4],
    count: usize,
    cookie: u32,
    curve: Curve,
    target: [f32; 4],
    from: [f32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Part {
    Spring(Animated),
    Decay(Decay),
    Shake(Shake),
    Leap(Leap),
    Sweep(Sweep),
    Wave(Wave),
    Driven(Driven),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Driven {
    from: f64,
    to: f64,
    by: Driver,
    until: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Decay {
    to: f64,
    away: f64,
    rate: f64,
    start: Instant,
}

impl Decay {
    fn left(&self, now: Instant) -> f64 {
        (-self.rate * now.saturating_duration_since(self.start).as_secs_f64()).exp()
    }

    fn ends(&self) -> Instant {
        if self.away == 0.0 {
            return self.start;
        }
        self.start + Duration::from_secs_f64(-NEAR.ln() / self.rate)
    }

    fn done(&self, now: Instant) -> bool {
        now >= self.ends()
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
                Curve::Decay { rate } => Part::Decay(Decay {
                    to,
                    away: from - to,
                    rate: f64::from(rate) * pace,
                    start: now,
                }),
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
                Curve::Driven { by, until } => Part::Driven(Driven {
                    from,
                    to,
                    by,
                    until: f64::from(until),
                }),
            }
        };
        Self {
            parts: [part(0), part(1), part(2), part(3)],
            count: animation.channel.count(),
            cookie: animation.cookie,
            curve: animation.curve,
            target: animation.target,
            from: value,
        }
    }

    /// Takes `animation` in its own place, at `now`, where it only changes
    /// how many leaps this one lands after: whether it did.
    pub fn amend(&mut self, animation: &Animation, now: Instant) -> bool {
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

    /// The values at `now`, as many as the channel has, the rest 0; where
    /// a driven one started from, as a client, which cannot know how far
    /// along its driver is, takes it to be.
    pub fn value(&self, now: Instant) -> [f32; 4] {
        self.each(|part| match part {
            Part::Driven(drive) => drive.from,
            Part::Spring(spring) => spring.value(now),
            Part::Decay(decay) if decay.done(now) => decay.to,
            Part::Decay(decay) => decay.to + decay.away * decay.left(now),
            Part::Shake(shake) => shake.value(now),
            Part::Leap(leap) => leap.value(now),
            Part::Sweep(sweep) => sweep.value(now),
            Part::Wave(wave) => wave.value(now),
        })
    }

    /// The values as `drives` has them along, for a driven one; none for
    /// one that goes on time.
    pub fn driven(&self, drives: Drives) -> Option<[f32; 4]> {
        if !self.is_driven() {
            return None;
        }
        Some(self.each(|part| match part {
            Part::Driven(drive) => {
                let until = if drive.by == Driver::ControlCenter {
                    drive.until.max(f64::from(drives.center_opaque))
                } else {
                    drive.until
                };
                let along = (f64::from(drives.of(drive.by)) / until).clamp(0.0, 1.0);
                drive.from + (drive.to - drive.from) * along
            }
            _ => 0.0,
        }))
    }

    /// Whether it follows a driver rather than time.
    pub fn is_driven(&self) -> bool {
        matches!(self.curve, Curve::Driven { .. })
    }

    /// How fast each value goes at `now`, a second.
    pub fn velocity(&self, now: Instant) -> [f32; 4] {
        self.each(|part| match part {
            Part::Driven(_) => 0.0,
            Part::Spring(spring) => spring.velocity(now),
            Part::Decay(decay) if decay.done(now) => 0.0,
            Part::Decay(decay) => -decay.rate * decay.away * decay.left(now),
            Part::Shake(shake) => shake.velocity(now),
            Part::Leap(leap) => leap.velocity(now),
            Part::Sweep(sweep) => sweep.velocity(now),
            Part::Wave(wave) => wave.velocity(now),
        })
    }

    /// When every value has come to rest; none while one leaps, sweeps or
    /// waves on.
    pub fn ends(&self) -> Option<Instant> {
        let ends = |part: &Part| match part {
            Part::Spring(spring) => Some(spring.ends()),
            Part::Decay(decay) => Some(decay.ends()),
            Part::Shake(shake) => Some(shake.ends()),
            Part::Leap(leap) => leap.ends(),
            Part::Sweep(sweep) => sweep.ends(),
            Part::Wave(wave) => wave.ends(),
            Part::Driven(_) => None,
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

    /// Where it goes.
    pub fn target(&self) -> [f32; 4] {
        self.target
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
