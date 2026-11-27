//! Windows minimizing, coming back and changing shape, and what is gone
//! fading away:
//! where a window shows on its way, as a pose drawn instead of where it is.
//! Input and clients only ever see where windows really are.

use std::time::Instant;

pub use meridian_motion::{Animated, Spring};

use crate::geometry::{Logical, Point, Rectangle};

const DOCKED: f64 = 0.2;
const DIALOG_ZOOM: f64 = 0.95;

/// The springs a phone's app going into its icon moves across, moves up
/// and down and shrinks on: each its own, shrinking a little ahead of
/// moving there, so that it is seen going into the icon rather than
/// sliding to it.
const INTO_ICON: [Spring; 3] = [Spring::new(0.30), Spring::new(0.31), Spring::new(0.28)];
/// How fast an app flung home goes on up as it sets out, in logical
/// pixels a second: no slower than the first, so that every app flung
/// home curves into its icon alike, and past the second gaining less and
/// less.
const THROWN_UP: (f64, f64) = (760.0, 1900.0);
/// How fast it goes on across, the same way; zero stays zero.
const THROWN_ACROSS: (f64, f64) = (115.0, 190.0);
const FALL_OFF: f64 = 1.4;

/// Where and how a window shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// The frame, titlebar included, in the layout.
    pub frame: Rectangle<f64, Logical>,
    pub alpha: f32,
    /// How far the corners are rounded, from square at 0 to as far as the
    /// window's are at 1.
    pub round: f64,
    /// How much of the room above a window filling a Mobile display shows
    /// over it: all of it as the window shows the whole display, none in
    /// its card, which only the window fills.
    pub room: f64,
}

impl Pose {
    /// A window as it is.
    pub fn at(frame: Rectangle<i32, Logical>, rounded: bool) -> Self {
        Self {
            frame: frame.to_f64(),
            alpha: 1.0,
            round: if rounded { 1.0 } else { 0.0 },
            room: 1.0,
        }
    }

    /// Small at the bottom of an output, and unseen: where a window
    /// minimizes to.
    pub fn docked(self, output: Rectangle<i32, Logical>) -> Self {
        let output = output.to_f64();
        let (w, h) = (self.frame.size.w * DOCKED, self.frame.size.h * DOCKED);
        Self {
            frame: Rectangle::new(
                (
                    output.loc.x + (output.size.w - w) / 2.0,
                    output.loc.y + output.size.h - h,
                )
                    .into(),
                (w, h).into(),
            ),
            alpha: 0.0,
            ..self
        }
    }

    /// A little smaller about its middle, and unseen: where a modal dialog
    /// comes from and goes to.
    pub fn shrunk(self) -> Self {
        let frame = self.frame;
        let (w, h) = (frame.size.w * DIALOG_ZOOM, frame.size.h * DIALOG_ZOOM);
        Self {
            frame: Rectangle::new(
                (
                    frame.loc.x + (frame.size.w - w) / 2.0,
                    frame.loc.y + (frame.size.h - h) / 2.0,
                )
                    .into(),
                (w, h).into(),
            ),
            alpha: 0.0,
            ..self
        }
    }

    /// As large as fits in a dock's icon, keeping its shape, and unseen:
    /// where a window minimizes to when the dock says where its icon is.
    pub fn iconified(self, icon: Rectangle<i32, Logical>) -> Self {
        let icon = icon.to_f64();
        let frame = self.frame;
        let scale = (icon.size.w / frame.size.w.max(1.0)).min(icon.size.h / frame.size.h.max(1.0));
        let (w, h) = (frame.size.w * scale, frame.size.h * scale);
        Self {
            frame: Rectangle::new(
                (
                    icon.loc.x + (icon.size.w - w) / 2.0,
                    icon.loc.y + (icon.size.h - h) / 2.0,
                )
                    .into(),
                (w, h).into(),
            ),
            alpha: 0.0,
            ..self
        }
    }

