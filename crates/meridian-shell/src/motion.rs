//! Meridian's own animations run on the springs the compositor's do, at
//! the speed set in `org.meridian.appearance`: what is timed here instead
//! is at speed 1.

use gtk::gdk;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use adw::prelude::*;
use meridian_motion::Animated;
pub use meridian_motion::Spring;

/// A schema's settings, or none when it is not installed.
pub fn settings_if_installed(id: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(id, true)?;
    Some(gio::Settings::new(id))
}

/// Whether `settings` has `key`, which older schemas may lack.
pub fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

thread_local! {
    static APPEARANCE: Option<gio::Settings> = settings_if_installed("org.meridian.appearance");
}

/// `org.meridian.appearance`, when it is installed.
pub fn appearance() -> Option<gio::Settings> {
    APPEARANCE.with(Clone::clone)
}

fn speed() -> f64 {
    appearance().map_or(1.0, |settings| settings.double("animation-speed"))
}

/// How long what goes on `spring` still shows: next to nothing of it is
/// left once its response is up.
pub fn lingers(spring: Spring) -> Duration {
    Duration::from_secs_f64(spring.at_speed(speed()).response)
}

/// `msec` at the speed of meridian's animations.
pub fn at_speed(msec: u32) -> u32 {
    scaled(msec, speed())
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
/// the animations, and again whenever that changes.
pub fn add_timed_style(css: &'static str) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&timed(css, speed()));
    follow_reduced_motion(&provider);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    if let Some(settings) = appearance() {
        settings.connect_changed(Some("animation-speed"), move |_, _| {
            provider.load_from_string(&timed(css, speed()));
        });
    }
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

    /// From wherever it is, on `spring`, then runs `done`.
    pub fn to(&self, shown: bool, spring: Spring, done: impl FnOnce() + 'static) {
        self.opacity.to(if shown { 1.0 } else { 0.0 }, spring, done);
    }
}

/// How the shell's cards come and go: there at once, the card, with its
/// glass and shadow and what is on it, fades out as one. One value from 0,
/// gone, to 1, shown; the app grid alone comes in on it too, and turning
/// back half way goes back the way it came.
pub struct Unfold {
    shown: Sprung,
}

impl Unfold {
    pub fn new(plate: &impl IsA<gtk::Widget>, content: &impl IsA<gtk::Widget>) -> Self {
        Self::moving(plate, content, |_| ())
    }

    /// With `moved` told how far in the card is as it comes and goes.
    pub fn moving(
        plate: &impl IsA<gtk::Widget>,
        content: &impl IsA<gtk::Widget>,
        moved: impl Fn(f64) + 'static,
    ) -> Self {
        let (card, content) = (
            plate.clone().upcast::<gtk::Widget>(),
            content.clone().upcast::<gtk::Widget>(),
        );
        Self {
            shown: Sprung::new(plate, 1.0, move |shown| {
                pose(&card, &content, &moved, shown);
            }),
        }
    }

    /// Puts it at once where it is before it comes, or once it has.
    pub fn set(&self, shown: bool) {
        self.shown.set(if shown { 1.0 } else { 0.0 });
    }

    /// Comes in, or goes, from where it is, then runs `done`.
    pub fn to(&self, shown: bool, done: impl FnOnce() + 'static) {
        self.on(shown, Spring::SWIFT, done);
    }

    fn on(&self, shown: bool, spring: Spring, done: impl FnOnce() + 'static) {
        self.shown.to(if shown { 1.0 } else { 0.0 }, spring, done);
    }

    /// Stops where it is.
    pub fn stop(&self) {
        self.shown.stop();
    }
}

fn pose(plate: &gtk::Widget, content: &gtk::Widget, moved: &dyn Fn(f64), shown: f64) {
    let shown = shown.clamp(0.0, 1.0);
    // Asked for less motion, the card is there or not, where it comes to
    // rest, and only what is on it fades: its glass is not faded into.
    let (plate_in, content_in) = if reduced() {
        (f64::from(u8::from(shown > 0.0)), shown)
    } else {
        (shown, 1.0)
    };
    plate.set_opacity(plate_in);
    content.set_opacity(content_in);
    moved(plate_in);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::{in_session, show, spin, spin_until};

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
    fn a_fade_turned_back_carries_on_from_where_it_was_as_fast_as_it_went() {
        in_session(|| {
            let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let _window = show(&widget);
            let fade = Fade::new(&widget);
            let slow = Spring::new(4.0);
            fade.to(false, slow, || ());
            spin_until("the fade under way", || widget.opacity() < 0.9);
            let before = widget.opacity();
            assert!(before > 0.05 && before < 0.95, "{before}");
            fade.to(true, slow, || ());
            let after = widget.opacity();
            assert!((before - after).abs() < 0.01, "{before} then {after}");
            spin_until("it going on down a moment", || widget.opacity() < after);
            spin_until("it coming back", || widget.opacity() > after);
        });
    }

    fn card() -> (gtk::Box, gtk::Box, Unfold) {
        let (plate, content) = (
            gtk::Box::new(gtk::Orientation::Vertical, 0),
            gtk::Box::new(gtk::Orientation::Vertical, 0),
        );
        plate.append(&content);
        let unfold = Unfold::new(&plate, &content);
        (plate, content, unfold)
    }

    #[test]
    fn a_fold_is_done_when_it_ends_and_not_when_turned_back() {
        in_session(|| {
            let (plate, _content, unfold) = card();
            let _window = show(&plate);
            let done = Rc::new(Cell::new(0));
            let counted = || {
                let done = Rc::clone(&done);
                move || done.set(done.get() + 1)
            };
            unfold.on(false, Spring::new(60.0), counted());
            spin(Duration::from_millis(100));
            assert_eq!(done.get(), 0, "still folding");
            let back = Rc::new(Cell::new(false));
            let turned = Rc::clone(&back);
            unfold.on(true, Spring::QUICK, move || turned.set(true));
            spin_until("it back in", || back.get());
            assert_eq!(done.get(), 0, "turned back before it ended");
            unfold.to(false, counted());
            spin_until("it folded", || done.get() == 1);
            assert!(plate.opacity() <= 0.0);
        });
    }

    #[test]
    fn a_fold_is_done_at_once_without_animations() {
        in_session(|| {
            let (plate, _content, unfold) = card();
            let _window = show(&plate);
            let done = Rc::new(Cell::new(false));
            gtk::Settings::default()
                .unwrap()
                .set_gtk_enable_animations(false);
            let folded = Rc::clone(&done);
            unfold.to(false, move || folded.set(true));
            assert!(done.get());
            assert!(plate.opacity() <= 0.0);
        });
    }

    fn ask_for_less_motion(reduced: bool) {
        gtk::Settings::default()
            .expect("settings")
            .set_gtk_interface_reduced_motion(if reduced {
                gtk::ReducedMotion::Reduce
            } else {
                gtk::ReducedMotion::NoPreference
            });
    }

    fn unfolding() -> (f64, f64) {
        let (plate, content) = (
            gtk::Box::new(gtk::Orientation::Vertical, 0),
            gtk::Box::new(gtk::Orientation::Vertical, 0),
        );
        plate.append(&content);
        let least = Rc::new(Cell::new(1.0_f64));
        let seen = Rc::clone(&least);
        let unfold = Unfold::moving(&plate, &content, move |shown| {
            seen.set(seen.get().min(shown));
        });
        let _window = show(&plate);
        unfold.set(false);
        least.set(1.0);
        unfold.on(true, Spring::new(30.0), || ());
        spin_until("the card coming in", || plate.opacity() > 0.0);
        (least.get(), plate.opacity())
    }

    #[test]
    fn a_card_unfolding_fades_in_and_moves_unless_less_motion_is_asked_for() {
        in_session(|| {
            let (moved, shows) = unfolding();
            assert!(moved < 0.5 && shows < 1.0, "in by {moved}, showing {shows}");
            ask_for_less_motion(true);
            let (moved, shows) = unfolding();
            assert!(
                (moved - 1.0).abs() < 1e-9 && (shows - 1.0).abs() < 1e-9,
                "in by {moved}, showing {shows}"
            );
        });
    }

    #[test]
    fn styles_take_the_ask_for_less_motion_as_it_changes() {
        in_session(|| {
            add_timed_style(
                ".probe { min-width: 11px; }
                 @media (prefers-reduced-motion: reduce) { .probe { min-width: 77px; } }",
            );
            let probe = gtk::Box::builder().css_classes(["probe"]).build();
            let _window = show(&probe);
            let width = || probe.measure(gtk::Orientation::Horizontal, -1).0;
            assert_eq!(width(), 11);
            ask_for_less_motion(true);
            spin_until("the wider style", || width() == 77);
            ask_for_less_motion(false);
            spin_until("the narrower style", || width() == 11);
        });
    }

    fn sent(widget: &gtk::Box, spring: Spring) -> (Rc<Cell<f64>>, Rc<Cell<bool>>) {
        let (at, done) = (Rc::new(Cell::new(0.0)), Rc::new(Cell::new(false)));
        let seen = Rc::clone(&at);
        let number = Sprung::new(widget, 0.0, move |value| seen.set(value));
        let arrived = Rc::clone(&done);
        number.to(1.0, spring, move || arrived.set(true));
        (at, done)
    }

    #[test]
    fn what_travels_is_there_at_once_when_less_motion_is_asked_for() {
        in_session(|| {
            let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let _window = show(&widget);
            let (_, done) = sent(&widget, travelling(Spring::SWIFT));
            assert!(!done.get(), "on its way");
            spin_until("it there", || done.get());
            ask_for_less_motion(true);
            let (at, done) = sent(&widget, travelling(Spring::SWIFT));
            assert!(done.get());
            assert!((at.get() - 1.0).abs() < 1e-9);
        });
    }

    #[test]
    fn a_number_on_its_way_is_there_when_its_widget_leaves_the_screen() {
        in_session(|| {
            let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let window = show(&widget);
            let (at, done) = sent(&widget, Spring::new(60.0));
            spin(Duration::from_millis(100));
            assert!(!done.get() && at.get() < 0.5, "at {}", at.get());
            window.set_visible(false);
            assert!(done.get());
            assert!((at.get() - 1.0).abs() < 1e-9);
        });
    }

    #[test]
    fn a_number_waits_for_a_frame_slow_to_draw() {
        in_session(|| {
            let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let _window = show(&widget);
            let (at, done) = sent(&widget, Spring::SWIFT);
            std::thread::sleep(Duration::from_millis(250));
            spin_until("its first frame", || at.get() > 0.0);
            assert!(!done.get() && at.get() < 0.5, "at {}", at.get());
        });
    }

    #[test]
    fn a_slide_keeps_its_child_in_place_when_less_motion_is_asked_for() {
        in_session(|| {
            let child = gtk::Label::new(Some("moved"));
            let slide = crate::slide::Slide::new(&child);
            let _window = show(&slide);
            let left = || {
                child
                    .compute_bounds(&slide)
                    .map_or(f32::NAN, |bounds| bounds.x())
            };
            slide.set_offset(30.0, 0.0);
            spin_until("the child moved", || (left() - 30.0).abs() < 0.5);
            ask_for_less_motion(true);
            slide.set_offset(30.0, 0.0);
            spin_until("the child in place", || left().abs() < 0.5);
        });
    }
}
