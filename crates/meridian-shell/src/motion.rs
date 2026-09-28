//! Meridian's own animations run at the speed set in
//! `org.meridian.appearance`: the durations here are at speed 1.

use gtk::gdk;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;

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

/// How long something that moves or grows takes: it jumps under reduced
/// motion.
pub fn travel(msec: u32) -> u32 {
    if reduced() { 0 } else { at_speed(msec) }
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

/// Fades a widget in and out through its opacity, rather than a style's,
/// so that glass under it fades along.
pub struct Fade {
    widget: gtk::Widget,
    animation: RefCell<Option<adw::TimedAnimation>>,
}

impl Fade {
    pub fn new(widget: &impl IsA<gtk::Widget>) -> Self {
        Self {
            widget: widget.clone().upcast(),
            animation: RefCell::default(),
        }
    }

    /// From wherever it is, easing out over `msec`, or at once for none.
    pub fn to(&self, shown: bool, msec: u32) {
        if let Some(animation) = self.animation.take() {
            animation.pause();
        }
        let target = if shown { 1.0 } else { 0.0 };
        if msec == 0 {
            self.widget.set_opacity(target);
            return;
        }
        let widget = self.widget.clone();
        let animation = adw::TimedAnimation::new(
            &self.widget,
            self.widget.opacity(),
            target,
            at_speed(msec),
            adw::CallbackAnimationTarget::new(move |opacity| widget.set_opacity(opacity)),
        );
        animation.set_easing(adw::Easing::EaseOutQuad);
        animation.play();
        self.animation.replace(Some(animation));
    }
}

/// How long a card takes to come in, and to go.
pub const UNFOLD_MSEC: u32 = 320;
pub const FOLD_MSEC: u32 = 240;
const PLATE_IN: f64 = 0.6;
const CONTENT_FROM: f64 = 0.35;

/// How the shell's cards come and go: the card first, with its glass and
/// shadow, then what is on it; going, what is on it first, then the card.
/// One value from 0, gone, to 1, shown, moves both, so that turning back
/// half way goes back the way it came.
pub struct Unfold {
    plate: gtk::Widget,
    content: gtk::Widget,
    moved: Rc<dyn Fn(f64)>,
    shown: Rc<Cell<f64>>,
    animation: RefCell<Option<adw::TimedAnimation>>,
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
        Self {
            plate: plate.clone().upcast(),
            content: content.clone().upcast(),
            moved: Rc::new(moved),
            shown: Rc::new(Cell::new(1.0)),
            animation: RefCell::default(),
        }
    }

    /// Puts it at once where it is before it comes, or once it has.
    pub fn set(&self, shown: bool) {
        self.stop();
        self.show_at(if shown { 1.0 } else { 0.0 });
    }

    /// Comes in, or goes, over `msec` of the whole way, then runs `done`.
    pub fn to(&self, shown: bool, msec: u32, done: impl FnOnce() + 'static) {
        self.stop();
        let target = if shown { 1.0 } else { 0.0 };
        let from = self.shown.get();
        let length = (f64::from(at_speed(msec)) * (target - from).abs()).round() as u32;
        if length == 0 {
            self.show_at(target);
            done();
            return;
        }
        let (plate, content, moved, value) = (
            self.plate.clone(),
            self.content.clone(),
            Rc::clone(&self.moved),
            Rc::clone(&self.shown),
        );
        let animation = adw::TimedAnimation::new(
            &self.plate,
            from,
            target,
            length,
            adw::CallbackAnimationTarget::new(move |shown| {
                value.set(shown);
                pose(&plate, &content, moved.as_ref(), shown);
            }),
        );
        animation.set_easing(adw::Easing::Linear);
        let done = RefCell::new(Some(done));
        animation.connect_done(move |_| {
            if let Some(done) = done.take() {
                done();
            }
        });
        animation.play();
        self.animation.replace(Some(animation));
    }

    /// Stops where it is.
    pub fn stop(&self) {
        if let Some(animation) = self.animation.take() {
            animation.pause();
        }
    }

    fn show_at(&self, shown: f64) {
        self.shown.set(shown);
        pose(&self.plate, &self.content, self.moved.as_ref(), shown);
    }
}

