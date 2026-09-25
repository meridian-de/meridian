//! Meridian's own animations run at the speed set in
//! `org.meridian.appearance`: the durations here are at speed 1.

use gtk::gdk;
use std::cell::RefCell;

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
            animation.skip();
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

#[cfg(test)]
mod tests {
    use super::timed;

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
}
