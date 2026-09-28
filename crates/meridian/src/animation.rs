//! Windows opening, closing, minimizing, coming back and changing shape:
//! where a window shows on its way, as a pose drawn instead of where it is.
//! Input and clients only ever see where windows really are.

use std::time::{Duration, Instant};

use smithay::utils::{Logical, Point, Rectangle};

const SHRINK: f64 = 0.1;
const DOCKED: f64 = 0.2;

/// Where and how a window shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// The frame, titlebar included, in the layout.
    pub frame: Rectangle<f64, Logical>,
    pub alpha: f32,
    /// How far the corners are rounded, from square at 0 to as far as the
    /// window's are at 1.
    pub round: f64,
    /// Scaled as a picture of itself, titlebar, corners and shadow along;
    /// otherwise only what is under the titlebar stretches.
    pub whole: bool,
}

impl Pose {
    /// A window as it is.
    pub fn at(frame: Rectangle<i32, Logical>, rounded: bool) -> Self {
        Self {
            frame: frame.to_f64(),
            alpha: 1.0,
            round: if rounded { 1.0 } else { 0.0 },
            whole: true,
        }
    }

    /// Smaller about its middle, and unseen: where a window opens from and
    /// closes to.
    pub fn shrunk(self) -> Self {
        let frame = self.frame;
        let (w, h) = (frame.size.w * (1.0 - SHRINK), frame.size.h * (1.0 - SHRINK));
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
            whole: to.whole,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Open,
    Close,
    Minimize,
    Restore,
    /// Maximizing, going fullscreen and back.
    Reshape,
    /// Into the overview and out of it.
    Spread,
    /// Minimizing bent down into a dock's icon below, as through a funnel,
    /// and coming back up out of it.
    Bend,
    Unbend,
}

impl Kind {
    fn length(self) -> Duration {
        Duration::from_millis(match self {
            Self::Open | Self::Reshape | Self::Spread => 250,
            Self::Close => 200,
            Self::Minimize | Self::Restore => 400,
            Self::Bend | Self::Unbend => 450,
        })
    }
}

/// A window on its way from how it showed to where it goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    pub kind: Kind,
    from: Pose,
    to: Option<Pose>,
    shifting: Option<Shifting>,
    calm: bool,
    start: Instant,
    length: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Shifting {
    was: Pose,
    start: Instant,
    length: Duration,
}

impl Shifting {
    fn amount(&self, now: Instant) -> f64 {
        if self.length.is_zero() {
            return 1.0;
        }
        ease_both(
            (now.duration_since(self.start).as_secs_f64() / self.length.as_secs_f64()).min(1.0),
        )
    }
}

impl Motion {
    /// Plays at `speed` times the usual pace.
    pub fn new(kind: Kind, from: Pose, to: Option<Pose>, start: Instant, speed: f64) -> Self {
        Self {
            kind,
            from,
            to,
            shifting: None,
            calm: false,
            start,
            length: kind.length().div_f64(speed.max(0.01)),
        }
    }

    /// Only fades when `reduced`, in the place the window goes to, or comes
    /// from.
    #[must_use]
    pub fn calmed(mut self, reduced: bool) -> Self {
        self.calm = reduced;
        self
    }

    fn end(&self, now: Instant, here: Pose) -> Pose {
        let to = self.to.unwrap_or(here);
        self.shifting.map_or(to, |shifting| {
            let amount = shifting.amount(now);
            shifting.was.toward(to, amount, amount)
        })
    }

    /// How far the end has come to where it was last told to be, from 0 to
    /// 1; 1 when it was not moved.
    pub fn settled(&self, now: Instant) -> f64 {
        self.shifting.map_or(1.0, |shifting| shifting.amount(now))
    }

    pub fn done(&self, now: Instant) -> bool {
        now.duration_since(self.start) >= self.length
    }

    /// Ends somewhere else, the end moving over to it by the time the
    /// motion is over, so that the window does not jump as far along as it
    /// is.
    pub fn retarget(&mut self, to: Pose, now: Instant) {
        if self.to.is_some() {
            self.shifting = Some(Shifting {
                was: self.end(now, to),
                start: now,
                length: self.length.mul_f64(1.0 - self.progress(now)),
            });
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
            shifting.was.frame.loc += by;
        }
    }

    /// Goes back the way it came from as far as it got, when it bends: a
    /// window going into its icon coming back out of it, or the other way.
    /// `here` is the window at rest. True when it turned.
    pub fn turn_back(&mut self, here: Pose, now: Instant) -> bool {
        let (kind, from, to) = match (self.kind, self.to) {
            (Kind::Bend, Some(_)) => (Kind::Unbend, self.end(now, here), None),
            (Kind::Unbend, _) => (Kind::Bend, here, Some(self.from)),
            _ => return false,
        };
        let left = self.length.mul_f64(1.0 - self.progress(now));
        *self = Self {
            kind,
            from,
            to,
            // The icon it comes out of goes on moving where it was.
            shifting: self.shifting.filter(|_| kind == Kind::Unbend),
            calm: self.calm,
            start: now.checked_sub(left).unwrap_or(now),
            length: self.length,
        };
        true
    }

