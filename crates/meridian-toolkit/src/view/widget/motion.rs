//! How a widget moves and changes.

use std::hash::Hash;

use meridian_canvas::{Driver, Point, Sine};
use meridian_motion::Spring;

use crate::view::{FadeTransition, Key, Leap, Length, Pose, Wave, Widget};

/// How a widget moves and changes: transitions, entrances and motions the compositor runs.
pub trait WidgetMotion: Widget {
    /// Its place, size, opacity and colors glide to what they change to
    /// on `spring`, which it fades out on when it is taken away. It
    /// appears at once.
    #[must_use]
    fn animate(self, spring: Spring) -> Self {
        self.with_view(move |mut view| {
            view.look.spring = Some(spring);
            view
        })
    }

    /// Has its fill go over to another color it is given on `spring`, as
    /// a tint does, while its size and place follow at once.
    #[must_use]
    fn color_transition(self, spring: Spring) -> Self {
        self.with_view(move |mut view| {
            view.look.recolor = Some(spring);
            view
        })
    }

    /// Shakes it as what is refused shakes each time `refusals` changes:
    /// how often what it holds was refused. It shakes no more than it
    /// moves when less motion is asked for.
    #[must_use]
    fn refused(self, refusals: u32) -> Self {
        self.with_view(move |mut view| {
            view.look.refusals = refusals;
            view
        })
    }

    /// Has it leap up `height` and back down along a parabola, a leap
    /// every `period` seconds at the usual pace, as an icon does while its
    /// app starts, coming to rest after `leaps` leaps counted from when it
    /// began, or going on while `leaps` is 0; told later how many, it
    /// lands once the leap it is in comes down. One no longer leaping
    /// finishes its leaps, or comes down at once on a spring from leaping
    /// on. It leaps by moving its group, so it is to be a view of its own,
    /// at rest where it is laid out: inside the one that moves.
    #[must_use]
    fn bounce(self, height: impl Into<Length>, period: f32, leaps: u32) -> Self {
        let height = height.into().0;
        self.with_view(move |view| view.bounce_toward((0.0, -height), period, leaps))
    }

    /// Has it leap as [`WidgetMotion::bounce`] does, but `by` across and down at
    /// the top of each leap: away from the side of the display a dock
    /// along it is on.
    #[must_use]
    fn bounce_toward(self, by: (f32, f32), period: f32, leaps: u32) -> Self {
        self.with_view(move |mut view| {
            view.look.leap = Some(Leap { by, period, leaps });
            view
        })
    }

    /// Has it go from how it is described to how `to` poses it as `by`
    /// comes in from 0 to 1, drawn by the compositor as `by` moves: the
    /// header that grows as the Control Center comes down, the small clock
    /// it takes the place of. It is posed by moving its group, as a leap is.
    #[must_use]
    fn driven(self, by: Driver, to: Pose) -> Self {
        self.with_view(move |view| view.driven_until(by, 1.0, to))
    }

    /// The same, all the way posed once `by` is at `until` and staying so
    /// on to 1: what changes as soon as a sheet coming down is under it.
    #[must_use]
    fn driven_until(self, by: Driver, until: f32, to: Pose) -> Self {
        self.with_view(move |mut view| {
            view.look.driven = Some((by, until.clamp(f32::MIN_POSITIVE, 1.0), to));
            view
        })
    }

    /// Has its fill grow and shrink about its middle, up to `swing` taller
    /// and as much shorter as the sum of `sines` says, for as long as it
    /// is described so, drawn by the compositor; one no longer waving
    /// glides back on a spring.
    #[must_use]
    fn waving(self, swing: f32, sines: [Sine; 3]) -> Self {
        self.with_view(move |mut view| {
            view.look.wave = Some(Wave { swing, sines });
            view
        })
    }

