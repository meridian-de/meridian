//! What moves in a GTK program: numbers of widgets on springs, and styles
//! whose transitions run as springs do, at the speed set in
//! `org.meridian.appearance`.

use std::{
    cell::{Cell, RefCell},
    fmt::Write as _,
    rc::Rc,
    time::{Duration, Instant},
};

use gtk::{gdk, gio, glib, prelude::*};

use crate::{Animated, CSS_CURVE, SHAKE, SWING, SWINGS, Spring};

const STYLE: &str = include_str!("widget.css");

thread_local! {
    static APPEARANCE: Option<gio::Settings> = gio::SettingsSchemaSource::default()
        .and_then(|schemas| schemas.lookup("org.meridian.appearance", true))
        .filter(|schema| schema.has_key("animation-speed"))
        .map(|_| gio::Settings::new("org.meridian.appearance"));
    static STYLED: Cell<bool> = const { Cell::new(false) };
}

/// How fast meridian's animations run, 1 as they are made.
pub fn speed() -> f64 {
    APPEARANCE.with(|settings| {
        settings
            .as_ref()
            .map_or(1.0, |settings| settings.double("animation-speed"))
    })
}

/// How long what goes on `spring` still shows: next to nothing of it is
/// left once its response is up.
pub fn lingers(spring: Spring) -> Duration {
    Duration::from_secs_f64(spring.at_speed(speed()).response)
}

/// Whether the user asked for less motion: what the interface asks of GTK,
/// which the portal fills in.
pub fn reduced() -> bool {
    gtk::Settings::default().is_some_and(|settings| {
        settings.gtk_interface_reduced_motion() == gtk::ReducedMotion::Reduce
    })
}

fn scaled(msec: u32, speed: f64) -> u32 {
    (f64::from(msec) / speed.max(0.01)).round() as u32
}

/// Styles the whole display with `css`, every `<n>ms` in it at the speed of
/// the animations, and again whenever that changes. Its transitions can run
/// on the springs: `var(--quick)`, `var(--swift)`, `var(--smooth)` and
/// `var(--slow)` are each a length and a curve. What is refused and has the
/// class `shakes` shakes while it has the class `refused`.
pub fn add_timed_style(css: &'static str) {
    if !STYLED.replace(true) {
        add_scaled(springs_style());
    }
    add_scaled(css.to_owned());
}

fn springs_style() -> String {
    let token =
        |name: &str, spring: Spring| format!("--{name}: {}ms {CSS_CURVE};", spring.css_millis());
    let mut swings = String::new();
    for (when, share) in SWINGS {
        // Adding 0 makes -0 a plain 0.
        let out = SWING * share + 0.0;
        let _ = write!(
            swings,
            " {:.0}% {{ transform: translateX({out:.0}px); }}",
            when * 100.0
        );
    }
    format!(
        ":root {{ {} {} {} {} }}\n\
         @keyframes refused {{ 0% {{ transform: translateX(0); }}{swings} }}\n\
         .shakes.refused {{ animation: refused {}ms ease-in-out; }}\n{STYLE}",
        token("quick", Spring::QUICK),
        token("swift", Spring::SWIFT),
        token("smooth", Spring::SMOOTH),
        token("slow", Spring::SLOW),
        SHAKE.as_millis(),
    )
}

fn add_scaled(css: String) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&timed(&css, speed()));
    follow_reduced_motion(&provider);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    APPEARANCE.with(|settings| {
        if let Some(settings) = settings {
            settings.connect_changed(Some("animation-speed"), move |_, _| {
                provider.load_from_string(&timed(&css, speed()));
            });
        }
    });
}

fn follow_reduced_motion(provider: &gtk::CssProvider) {
    let set = |provider: &gtk::CssProvider| {
        provider.set_prefers_reduced_motion(if reduced() {
            gtk::ReducedMotion::Reduce
        } else {
            gtk::ReducedMotion::NoPreference
        });
    };
    set(provider);
    if let Some(settings) = gtk::Settings::default() {
        let provider = provider.clone();
        settings.connect_gtk_interface_reduced_motion_notify(move |_| set(&provider));
    }
}