    /// How much of the window as it was still shows over it, reshaped.
    pub fn reshaping(&self, now: Instant) -> Option<f64> {
        (self.kind == Kind::Reshape).then(|| 1.0 - ease_gently(self.progress(now)))
    }

    /// How far a window bending into its icon is, from 0 as it is to 1 in
    /// the icon, when it is.
    pub fn bent(&self, now: Instant) -> Option<f64> {
        if self.calm {
            return None;
        }
        match self.kind {
            Kind::Bend => Some(self.progress(now)),
            Kind::Unbend => Some(1.0 - self.progress(now)),
            _ => None,
        }
    }

    fn progress(&self, now: Instant) -> f64 {
        if self.length.is_zero() {
            return 1.0;
        }
        (now.duration_since(self.start).as_secs_f64() / self.length.as_secs_f64()).min(1.0)
    }

    fn faded(&self, to: Pose, progress: f64) -> Pose {
        let faded = ease_out(progress);
        let alpha = |from: f32, to: f32| mix(f64::from(from), f64::from(to), faded) as f32;
        match self.kind {
            Kind::Close | Kind::Minimize | Kind::Bend => Pose {
                alpha: alpha(self.from.alpha, to.alpha),
                ..self.from
            },
            Kind::Open | Kind::Restore | Kind::Unbend => Pose {
                alpha: alpha(self.from.alpha, to.alpha),
                ..to
            },
            Kind::Spread => Pose {
                alpha: alpha(0.0, to.alpha),
                ..to
            },
            Kind::Reshape => Pose { whole: false, ..to },
        }
    }

    /// How the window shows at `now`, given where it is.
    pub fn pose(&self, now: Instant, here: Pose) -> Pose {
        let to = self.end(now, here);
        let progress = self.progress(now);
        if self.calm {
            return self.faded(to, progress);
        }
        let (along, faded) = match self.kind {
            Kind::Open | Kind::Close | Kind::Spread => (ease_out(progress), ease_out(progress)),
            // Picking up speed on the way down, and fading only once there.
            Kind::Minimize | Kind::Bend => (ease_both(progress), smoothstep(0.5, 1.0, progress)),
            Kind::Restore | Kind::Unbend => (ease_out(progress), smoothstep(0.0, 0.25, progress)),
            Kind::Reshape => (ease_gently(progress), ease_gently(progress)),
        };
        let mut pose = self.from.toward(to, along, faded);
        // Reshaped, the titlebar keeps its height, and only what is under it
        // stretches.
        pose.whole = self.kind != Kind::Reshape;
        pose
    }
}

/// A window's look going over to another, as its shadow does when it gains
/// or loses the focus.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fade {
    start: Instant,
    length: Duration,
}

impl Fade {
    pub fn new(start: Instant, speed: f64) -> Self {
        Self {
            start,
            length: Duration::from_millis(200).div_f64(speed.max(0.01)),
        }
    }

    pub fn done(&self, now: Instant) -> bool {
        now.duration_since(self.start) >= self.length
    }

    /// How far over to the new look, from 0 to 1.
    pub fn amount(&self, now: Instant) -> f64 {
        ease_out(
            (now.duration_since(self.start).as_secs_f64() / self.length.as_secs_f64()).min(1.0),
        )
    }
}

/// Something shown by degrees, from 0 to 1, going over to another degree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ramp {
    from: f64,
    to: f64,
    start: Instant,
    length: Duration,
}

impl Ramp {
    /// Resting at `value`.
    pub fn at(value: f64) -> Self {
        Self {
            from: value,
            to: value,
            start: Instant::now(),
            length: Duration::ZERO,
        }
    }

    /// Going over to `to` from wherever it is at `now`, at `speed` times the
    /// usual pace; at once when `speed` is infinite.
    pub fn toward(self, to: f64, now: Instant, speed: f64) -> Self {
        Self {
            from: self.value(now),
            to,
            start: now,
            length: Duration::from_millis(250).div_f64(speed.max(0.01)),
        }
    }

    pub fn value(&self, now: Instant) -> f64 {
        let elapsed = now.duration_since(self.start).as_secs_f64();
        let progress = if self.length.is_zero() {
            1.0
        } else {
            (elapsed / self.length.as_secs_f64()).min(1.0)
        };
        mix(self.from, self.to, ease_out(progress))
    }

    pub fn done(&self, now: Instant) -> bool {
        now.duration_since(self.start) >= self.length
    }
}