    /// This much of the way to `to`, in place and in opacity by their own
    /// measures.
    pub fn toward(self, to: Self, along: f64, faded: f64) -> Self {
        let frame = Rectangle::new(
            (
                mix(self.frame.loc.x, to.frame.loc.x, along),
                mix(self.frame.loc.y, to.frame.loc.y, along),
            )
                .into(),
            (
                mix(self.frame.size.w, to.frame.size.w, along),
                mix(self.frame.size.h, to.frame.size.h, along),
            )
                .into(),
        );
        Self {
            frame,
            alpha: mix(f64::from(self.alpha), f64::from(to.alpha), faded) as f32,
            round: mix(self.round, to.round, along),
            room: mix(self.room, to.room, along),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A window that is gone, or what a drag throws away, fading where it
    /// was.
    Close,
    /// A menu that is gone, fading where it was, quicker than a window as
    /// it is smaller.
    Fade,
    Minimize,
    Restore,
    /// Maximizing, going fullscreen, tiling and back: from where the window
    /// showed into its new shape, its old picture stretched along and fading
    /// over it.
    Reshape,
    /// Into the overview and out of it.
    Spread,
    /// Minimizing bent down into a dock's icon below, as through a funnel,
    /// and coming back up out of it.
    Bend,
    Unbend,
    /// A drag's icon going back where it was taken from.
    Return,
    /// A modal dialog coming over its parent, growing a little as it fades
    /// in.
    Appear,
}

impl Kind {
    fn spring(self) -> Spring {
        match self {
            Self::Fade => Spring::QUICK,
            Self::Close | Self::Appear => Spring::SWIFT,
            Self::Reshape | Self::Spread | Self::Minimize | Self::Restore | Self::Return => {
                Spring::SMOOTH
            }
            Self::Bend | Self::Unbend => Spring::SLOW,
        }
    }
}

/// A window on its way from how it showed to where it goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    pub kind: Kind,
    from: Pose,
    to: Option<Pose>,
    along: Animated,
    carried: Option<Carried>,
    shifting: Option<AnimatedRect>,
    calm: bool,
    spring: Spring,
    arc: Option<Arc>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Arc {
    across: Animated,
    down: Animated,
    springs: [Spring; 2],
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Carried {
    rate: [f64; 4],
    drift: Animated,
}

impl Motion {
    /// Plays at `speed` times the usual pace.
    pub fn new(kind: Kind, from: Pose, to: Option<Pose>, start: Instant, speed: f64) -> Self {
        let spring = kind.spring().at_speed(speed);
        Self {
            kind,
            from,
            to,
            along: Animated::let_go(0.0, 0.0, 1.0, spring, start),
            carried: None,
            shifting: None,
            calm: false,
            spring,
            arc: None,
        }
    }

    /// A phone's app going from `from` into its icon at `to`, at `speed`
    /// times the usual pace: across, up and down and in size each on a
    /// spring of its own. `thrown`, how fast a finger flinging it home had
    /// it going, across, down, wider and taller in a second, sends it on
    /// up a moment, no slower and little faster than a set speed.
    pub fn into_icon(
        from: Pose,
        to: Pose,
        thrown: Option<[f64; 4]>,
        start: Instant,
        speed: f64,
    ) -> Self {
        let [across, down, shrinking] = INTO_ICON.map(|spring| spring.at_speed(speed));
        let [x, y, w, h] = thrown.unwrap_or_default();
        // Its middle's speed, up but never down when thrown.
        let (across_rate, down_rate) = match thrown {
            Some(_) => (
                tempered(x + w / 2.0, THROWN_ACROSS),
                -tempered((-(y + h / 2.0)).max(0.0), THROWN_UP).max(THROWN_UP.0),
            ),
            None => (0.0, 0.0),
        };
        let shrink = from.frame.size.h - to.frame.size.h;
        let shrinking_rate = if shrink > 1.0 {
            (-h / shrink).max(0.0)
        } else {
            0.0
        };
        let ((x0, y0), (x1, y1)) = (middle(from.frame), middle(to.frame));
        Self {
            // Shrinking past the icon's size would turn it inside out.
            along: Animated::landing(0.0, shrinking_rate, 1.0, shrinking, start),
            arc: Some(Arc {
                across: Animated::let_go(x0, across_rate, x1, across, start),
                down: Animated::let_go(y0, down_rate, y1, down, start),
                springs: [across, down],
            }),
            spring: shrinking,
            ..Self::new(Kind::Minimize, from, Some(to), start, speed)
        }
    }

    /// Only fades when `reduced`, in the place the window goes to, or comes
    /// from.
    #[must_use]
    pub fn calmed(mut self, reduced: bool) -> Self {
        self.calm = reduced;
        self
    }

    /// Sets out at the `rate` its frame was going at `now`, so that a
    /// window sent elsewhere on its way is not stopped first.
    #[must_use]
    pub fn carrying(mut self, rate: [f64; 4], now: Instant) -> Self {
        if let Some(arc) = &mut self.arc {
            // Into its icon, its middle goes on as fast as it went.
            let [x, y, w, h] = rate;
            let [across, down] = arc.springs;
            let on = |part: Animated, more: f64, spring| {
                Animated::let_go(
                    part.value(now),
                    part.velocity(now) + more,
                    part.target(),
                    spring,
                    now,
                )
            };
            arc.across = on(arc.across, x + w / 2.0, across);
            arc.down = on(arc.down, y + h / 2.0, down);
            return self;
        }
        if !self.calm && rate.iter().any(|side| side.abs() >= 1.0) {
            self.carried = Some(Carried {
                rate,
                drift: Animated::let_go(0.0, 1.0, 0.0, self.spring, now),
            });
        }
        self
    }

    fn end(&self, now: Instant, here: Pose) -> Pose {
        let to = self.to.unwrap_or(here);
        self.shifting.map_or(to, |shifting| Pose {
            frame: shifting.value(now),
            ..to
        })
    }

    pub fn done(&self, now: Instant) -> bool {
        self.along.done(now)
            && self
                .arc
                .is_none_or(|arc| arc.across.done(now) && arc.down.done(now))
            && self.carried.is_none_or(|carried| carried.drift.done(now))
            && self.shifting.is_none_or(|shifting| shifting.done(now))
    }

    /// Ends somewhere else, the end moving over to it on `spring`, so that
    /// the window does not jump as far along as it is. The end keeps the
    /// speed it has, and so keeps up with one told to be elsewhere again
    /// each frame.
    pub fn retarget(&mut self, to: Pose, spring: Spring, now: Instant) {
        if let Some(arc) = &mut self.arc {
            let (x, y) = middle(to.frame);
            let [across, down] = arc.springs;
            arc.across = arc.across.toward(x, across, now);
            arc.down = arc.down.toward(y, down, now);
            self.to = Some(to);
            return;
        }
        if let Some(was) = self.to {
            let end = self.shifting.unwrap_or_else(|| AnimatedRect::at(was.frame));
            self.shifting = Some(end.toward(to.frame, spring, now));
        }
        self.to = Some(to);
    }

    /// Moves along with a window dragged by `by` on its way, which would
    /// otherwise trail behind the pointer until it got there.
    pub fn shift(&mut self, by: Point<f64, Logical>) {
        self.from.frame.loc += by;
        if let Some(to) = &mut self.to {
            to.frame.loc += by;
        }
        if let Some(shifting) = &mut self.shifting {
            shifting.shift(by);
        }
        if let Some(arc) = &mut self.arc {
            arc.across = arc.across.shifted(by.x);
            arc.down = arc.down.shifted(by.y);
        }
    }

    /// Goes back the way it came from as far as it got, and as fast as it
    /// was going, when it bends: a window going into its icon coming back
    /// out of it, or the other way. `here` is the window at rest. True when
    /// it turned.
    pub fn turn_back(&mut self, here: Pose, now: Instant) -> bool {
        let (kind, from, to) = match (self.kind, self.to) {
            (Kind::Bend, Some(_)) => (Kind::Unbend, self.end(now, here), None),
            (Kind::Unbend, _) => (Kind::Bend, here, Some(self.from)),
            _ => return false,
        };
        *self = Self {
            kind,
            from,
            to,
            along: Animated::let_go(
                1.0 - self.along.value(now),
                -self.along.velocity(now),
                1.0,
                self.spring,
                now,
            ),
            shifting: None,
            ..*self
        };
        true
    }

    /// How much of the way the window is to showing whole at its place,
    /// from 0 where it comes out of or goes into, at `now`: whole all the
    /// while it only moves or changes shape.
    pub fn shown(&self, now: Instant) -> f64 {
        let along = self.along.value(now).clamp(0.0, 1.0);
        match self.kind {
            Kind::Restore | Kind::Unbend | Kind::Appear => along,
            Kind::Close | Kind::Fade | Kind::Minimize | Kind::Bend | Kind::Return => 1.0 - along,
            Kind::Reshape | Kind::Spread => 1.0,
        }
    }

    /// How much of the window as it was still shows over it, reshaped.
    pub fn reshaping(&self, now: Instant) -> Option<f64> {
        (self.kind == Kind::Reshape).then(|| 1.0 - self.along.value(now).clamp(0.0, 1.0))
    }

    /// How far a window bending into its icon is, from 0 as it is to 1 in
    /// the icon, when it is.
    pub fn bent(&self, now: Instant) -> Option<f64> {
        if self.calm {
            return None;
        }
        let along = self.along.value(now).clamp(0.0, 1.0);
        match self.kind {
            Kind::Bend => Some(along),
            Kind::Unbend => Some(1.0 - along),
            _ => None,
        }
    }

    /// How fast the frame shows going at `now`, in a second: across, down,
    /// wider and taller.
    pub fn rate(&self, now: Instant, here: Pose) -> [f64; 4] {
        if self.calm {
            return [0.0; 4];
        }
        let (from, to) = (self.from.frame, self.end(now, here).frame);
        let going = self.along.velocity(now);
        if let Some(arc) = self.arc {
            let (wider, taller) = (
                (to.size.w - from.size.w) * going,
                (to.size.h - from.size.h) * going,
            );
            return [
                arc.across.velocity(now) - wider / 2.0,
                arc.down.velocity(now) - taller / 2.0,
                wider,
                taller,
            ];
        }
        let mut rate = [
            (to.loc.x - from.loc.x) * going,
            (to.loc.y - from.loc.y) * going,
            (to.size.w - from.size.w) * going,
            (to.size.h - from.size.h) * going,
        ];
        if let Some(shifting) = self.shifting {
            let along = self.along.value(now);
            for (side, shift_rate) in rate.iter_mut().zip(shifting.rate(now)) {
                *side += along * shift_rate;
            }
        }
        if let Some(carried) = self.carried {
            let still = carried.drift.velocity(now);
            for (side, carried) in rate.iter_mut().zip(carried.rate) {
                *side += carried * still;
            }
        }
        rate
    }

    fn faded(&self, to: Pose, along: f64) -> Pose {
        let alpha = |from: f32, to: f32| mix(f64::from(from), f64::from(to), along) as f32;
        match self.kind {
            Kind::Close | Kind::Fade | Kind::Minimize | Kind::Bend | Kind::Return => Pose {
                alpha: alpha(self.from.alpha, to.alpha),
                ..self.from
            },
            Kind::Restore | Kind::Unbend | Kind::Appear => Pose {
                alpha: alpha(self.from.alpha, to.alpha),
                ..to
            },
            Kind::Spread => Pose {
                alpha: alpha(0.0, to.alpha),
                ..to
            },
            Kind::Reshape => to,
        }
    }

    /// How the window shows at `now`, given where it is.
    pub fn pose(&self, now: Instant, here: Pose) -> Pose {
        let to = self.end(now, here);
        let along = self.along.value(now);
        if self.calm {
            return self.faded(to, along.clamp(0.0, 1.0));
        }
        let faded = match self.kind {
            Kind::Close | Kind::Fade | Kind::Spread | Kind::Reshape | Kind::Appear => along,
            // Fading only once it is small, and seen as soon as it comes.
            Kind::Minimize | Kind::Bend | Kind::Return => smoothstep(0.5, 1.0, along),
            Kind::Restore | Kind::Unbend => smoothstep(0.0, 0.25, along),
        };
        let mut pose = self.from.toward(to, along, faded.clamp(0.0, 1.0));
        if let Some(arc) = self.arc {
            let (x, y) = (arc.across.value(now), arc.down.value(now));
            let size = pose.frame.size;
            pose.frame.loc = (x - size.w / 2.0, y - size.h / 2.0).into();
            return pose;
        }
        if let Some(carried) = self.carried {
            let drifted = carried.drift.value(now);
            let [across, down, wider, taller] = carried.rate.map(|side| side * drifted);
            pose.frame.loc.x += across;
            pose.frame.loc.y += down;
            pose.frame.size.w = (pose.frame.size.w + wider).max(1.0);
            pose.frame.size.h = (pose.frame.size.h + taller).max(1.0);
        }
        pose
    }
}

/// A rectangle on its way to where it was last sent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimatedRect([Animated; 4]);

impl AnimatedRect {
    pub fn at(rect: Rectangle<f64, Logical>) -> Self {
        Self(Self::parts(rect).map(Animated::at))
    }

    /// Sent to `rect` from wherever it is, keeping the speed it has.
    #[must_use]
    pub fn toward(self, rect: Rectangle<f64, Logical>, spring: Spring, now: Instant) -> Self {
        let mut parts = self.0;
        for (part, to) in parts.iter_mut().zip(Self::parts(rect)) {
            *part = part.toward(to, spring, now);
        }
        Self(parts)
    }

    pub fn value(&self, now: Instant) -> Rectangle<f64, Logical> {
        let [x, y, w, h] = self.0.map(|part| part.value(now));
        Rectangle::new((x, y).into(), (w, h).into())
    }

    pub fn done(&self, now: Instant) -> bool {
        self.0.iter().all(|part| part.done(now))
    }

    /// How fast it goes at `now`, in a second: across, down, wider and
    /// taller.
    pub fn rate(&self, now: Instant) -> [f64; 4] {
        self.0.map(|part| part.velocity(now))
    }

    pub fn shift(&mut self, by: Point<f64, Logical>) {
        self.0[0] = self.0[0].shifted(by.x);
        self.0[1] = self.0[1].shifted(by.y);
    }

    fn parts(rect: Rectangle<f64, Logical>) -> [f64; 4] {
        [rect.loc.x, rect.loc.y, rect.size.w, rect.size.h]
    }
}

pub(crate) fn mix(from: f64, to: f64, along: f64) -> f64 {
    from + (to - from) * along
}

fn middle(frame: Rectangle<f64, Logical>) -> (f64, f64) {
    (
        frame.loc.x + frame.size.w / 2.0,
        frame.loc.y + frame.size.h / 2.0,
    )
}

fn tempered(speed: f64, (least, most): (f64, f64)) -> f64 {
    let fast = speed.abs();
    let kept = if fast < least {
        least
    } else if fast <= most {
        fast
    } else {
        most + (fast - most).powf(1.0 / FALL_OFF)
    };
    if speed == 0.0 {
        0.0
    } else {
        kept.copysign(speed)
    }
}

pub(crate) fn smoothstep(from: f64, to: f64, value: f64) -> f64 {
    let t = ((value - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn pose(x: i32, y: i32, w: i32, h: i32) -> Pose {
        Pose::at(Rectangle::new((x, y).into(), (w, h).into()), true)
    }

    fn after(start: Instant, msec: u64) -> Instant {
        start + Duration::from_millis(msec)
    }

    #[test]
    fn a_motion_starts_where_it_was_and_ends_where_the_window_is() {
        let start = Instant::now();
        let here = pose(100, 100, 400, 300);
        let small = pose(120, 115, 360, 270);
        let motion = Motion::new(Kind::Restore, small, None, start, 1.0);
        assert_eq!(motion.pose(start, here), small);
        assert!(!motion.done(after(start, 100)));
        let end = after(start, 2000);
        assert!(motion.done(end));
        assert_eq!(motion.pose(end, here), here);
    }

    #[test]
    fn speed_shortens_a_motion() {
        let start = Instant::now();
        let here = pose(0, 0, 100, 100);
        let gone = Pose { alpha: 0.0, ..here };
        let fast = Motion::new(Kind::Close, here, Some(gone), start, 4.0);
        assert!(fast.done(after(start, 200)));
        let slow = Motion::new(Kind::Close, here, Some(gone), start, 0.25);
        assert!(!slow.done(after(start, 750)));
    }

    #[test]
    fn a_menu_fades_away_before_a_window_closing_with_it() {
        let start = Instant::now();
        let here = pose(0, 0, 100, 100);
        let gone = Pose { alpha: 0.0, ..here };
        let menu = Motion::new(Kind::Fade, here, Some(gone), start, 1.0);
        let window = Motion::new(Kind::Close, here, Some(gone), start, 1.0);
        let midway = after(start, 150);
        assert!(menu.pose(midway, here).alpha < window.pose(midway, here).alpha);
        let end = (1..=1000)
            .map(|msec| after(start, msec * 10))
            .find(|&now| menu.done(now))
            .expect("the menu's fade ends");
        assert!(!window.done(end));
    }

    #[test]
    fn a_minimizing_window_fades_only_once_it_is_small() {
        let start = Instant::now();
        let here = pose(0, 0, 400, 300);
        let docked = here.docked(Rectangle::from_size((1000, 800).into()));
        let motion = Motion::new(Kind::Minimize, here, Some(docked), start, 1.0);
        let early = motion.pose(after(start, 100), here);
        assert!((early.alpha - 1.0).abs() < 1e-6);
        assert!(early.frame.size.w < 300.0);
    }

    fn going_home() -> (Pose, Pose) {
        let here = pose(0, 0, 400, 800);
        let icon = here.iconified(Rectangle::new((40, 700).into(), (40, 80).into()));
        (here, icon)
    }

    fn middle(pose: Pose) -> (f64, f64) {
        let frame = pose.frame;
        (
            frame.loc.x + frame.size.w / 2.0,
            frame.loc.y + frame.size.h / 2.0,
        )
    }

    fn rise(up: f64) -> f64 {
        let start = Instant::now();
        let (here, icon) = going_home();
        let motion = Motion::into_icon(here, icon, Some([0.0, -up, 0.0, 0.0]), start, 1.0);
        let set_out = middle(here).1;
        (0..60)
            .map(|step| set_out - middle(motion.pose(after(start, step * 5), here)).1)
            .fold(0.0, f64::max)
    }

    #[test]
    fn an_app_thrown_home_slowly_still_sets_out_up_before_it_turns_into_its_icon() {
        assert!(rise(50.0) > 1.0, "{}", rise(50.0));
        assert!((rise(50.0) - rise(0.0)).abs() < 1e-9);
    }

    #[test]
    fn an_app_thrown_home_fast_rises_little_more_than_at_a_set_speed() {
        let (usual, wild) = (rise(2000.0), rise(20_000.0));
        assert!(wild > usual && wild < usual * 3.0, "{usual} {wild}");
    }

    #[test]
    fn an_app_flung_home_fast_shrinks_no_smaller_than_its_icon() {
        let start = Instant::now();
        let (here, icon) = going_home();
        let thrown = [-3000.0, -6000.0, -8000.0, -16_000.0];
        // Played slowly, as when animations are slowed down, the finger's
        // speed is all the greater for the springs.
        let motion = Motion::into_icon(here, icon, Some(thrown), start, 0.1);
        for step in 0..400 {
            let size = motion.pose(after(start, step * 20), here).frame.size;
            assert!(
                size.w >= icon.frame.size.w - 1e-6 && size.h >= icon.frame.size.h - 1e-6,
                "{size:?} at {} ms",
                step * 20
            );
        }
    }

    #[test]
    fn an_app_going_into_its_icon_shrinks_ahead_of_moving_there() {
        let start = Instant::now();
        let (here, icon) = going_home();
        let motion = Motion::into_icon(here, icon, None, start, 1.0);
        let shown = motion.pose(after(start, 80), here);
        let shrunk =
            (here.frame.size.w - shown.frame.size.w) / (here.frame.size.w - icon.frame.size.w);
        let (from, to, at) = (middle(here), middle(icon), middle(shown));
        let across = (at.0 - from.0) / (to.0 - from.0);
        let down = (at.1 - from.1) / (to.1 - from.1);
        assert!(shrunk > across && across > down, "{shrunk} {across} {down}");
        let end = after(start, 3000);
        assert!(motion.done(end));
        assert_eq!(motion.pose(end, here).frame, icon.frame);
    }

    #[test]
    fn a_bend_turned_back_comes_out_from_as_far_as_it_got() {
        let start = Instant::now();
        let here = pose(0, 0, 400, 300);
        let icon = here.iconified(Rectangle::new((500, 760).into(), (40, 40).into()));
        let mut motion = Motion::new(Kind::Bend, here, Some(icon), start, 1.0);
        let turned = after(start, 150);
        let bent = motion.bent(turned).expect("bending");
        let shown = motion.pose(turned, here);
        assert!(motion.turn_back(here, turned));
        assert_eq!(motion.kind, Kind::Unbend);
        assert!((motion.bent(turned).expect("unbending") - bent).abs() < 1e-9);
        // Not stopped where it turned: it goes on down a moment first.
        assert!(motion.pose(after(turned, 10), here).frame.loc.y > shown.frame.loc.y);
        assert!(motion.bent(after(turned, 10)).expect("unbending") > bent);
        assert!(motion.done(after(turned, 3000)));
        assert_eq!(motion.pose(after(turned, 3000), here), here);

        assert!(motion.turn_back(here, turned));
        assert_eq!(motion.kind, Kind::Bend);
        assert!((motion.bent(turned).expect("bending again") - bent).abs() < 1e-9);
        let mut minimizing = Motion::new(Kind::Minimize, here, Some(icon), start, 1.0);
        assert!(!minimizing.turn_back(here, turned));
    }

    #[test]
    fn a_window_going_into_its_icon_does_not_jump_as_the_icon_moves() {
        let start = Instant::now();
        let here = pose(0, 0, 400, 300);
        let icon = here.iconified(Rectangle::new((500, 760).into(), (40, 40).into()));
        let moved = here.iconified(Rectangle::new((620, 760).into(), (40, 40).into()));
        for kind in [Kind::Minimize, Kind::Bend] {
            let mut motion = Motion::new(kind, here, Some(icon), start, 1.0);
            let now = after(start, 200);
            let before = motion.pose(now, here);
            motion.retarget(moved, Spring::QUICK, now);
            assert_eq!(motion.pose(now, here), before);
            let end = after(start, 3000);
            assert!(motion.done(end));
            assert_eq!(motion.pose(end, here).frame, moved.frame);
        }
    }

    #[test]
    fn a_window_going_into_its_icon_keeps_up_with_one_that_goes_on_moving() {
        let start = Instant::now();
        let here = pose(0, 0, 400, 300);
        let icon = |x: i32| here.iconified(Rectangle::new((x, 760).into(), (40, 40).into()));
        let mut motion = Motion::new(Kind::Minimize, here, Some(icon(500)), start, 1.0);
        // A frame at a time, as a dock making room for it tells of it.
        for frame in 1..=60 {
            motion.retarget(
                icon(500 + 2 * frame),
                Spring::QUICK,
                after(start, 16 * frame as u64),
            );
        }
        let now = after(start, 16 * 60);
        let behind = icon(620).frame.loc.x - motion.end(now, here).frame.loc.x;
        assert!((0.0..20.0).contains(&behind), "{behind} behind");
    }

    #[test]
    fn a_window_sent_back_on_its_way_is_not_stopped_first() {
        let start = Instant::now();
        let (small, large) = (pose(0, 0, 400, 300), pose(0, 0, 1000, 800));
        let growing = Motion::new(Kind::Spread, small, Some(large), start, 1.0);
        let turned = after(start, 80);
        let shown = growing.pose(turned, large);
        let rate = growing.rate(turned, large);
        assert!(rate[2] > 100.0, "{rate:?}");
        let back =
            Motion::new(Kind::Spread, shown, Some(small), turned, 1.0).carrying(rate, turned);
        assert_eq!(back.pose(turned, small).frame, shown.frame);
        let width = |motion: &Motion, msec| motion.pose(after(turned, msec), small).frame.size.w;
        assert!(
            width(&back, 10) > shown.frame.size.w,
            "it grows on a moment"
        );
        let stopped = Motion::new(Kind::Spread, shown, Some(small), turned, 1.0);
        assert!(width(&stopped, 10) < shown.frame.size.w);
        assert!(back.done(after(turned, 3000)));
        assert_eq!(back.pose(after(turned, 3000), small).frame, small.frame);
    }

    #[test]
    fn a_calm_motion_keeps_the_window_where_it_is_and_only_fades_it() {
        let start = Instant::now();
        let here = pose(100, 100, 400, 300);
        let docked = here.docked(Rectangle::from_size((1000, 800).into()));
        let halfway = after(start, 100);
        let leaving = Motion::new(Kind::Minimize, here, Some(docked), start, 1.0).calmed(true);
        let pose = leaving.pose(halfway, here);
        assert_eq!(pose.frame, here.frame);
        assert!(pose.alpha > 0.1 && pose.alpha < 0.9, "{}", pose.alpha);
        assert!(leaving.bent(halfway).is_none());
        let end = after(start, 3000);
        assert!(leaving.pose(end, here).alpha <= 0.0);
        assert!(
            leaving
                .rate(halfway, here)
                .iter()
                .all(|side| side.abs() < 1e-9)
        );

        let coming = Motion::new(Kind::Restore, docked, None, start, 1.0).calmed(true);
        let pose = coming.pose(halfway, here);
        assert_eq!(pose.frame, here.frame);
        assert!(pose.alpha > 0.1 && pose.alpha < 0.9, "{}", pose.alpha);
        assert_eq!(coming.pose(end, here), here);
    }

    #[test]
    fn a_docked_window_sits_at_the_bottom_middle() {
        let docked = pose(0, 0, 500, 300).docked(Rectangle::from_size((1000, 800).into()));
        assert_eq!(
            docked.frame,
            Rectangle::new((450.0, 740.0).into(), (100.0, 60.0).into())
        );
    }

    #[test]
    fn an_iconified_window_keeps_its_shape_in_the_middle_of_the_icon() {
        let icon = Rectangle::new((100, 600).into(), (40, 40).into());
        let iconified = pose(0, 0, 400, 200).iconified(icon);
        assert_eq!(
            iconified.frame,
            Rectangle::new((100.0, 610.0).into(), (40.0, 20.0).into())
        );
    }

    #[test]
    fn a_rectangle_sent_elsewhere_goes_there_from_where_it_is() {
        let start = Instant::now();
        let rect = |x: f64, w: f64| Rectangle::new((x, 10.0).into(), (w, 50.0).into());
        let sent =
            AnimatedRect::at(rect(0.0, 100.0)).toward(rect(200.0, 60.0), Spring::QUICK, start);
        let part_way = sent.value(after(start, 60));
        assert!(
            part_way.loc.x > 0.0 && part_way.loc.x < 200.0,
            "{part_way:?}"
        );
        assert!(
            part_way.size.w < 100.0 && part_way.size.w > 60.0,
            "{part_way:?}"
        );
        assert!(!sent.done(after(start, 60)));
        let back = sent.toward(rect(0.0, 100.0), Spring::QUICK, after(start, 60));
        let turned = back.value(after(start, 60));
        assert!((turned.loc.x - part_way.loc.x).abs() < 1e-9, "{turned:?}");
        assert!(back.done(after(start, 2000)));
        assert_eq!(back.value(after(start, 2000)), rect(0.0, 100.0));
    }

    #[test]
    fn a_reshaped_window_grows_into_its_new_shape_as_its_old_picture_fades() {
        let start = Instant::now();
        let (was, here) = (pose(0, 0, 100, 100), pose(0, 0, 800, 600));
        let motion = Motion::new(Kind::Reshape, was, None, start, 1.0);
        let halfway = after(start, 100);
        let width = motion.pose(halfway, here).frame.size.w;
        assert!(width > 100.0 && width < 800.0, "{width}");
        let share = motion.reshaping(halfway).expect("reshaping");
        assert!(share > 0.1 && share < 0.9, "{share}");
    }

    #[test]
    fn shifting_a_retargeted_motion_shifts_its_destination_too() {
        let start = Instant::now();
        let from = pose(0, 0, 200, 100);
        let first_to = pose(100, 0, 200, 100);
        let second_to = pose(300, 0, 200, 100);
        let mut motion = Motion::new(Kind::Spread, from, Some(first_to), start, 1.0);
        let mid = after(start, 60);
        motion.retarget(second_to, Spring::SMOOTH, mid);
        let before = motion.pose(after(mid, 40), from).frame.loc;
        motion.shift(Point::from((50.0, 25.0)));
        let shifted = motion.pose(after(mid, 40), from).frame.loc;
        assert!(
            (shifted.x - (before.x + 50.0)).abs() < 1e-6,
            "{before:?} -> {shifted:?}"
        );
        assert!(
            (shifted.y - (before.y + 25.0)).abs() < 1e-6,
            "{before:?} -> {shifted:?}"
        );
    }

    #[test]
    fn rate_of_a_retargeted_motion_matches_its_pose_derivative() {
        let start = Instant::now();
        let from = pose(0, 0, 200, 100);
        let first_to = pose(100, 0, 200, 100);
        let second_to = pose(400, 0, 200, 100);
        let mut motion = Motion::new(Kind::Spread, from, Some(first_to), start, 1.0);
        let mid = after(start, 80);
        motion.retarget(second_to, Spring::SMOOTH, mid);
        let sample = after(mid, 40);
        let dt = Duration::from_micros(100);
        let x0 = motion.pose(sample, from).frame.loc.x;
        let x1 = motion.pose(sample + dt, from).frame.loc.x;
        let numeric = (x1 - x0) / dt.as_secs_f64();
        let analytic = motion.rate(sample, from)[0];
        assert!(
            (analytic - numeric).abs() < 5.0,
            "analytic={analytic} numeric={numeric}"
        );
    }
}