fn timed(css: &str, speed: f64) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(at) = rest.find("ms") {
        let digits = rest[..at]
            .bytes()
            .rev()
            .take_while(u8::is_ascii_digit)
            .count();
        let start = at - digits;
        out.push_str(&rest[..start]);
        match rest[start..at].parse::<u32>() {
            Ok(msec) => out.push_str(&scaled(msec, speed).to_string()),
            Err(_) => out.push_str(&rest[start..at]),
        }
        out.push_str("ms");
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

fn enabled() -> bool {
    gtk::Settings::default().is_none_or(|settings| settings.is_gtk_enable_animations())
}

const NEAR: f64 = 0.01;

/// The most of a spring's time one frame takes up: two at 60 a second. A
/// frame slow to draw, as the first of a card just put together is, slows
/// what moves down rather than showing it already there.
const MOST_STEP: Duration = Duration::from_millis(34);

/// A number of a widget's on a spring: moved along with the widget's
/// frames, and sent on from where it is, at the speed it has.
#[derive(Clone)]
pub struct Sprung {
    widget: glib::WeakRef<gtk::Widget>,
    inner: Rc<Inner>,
}

struct Inner {
    value: Cell<Animated>,
    time: Cell<(Instant, Instant, Option<i64>)>,
    at: Cell<f64>,
    moved: Box<dyn Fn(f64)>,
    moving: RefCell<Option<(gtk::TickCallbackId, glib::SignalHandlerId)>>,
    done: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl Inner {
    fn tell(&self, value: f64) {
        self.at.set(value);
        (self.moved)(value);
    }

    fn step(&self, frame: i64) -> Instant {
        let (time, sent, last) = self.time.get();
        let took = last.map_or_else(
            || sent.elapsed(),
            |last| Duration::from_micros(u64::try_from(frame - last).unwrap_or(0)),
        );
        let time = time + took.min(MOST_STEP);
        self.time.set((time, sent, Some(frame)));
        time
    }

    fn halt(&self, widget: &gtk::Widget) {
        if let Some((tick, unmapped)) = self.moving.take() {
            tick.remove();
            widget.disconnect(unmapped);
        }
    }

    fn arrive(&self, widget: &gtk::Widget) {
        self.halt(widget);
        let to = self.value.get().target();
        self.value.set(Animated::at(to));
        self.tell(to);
        if let Some(done) = self.done.take() {
            done();
        }
    }
}

impl Sprung {
    /// At `value`, with `moved` told of it as it moves.
    pub fn new(widget: &impl IsA<gtk::Widget>, value: f64, moved: impl Fn(f64) + 'static) -> Self {
        Self {
            widget: widget.upcast_ref().downgrade(),
            inner: Rc::new(Inner {
                value: Cell::new(Animated::at(value)),
                time: Cell::new((Instant::now(), Instant::now(), None)),
                at: Cell::new(value),
                moved: Box::new(moved),
                moving: RefCell::default(),
                done: RefCell::default(),
            }),
        }
    }

    /// Where it is as of the last frame, the same all through one.
    pub fn value(&self) -> f64 {
        self.inner.at.get()
    }

    /// Where it was last sent, or put.
    pub fn target(&self) -> f64 {
        self.inner.value.get().target()
    }

    /// Puts it at `value` at once.
    pub fn set(&self, value: f64) {
        self.stop();
        self.inner.value.set(Animated::at(value));
        self.inner.tell(value);
    }

    /// Stops where it is; what waited for it to arrive is not run.
    pub fn stop(&self) {
        if let Some(widget) = self.widget.upgrade() {
            self.inner.halt(&widget);
        }
        self.inner.done.replace(None);
        self.inner.value.set(Animated::at(self.value()));
    }

    /// Sends it to `to` on `spring` at the speed of meridian's animations,
    /// then runs `done`: at once without animations, or while the widget is
    /// not shown. Sent elsewhere first, `done` is not run.
    pub fn to(&self, to: f64, spring: Spring, done: impl FnOnce() + 'static) {
        self.send(
            spring,
            |value, spring, now| value.toward(to, spring, now),
            Some(Box::new(done)),
        );
    }

    /// Moves it `by` at once, keeping its speed, and sends it on from there
    /// to where it was going on `spring` without going past; what waits for
    /// it to arrive still does.
    pub fn shift(&self, by: f64, spring: Spring) {
        self.send(
            spring,
            |value, spring, now| {
                Animated::landing(
                    value.value(now) + by,
                    value.velocity(now),
                    value.target(),
                    spring,
                    now,
                )
            },
            None,
        );
    }

    fn send(
        &self,
        spring: Spring,
        sent: impl FnOnce(Animated, Spring, Instant) -> Animated,
        done: Option<Box<dyn FnOnce()>>,
    ) {
        if self.inner.moving.borrow().is_none() {
            let now = Instant::now();
            self.inner.time.set((now, now, None));
        }
        let now = self.inner.time.get().0;
        let sent = sent(self.inner.value.get(), spring.at_speed(speed()), now);
        let to = sent.target();
        let widget = self.widget.upgrade().filter(WidgetExt::is_mapped);
        let Some(widget) = widget.filter(|_| enabled() && !sent.done(now)) else {
            let done = done.or_else(|| self.inner.done.take());
            self.set(to);
            if let Some(done) = done {
                done();
            }
            return;
        };
        self.inner.value.set(sent);
        // Shifted, it is somewhere else at once.
        self.inner.at.set(sent.value(now));
        if let Some(done) = done {
            self.inner.done.replace(Some(done));
        }
        if self.inner.moving.borrow().is_some() {
            return;
        }
        // Held by its frames, so that it arrives though nothing else keeps
        // it.
        let inner = Rc::clone(&self.inner);
        let tick = widget.add_tick_callback(move |widget, clock| {
            let now = inner.step(clock.frame_time());
            let value = inner.value.get();
            if value.near(now, NEAR) {
                inner.arrive(widget);
                return glib::ControlFlow::Break;
            }
            inner.tell(value.value(now));
            glib::ControlFlow::Continue
        });
        // Off the screen it has no frames to move on, and is where it was
        // going.
        let inner = Rc::downgrade(&self.inner);
        let unmapped = widget.connect_unmap(move |widget| {
            if let Some(inner) = inner.upgrade() {
                inner.arrive(widget);
            }
        });
        self.inner.moving.replace(Some((tick, unmapped)));
    }
}

/// `spring` for what moves or grows, which is there at once when less
/// motion is asked for.
pub fn travelling(spring: Spring) -> Spring {
    if reduced() {
        spring.at_speed(f64::INFINITY)
    } else {
        spring
    }
}

/// Fades a widget in and out through its opacity, rather than a style's,
/// so that glass under it fades along.
#[derive(Clone)]
pub struct Fade {
    opacity: Sprung,
}

impl Fade {
    pub fn new(widget: &impl IsA<gtk::Widget>) -> Self {
        let faded = widget.clone().upcast::<gtk::Widget>();
        Self {
            opacity: Sprung::new(widget, faded.opacity(), move |opacity| {
                faded.set_opacity(opacity.clamp(0.0, 1.0));
            }),
        }
    }

    /// Shown or gone at once.
    pub fn set(&self, shown: bool) {
        self.opacity.set(if shown { 1.0 } else { 0.0 });
    }

    /// From wherever it is, on `spring`, then runs `done`.
    pub fn to(&self, shown: bool, spring: Spring, done: impl FnOnce() + 'static) {
        self.opacity.to(if shown { 1.0 } else { 0.0 }, spring, done);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_found_among_the_rest() {
        assert_eq!(
            timed(
                "transition: opacity 200ms ease, min-width 15ms; margin: 3px",
                0.5
            ),
            "transition: opacity 400ms ease, min-width 30ms; margin: 3px"
        );
        assert_eq!(timed("items, 0ms", 2.0), "items, 0ms");
    }

    #[test]
    fn the_springs_style_follows_the_speed() {
        let style = timed(&springs_style(), 2.0);
        assert!(
            style.contains(&format!("--quick: {}ms", Spring::QUICK.css_millis() / 2)),
            "{style}"
        );
    }

    #[test]
    fn the_shake_is_written_as_css_keyframes() {
        let style = springs_style();
        assert!(
            style.contains(
                "@keyframes refused { 0% { transform: translateX(0); } \
                 15% { transform: translateX(-12px); } 35% { transform: translateX(10px); } \
                 55% { transform: translateX(-7px); } 75% { transform: translateX(4px); } \
                 90% { transform: translateX(-2px); } 100% { transform: translateX(0px); } }\n\
                 .shakes.refused { animation: refused 450ms ease-in-out; }"
            ),
            "{style}"
        );
    }
}