impl Default for Ramp {
    fn default() -> Self {
        Self {
            from: 0.0,
            to: 0.0,
            start: Instant::now(),
            length: Duration::ZERO,
        }
    }
}

/// One workspace sliding out of the layout while the next slides in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slide {
    start: Instant,
    length: Duration,
    direction: f64,
    calm: bool,
}

impl Slide {
    /// To a workspace further right when `rightwards`, so the one left
    /// goes out to the left.
    pub fn new(start: Instant, speed: f64, rightwards: bool) -> Self {
        Self {
            start,
            length: Duration::from_millis(250).div_f64(speed.max(0.01)),
            direction: if rightwards { -1.0 } else { 1.0 },
            calm: false,
        }
    }

    /// Fades one over to the other when `reduced`, in the same time.
    #[must_use]
    pub fn calmed(mut self, reduced: bool) -> Self {
        self.calm = reduced;
        self
    }

    pub fn done(&self, now: Instant) -> bool {
        now.duration_since(self.start) >= self.length
    }

    /// How far across the workspace leaving is at `now`, and the one
    /// coming in, with the layout this wide.
    pub fn offsets(&self, now: Instant, width: f64) -> (f64, f64) {
        if self.calm {
            return (0.0, 0.0);
        }
        let leaving = self.along(now) * width * self.direction;
        (leaving, leaving - self.direction * width)
    }

    /// How opaque the workspace leaving is at `now`, and the one coming in.
    pub fn opacities(&self, now: Instant) -> (f32, f32) {
        if !self.calm {
            return (1.0, 1.0);
        }
        let coming = self.along(now);
        ((1.0 - coming) as f32, coming as f32)
    }

    fn along(&self, now: Instant) -> f64 {
        ease_out(
            (now.duration_since(self.start).as_secs_f64() / self.length.as_secs_f64()).min(1.0),
        )
    }
}

pub(crate) fn mix(from: f64, to: f64, along: f64) -> f64 {
    from + (to - from) * along
}

pub(crate) fn ease_out(progress: f64) -> f64 {
    1.0 - (1.0 - progress).powi(3)
}

pub(crate) fn ease_both(progress: f64) -> f64 {
    if progress < 0.5 {
        4.0 * progress.powi(3)
    } else {
        1.0 - (-2.0 * progress + 2.0).powi(3) / 2.0
    }
}

/// Quadratic, slowing into place.
fn ease_gently(progress: f64) -> f64 {
    1.0 - (1.0 - progress).powi(2)
}

