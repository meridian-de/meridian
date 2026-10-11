//! Meridian's own animations run on the springs the compositor's do, at
//! the speed set in `org.meridian.appearance`: what is timed here instead
//! is at speed 1.

use adw::prelude::*;
pub use meridian_motion::{
    Crossfade, Fade, Spring, Sprung, add_timed_style, lingers, reduced, speed, travelling,
};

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

/// What libadwaita's own springs are given to move as `spring` does, at
/// the speed of meridian's animations.
pub fn spring_params(spring: Spring) -> adw::SpringParams {
    adw::SpringParams::new(1.0, 1.0, spring.at_speed(speed()).stiffness())
}

/// Whether what moves for its own sake, as bars dancing to a song, may
/// move on `widget`: animations on, and no less motion asked for.
pub fn may_move(widget: &impl IsA<gtk::Widget>) -> bool {
    widget.settings().is_gtk_enable_animations() && !reduced()
}

/// Microseconds between two frames of what moves for its own sake: about
/// thirty a second, which is smooth enough for it and spares the GPU.
pub const IDLE_FRAME: i64 = 33_333;

/// `msec` at the speed of meridian's animations.
pub fn at_speed(msec: u32) -> u32 {
    (f64::from(msec) / speed().max(0.01)).round() as u32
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
    use std::{cell::Cell, rc::Rc, time::Duration};

    use super::*;
    use crate::probe::{in_session, show, spin, spin_until};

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

    #[test]
    fn a_style_moves_on_a_spring_it_names() {
        in_session(|| {
            add_timed_style(
                ".springing { min-width: 0; transition: min-width var(--slow); }
                 .springing.wide { min-width: 200px; }",
            );
            let probe = gtk::Box::builder().css_classes(["springing"]).build();
            let _window = show(&probe);
            // Changed in a window's first moments, a style takes no
            // transition.
            spin(Duration::from_millis(300));
            probe.add_css_class("wide");
            spin(Duration::from_millis(100));
            let width = probe.measure(gtk::Orientation::Horizontal, -1).0;
            assert!(width > 0 && width < 200, "at {width}");
            spin_until("it there", || {
                probe.measure(gtk::Orientation::Horizontal, -1).0 == 200
            });
        });
    }

    #[test]
    fn a_crossfade_fades_one_in_as_the_other_fades_out() {
        in_session(|| {
            let (first, second) = (
                gtk::Label::new(Some("first")),
                gtk::Label::new(Some("second")),
            );
            let crossfade = Crossfade::default();
            crossfade.add(&first);
            crossfade.add(&second);
            let _window = show(&crossfade);
            assert!(!second.is_child_visible());
            crossfade.show(&second, Spring::new(2.0));
            spin_until("both on their way", || {
                first.opacity() < 0.9 && second.opacity() > 0.1
            });
            assert!(first.is_child_visible() && second.is_child_visible());
            assert!(!first.can_target() && second.can_target());
            crossfade.show(&first, Spring::QUICK);
            spin_until("the first back alone", || !second.is_child_visible());
            assert!((first.opacity() - 1.0).abs() < 1e-9);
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