fn pose(plate: &gtk::Widget, content: &gtk::Widget, moved: &dyn Fn(f64), shown: f64) {
    let ease = |part: f64| adw::Easing::EaseOutCubic.ease(part.clamp(0.0, 1.0));
    let plate_in = ease(shown / PLATE_IN);
    plate.set_opacity(plate_in);
    content.set_opacity(ease((shown - CONTENT_FROM) / (1.0 - CONTENT_FROM)));
    // Fading only, the card stays where it comes to rest.
    moved(if reduced() { 1.0 } else { plate_in });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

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
    fn a_fade_turned_back_carries_on_from_where_it_was() {
        in_session(|| {
            let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let _window = show(&widget);
            let fade = Fade::new(&widget);
            fade.to(false, 20_000);
            spin_until("the fade under way", || widget.opacity() < 0.9);
            let before = widget.opacity();
            assert!(before > 0.05 && before < 0.95, "{before}");
            fade.to(true, 20_000);
            let after = widget.opacity();
            assert!((before - after).abs() < 0.01, "{before} then {after}");
            spin_until("it going on to shown", || widget.opacity() > after);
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
            unfold.to(false, 60_000, counted());
            spin(Duration::from_millis(100));
            assert_eq!(done.get(), 0, "still folding");
            let back = Rc::new(Cell::new(false));
            let turned = Rc::clone(&back);
            unfold.to(true, 600, move || turned.set(true));
            spin_until("it back in", || back.get());
            assert_eq!(done.get(), 0, "turned back before it ended");
            unfold.to(false, 200, counted());
            spin_until("it folded", || done.get() == 1);
        });
    }

    #[test]
    fn a_fold_is_done_at_once_without_animations_or_length() {
        in_session(|| {
            let (plate, _content, unfold) = card();
            let _window = show(&plate);
            let done = Rc::new(Cell::new(0));
            let counted = || {
                let done = Rc::clone(&done);
                move || done.set(done.get() + 1)
            };
            unfold.to(false, 0, counted());
            assert_eq!(done.get(), 1, "no length");
            unfold.to(true, 0, || ());
            gtk::Settings::default()
                .unwrap()
                .set_gtk_enable_animations(false);
            unfold.to(false, 600, counted());
            assert_eq!(done.get(), 2, "no animations");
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

    fn least_shown_unfolding() -> f64 {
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
        unfold.to(true, 30_000, || ());
        spin_until("the card fading in", || plate.opacity() > 0.0);
        assert!(plate.opacity() < 1.0, "the card fades in");
        least.get()
    }

    #[test]
    fn a_card_unfolding_moves_unless_less_motion_is_asked_for() {
        in_session(|| {
            assert!(least_shown_unfolding() < 0.5, "it moves in");
            ask_for_less_motion(true);
            assert!(
                (least_shown_unfolding() - 1.0).abs() < 1e-9,
                "it stays in place"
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
    fn what_travels_jumps_when_less_motion_is_asked_for() {
        in_session(|| {
            assert!(travel(250) > 0);
            ask_for_less_motion(true);
            assert_eq!(travel(250), 0);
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

    #[test]
    fn an_animation_of_no_length_ends_at_its_end() {
        in_session(|| {
            let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let _window = show(&widget);
            let value = Rc::new(Cell::new(0.0));
            let done = Rc::new(Cell::new(false));
            let seen = Rc::clone(&value);
            let animation = adw::TimedAnimation::new(
                &widget,
                0.0,
                1.0,
                0,
                adw::CallbackAnimationTarget::new(move |along| seen.set(along)),
            );
            let finished = Rc::clone(&done);
            animation.connect_done(move |_| finished.set(true));
            animation.play();
            spin_until("the animation done", || done.get());
            assert!((value.get() - 1.0).abs() < 1e-9);
        });
    }
}