fn smoothstep(from: f64, to: f64, value: f64) -> f64 {
    let t = ((value - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(x: i32, y: i32, w: i32, h: i32) -> Pose {
        Pose::at(Rectangle::new((x, y).into(), (w, h).into()), true)
    }

    #[test]
    fn easings_run_from_zero_to_one() {
        for ease in [ease_out, ease_both, ease_gently] {
            assert!(ease(0.0).abs() < 1e-9);
            assert!((ease(1.0) - 1.0).abs() < 1e-9);
            assert!((0.0..=1.0).contains(&ease(0.5)));
        }
    }

    #[test]
    fn a_motion_starts_where_it_was_and_ends_where_the_window_is() {
        let start = Instant::now();
        let here = pose(100, 100, 400, 300);
        let motion = Motion::new(Kind::Open, here.shrunk(), None, start, 1.0);
        assert_eq!(motion.pose(start, here), here.shrunk());
        let end = start + Duration::from_millis(250);
        assert!(motion.done(end));
        assert_eq!(motion.pose(end, here), here);
    }

    #[test]
    fn speed_shortens_a_motion() {
        let start = Instant::now();
        let here = pose(0, 0, 100, 100);
        let fast = Motion::new(Kind::Close, here, Some(here.shrunk()), start, 4.0);
        assert!(fast.done(start + Duration::from_millis(50)));
        let slow = Motion::new(Kind::Close, here, Some(here.shrunk()), start, 0.25);
        assert!(!slow.done(start + Duration::from_millis(750)));
    }

    #[test]
    fn a_minimizing_window_fades_only_once_it_is_small() {
        let start = Instant::now();
        let here = pose(0, 0, 400, 300);
        let docked = here.docked(Rectangle::from_size((1000, 800).into()));
        let motion = Motion::new(Kind::Minimize, here, Some(docked), start, 1.0);
        let halfway = motion.pose(start + Duration::from_millis(200), here);
        assert!((halfway.alpha - 1.0).abs() < 1e-6);
        assert!(halfway.frame.size.w < 400.0);
    }

    #[test]
    fn a_bend_turned_back_comes_out_from_as_far_as_it_got() {
        let start = Instant::now();
        let here = pose(0, 0, 400, 300);
        let icon = here.iconified(Rectangle::new((500, 760).into(), (40, 40).into()));
        let mut motion = Motion::new(Kind::Bend, here, Some(icon), start, 1.0);
        let turned = start + Duration::from_millis(150);
        let bent = motion.bent(turned).expect("bending");
        assert!(motion.turn_back(here, turned));
        assert_eq!(motion.kind, Kind::Unbend);
        assert!((motion.bent(turned).expect("unbending") - bent).abs() < 1e-3);
        assert!(motion.done(turned + Duration::from_millis(150)));
        assert_eq!(motion.pose(turned + Duration::from_millis(150), here), here);

        assert!(motion.turn_back(here, turned));
        assert_eq!(motion.kind, Kind::Bend);
        assert!((motion.bent(turned).expect("bending again") - bent).abs() < 1e-3);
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
            let now = start + Duration::from_millis(200);
            let before = motion.pose(now, here);
            motion.retarget(moved, now);
            assert_eq!(motion.pose(now, here), before);
            assert!((motion.settled(now) - 0.0).abs() < 1e-9);
            let end = start + Duration::from_millis(450);
            assert!(motion.done(end));
            assert_eq!(
                motion.pose(end, here),
                motion.pose(end + Duration::from_secs(1), here)
            );
            assert_eq!(motion.pose(end, here).frame, moved.frame);
        }
    }

    #[test]
    fn a_calm_motion_keeps_the_window_where_it_is_and_only_fades_it() {
        let start = Instant::now();
        let here = pose(100, 100, 400, 300);
        let docked = here.docked(Rectangle::from_size((1000, 800).into()));
        let halfway = start + Duration::from_millis(200);
        let leaving = Motion::new(Kind::Minimize, here, Some(docked), start, 1.0).calmed(true);
        let pose = leaving.pose(halfway, here);
        assert_eq!(pose.frame, here.frame);
        assert!(pose.alpha > 0.1 && pose.alpha < 0.9, "{}", pose.alpha);
        assert!(leaving.bent(halfway).is_none());
        let end = start + Duration::from_millis(400);
        assert!(leaving.pose(end, here).alpha <= 0.0);

        let coming = Motion::new(Kind::Restore, docked, None, start, 1.0).calmed(true);
        let pose = coming.pose(halfway, here);
        assert_eq!(pose.frame, here.frame);
        assert!(pose.alpha > 0.1 && pose.alpha < 0.9, "{}", pose.alpha);
        assert_eq!(coming.pose(end, here), here);

        let opening = Motion::new(Kind::Open, here.shrunk(), None, start, 1.0).calmed(true);
        assert_eq!(opening.pose(start, here).frame, here.frame);
        assert!(opening.pose(start, here).alpha <= 0.0);
    }

    #[test]
    fn a_calm_slide_fades_one_workspace_out_and_the_other_in_where_they_are() {
        let start = Instant::now();
        let slide = Slide::new(start, 1.0, true).calmed(true);
        let halfway = start + Duration::from_millis(125);
        assert_eq!(slide.offsets(halfway, 1000.0), (0.0, 0.0));
        let (leaving, coming) = slide.opacities(halfway);
        assert!((leaving + coming - 1.0).abs() < 1e-6);
        assert!(leaving > 0.0 && coming > 0.0);
        assert_eq!(slide.opacities(start), (1.0, 0.0));
        assert_eq!(
            slide.opacities(start + Duration::from_millis(250)),
            (0.0, 1.0)
        );
        let sliding = Slide::new(start, 1.0, true);
        assert_eq!(sliding.opacities(halfway), (1.0, 1.0));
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
    fn a_slide_to_the_right_moves_both_leftwards_until_the_new_one_is_in_place() {
        let start = Instant::now();
        let slide = Slide::new(start, 1.0, true);
        assert_eq!(slide.offsets(start, 1000.0), (0.0, 1000.0));
        let end = start + Duration::from_millis(250);
        assert!(slide.done(end));
        assert_eq!(slide.offsets(end, 1000.0), (-1000.0, 0.0));
    }

    #[test]
    fn a_ramp_goes_over_from_where_it_is() {
        let start = Instant::now();
        let shown = Ramp::default().toward(1.0, start, 1.0);
        assert!(shown.value(start).abs() < 1e-9);
        let halfway = start + Duration::from_millis(125);
        let hiding = shown.toward(0.0, halfway, 1.0);
        assert!((hiding.value(halfway) - shown.value(halfway)).abs() < 1e-9);
        assert!(hiding.done(halfway + Duration::from_millis(250)));
        assert!(
            Ramp::default()
                .toward(1.0, start, f64::INFINITY)
                .done(start)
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
    fn reshaping_keeps_the_titlebar_as_it_is() {
        let start = Instant::now();
        let motion = Motion::new(Kind::Reshape, pose(0, 0, 100, 100), None, start, 1.0);
        assert!(!motion.pose(start, pose(0, 0, 800, 600)).whole);
    }
}
