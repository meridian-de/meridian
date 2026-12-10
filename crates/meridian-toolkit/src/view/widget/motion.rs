//! How a widget moves and changes.

use std::hash::Hash;

use meridian_canvas::{Point, Sine};
use meridian_motion::Spring;

use crate::view::{FadeTransition, Key, Leap, Length, Wave, Widget};

/// How a widget moves and changes: transitions, entrances, and compositor springs.
///
/// See also [`Widget`], [`WidgetLayout`](crate::WidgetLayout),
/// [`WidgetLook`](crate::WidgetLook), [`WidgetInput`](crate::WidgetInput),
/// and [`WidgetAccess`](crate::WidgetAccess).
pub trait WidgetMotion: Widget {
    /// Its place, size, opacity and colors glide to what they change to
    /// on `spring`, which it fades out on when it is taken away. It
    /// appears at once.
    #[must_use]
    fn animate(self, spring: Spring) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().spring = Some(spring);
            view
        })
    }

    /// Has what is in it glide to its new place and size on `spring`,
    /// keeping its own look otherwise, each time `transition` is
    /// another: a sidebar sliding away and the page widening into its room
    /// together. What comes in appears at once.
    #[must_use]
    fn transition(self, spring: Spring, transition: impl Hash) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().transition = Some((spring, Key::of(transition)));
            view
        })
    }

    /// Has its fill go over to another color it is given on `spring`, as
    /// a tint does, while its size and place follow at once.
    #[must_use]
    fn color_transition(self, spring: Spring) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().recolor = Some(spring);
            view
        })
    }

    /// Shakes it as what is refused shakes each time `refusals` changes:
    /// how often what it holds was refused. It shakes no more than it
    /// moves when less motion is asked for.
    #[must_use]
    fn refused(self, refusals: u32) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().refusals = refusals;
            view
        })
    }

    /// Highlights it with a brief one-shot accent pulse each time `count`
    /// changes after it is first drawn, drawing the eye to a target such as
    /// a jumped-to message.
    #[must_use]
    fn attention(self, count: u32) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().attention = count;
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
            view.look_mut().leap = Some(Leap { by, period, leaps });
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
            view.look_mut().wave = Some(Wave { swing, sines });
            view
        })
    }

    /// Has it fade down and back up again and again while `pulsing`, drawn
    /// by the compositor, as what stands for something on its way does;
    /// it rests when less motion is asked for.
    #[must_use]
    fn pulses(self, pulsing: bool) -> Self {
        self.with_view(move |mut view| {
            let look = view.look_mut();
            look.pulse = pulsing;
            look.pulse_phase = None;
            view
        })
    }

    /// Has it pulse opacity along a sine wave offset by `phase` radians while
    /// `pulsing`, allowing staggered multi-dot activity indicators without
    /// client timers.
    #[must_use]
    fn pulses_phased(self, pulsing: bool, phase: f32) -> Self {
        self.with_view(move |mut view| {
            let look = view.look_mut();
            look.pulse = pulsing;
            look.pulse_phase = pulsing.then_some(phase);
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
            let look = view.look_mut();
            let scale = look.arrival.map_or(1.0, |(_, scale, _)| scale);
            look.arrival = Some((Point { x, y }, scale, Key::of(arrival)));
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
            let look = view.look_mut();
            let from = look
                .arrival
                .map_or_else(Point::default, |(from, _, _)| from);
            look.arrival = Some((from, scale, Key::of(arrival)));
            view
        })
    }

    /// Draws it a little smaller while it is pressed, shrinking and
    /// growing back on [`Spring::QUICK`], as a control with room around it
    /// does: a tile or a round button.
    #[must_use]
    fn press_scale(self) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().sinks = true;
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
            view.look_mut().folds = true;
            view
        })
    }

    /// Has it fade in on `spring` when it comes into a parent already drawn,
    /// and fade out on `spring` when taken away. On a surface drawn for the
    /// first time it is there at once.
    #[must_use]
    fn fade_transition(self, spring: Spring) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().fade = Some(FadeTransition {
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
            view.look_mut().fade = Some(FadeTransition {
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
            view.look_mut().fade = Some(FadeTransition {
                spring,
                scale: None,
                offset,
                children_only: false,
            });
            view
        })
    }

    /// Fades an asynchronously decoded picture in on `spring` once its image
    /// arrives after the view has already been drawn. Cached images ready on
    /// the first draw appear at once.
    #[must_use]
    fn fade_on_load(self, spring: Spring) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().fade_on_load = Some(spring);
            view
        })
    }

    /// Initial translation velocity, in logical pixels per second, carried into
    /// this widget's next animated offset change.
    #[must_use]
    fn offset_velocity(self, vx: f32, vy: f32) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().offset_velocity = Some(Point { x: vx, y: vy });
            view
        })
    }

    /// Tells `message` once the compositor reports that this widget's animated
    /// transition has settled.
    #[must_use]
    fn on_settled(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers.get_or_insert().settled = Some(message);
            view
        })
    }
}

impl<W: Widget> WidgetMotion for W {}