    /// Has it fade down and back up again and again while `pulsing`, drawn
    /// by the compositor, as what stands for something on its way does;
    /// it rests when less motion is asked for.
    #[must_use]
    fn pulses(self, pulsing: bool) -> Self {
        self.with_view(move |mut view| {
            view.look.pulse = pulsing;
            view
        })
    }

    /// Has it come from `x` and `y` away from where it is drawn each time
    /// `arrival` is another, there at once and gliding to its place on its
    /// spring: what is let go of somewhere going into its place from there.
    /// It comes at the scale [`WidgetMotion::enter_scaled`] gives it too,
    /// and unturned, turning as it goes.
    #[must_use]
    fn enter_from(self, x: impl Into<Length>, y: impl Into<Length>, arrival: impl Hash) -> Self {
        let x = x.into().0;
        let y = y.into().0;
        self.with_view(move |mut view| {
            let scale = view.look.arrival.map_or(1.0, |(_, scale, _)| scale);
            view.look.arrival = Some((Point { x, y }, scale, Key::of(arrival)));
            view
        })
    }

    /// Has it come from `scale` times its size about its middle each time
    /// `arrival` is another, there at once and shrinking or growing to its
    /// size on its spring; from where [`WidgetMotion::enter_from`] says too, as
    /// a page grows out of what opened it.
    #[must_use]
    fn enter_scaled(self, scale: f32, arrival: impl Hash) -> Self {
        self.with_view(move |mut view| {
            let from = view
                .look
                .arrival
                .map_or_else(Point::default, |(from, _, _)| from);
            view.look.arrival = Some((from, scale, Key::of(arrival)));
            view
        })
    }

    /// Draws it a little smaller while it is pressed, shrinking and
    /// growing back on [`Spring::QUICK`], as a control with room around it
    /// does: a tile or a round button.
    #[must_use]
    fn press_scale(self) -> Self {
        self.with_view(move |mut view| {
            view.look.sinks = true;
            view
        })
    }

    /// Has it come into a view already drawn with its clip opening down
    /// from nothing as it fades in, and go with its clip folding back up as
    /// it fades out, on its spring, while what is after it glides into or
    /// out of its room: a row coming into a list or going from it. Rows of
    /// a column coming or going together each open or fold along the edge
    /// of the one above. It is to clip and animate; on a surface drawn for
    /// the first time it is there at once.
    #[must_use]
    fn collapse_transition(self) -> Self {
        self.with_view(move |mut view| {
            view.look.folds = true;
            view
        })
    }

    /// Has it fade in on `spring` when it comes into a parent already drawn,
    /// and fade out on `spring` when taken away. On a surface drawn for the
    /// first time it is there at once.
    #[must_use]
    fn fade_transition(self, spring: Spring) -> Self {
        self.with_view(move |mut view| {
            view.look.fade = Some(FadeTransition {
                spring,
                scale: None,
                offset: Point::default(),
                children_only: false,
            });
            view
        })
    }

    /// Has it fade in on `spring` from `scale` times its size about its
    /// center when it comes into a parent already drawn, and shrink back to
    /// `scale` as it fades out when taken away.
    #[must_use]
    fn fade_scaled(self, spring: Spring, scale: f32) -> Self {
        self.with_view(move |mut view| {
            view.look.fade = Some(FadeTransition {
                spring,
                scale: Some(scale),
                offset: Point::default(),
                children_only: false,
            });
            view
        })
    }

    /// Has it fade in on `spring` from `x` and `y` away from its place when
    /// it comes into a parent already drawn, and slide back to that offset as
    /// it fades out when taken away.
    #[must_use]
    fn slide_fade_transition(
        self,
        spring: Spring,
        x: impl Into<Length>,
        y: impl Into<Length>,
    ) -> Self {
        let offset = Point {
            x: x.into().0,
            y: y.into().0,
        };
        self.with_view(move |mut view| {
            view.look.fade = Some(FadeTransition {
                spring,
                scale: None,
                offset,
                children_only: false,
            });
            view
        })
    }
}

impl<W: Widget> WidgetMotion for W {}
