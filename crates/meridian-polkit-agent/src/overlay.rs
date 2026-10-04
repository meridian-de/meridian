//! What the agent asks on: a card over everything, the screen dimmed
//! around it, rather than a window among the others.

use std::f64::consts::TAU;

use adw::prelude::*;
use gtk::Justification;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use meridian_glass::{Corners, Glass, Tier};
use meridian_motion::Spring;

const CARD_RADIUS: i32 = 28;
/// The card's width as the style sets it, padding and all; long text wraps
/// rather than widening it.
const CARD_WIDTH: i32 = 380;

pub struct Overlay {
    pub window: gtk::Window,
    dim: adw::Bin,
    coming: adw::SpringAnimation,
    pub card: gtk::Box,
}

impl Overlay {
    /// `card` on an overlay of its own, glass while glass is on, Enter
    /// pressing `default`. Not shown until presented.
    pub fn new(title: &str, card: gtk::Box, default: &gtk::Button) -> Self {
        let clamp = adw::Clamp::builder()
            .maximum_size(CARD_WIDTH)
            .tightening_threshold(CARD_WIDTH)
            .child(&card)
            .build();
        let dim = adw::Bin::builder()
            .css_classes(["authentication-dim"])
            .child(&clamp)
            .opacity(0.0)
            .build();
        let window = gtk::Window::builder()
            .title(title)
            .css_classes(["authentication"])
            .child(&dim)
            .default_widget(default)
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("authentication"));
        window.set_layer(Layer::Overlay);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        Glass::shared().make(&card, Corners::Radius(CARD_RADIUS), Tier::Dialog);
        let coming = fading(&dim, 1.0);
        Self {
            window,
            dim,
            coming,
            card,
        }
    }

    /// Shows it, fading in.
    pub fn present(&self) {
        self.window.present();
        self.coming.play();
    }

    /// Fades it out, from however far in it is, and takes it down. It lets
    /// go of the keyboard and the pointer at once: what it asked is
    /// answered already.
    pub fn leave(self) {
        self.window.set_keyboard_mode(KeyboardMode::None);
        if let Some(surface) = self.window.surface() {
            surface.set_input_region(Some(&gtk::cairo::Region::create()));
        }
        self.coming.pause();
        let going = fading(&self.dim, 0.0);
        going.set_initial_velocity(self.coming.velocity());
        let window = self.window;
        going.connect_done(move |_| window.destroy());
        going.play();
    }
}

fn fading(dim: &adw::Bin, opacity: f64) -> adw::SpringAnimation {
    let response = Spring::SWIFT.at_speed(speed()).response;
    adw::SpringAnimation::builder()
        .widget(dim)
        .target(&adw::PropertyAnimationTarget::new(dim, "opacity"))
        .value_from(dim.opacity())
        .value_to(opacity)
        .spring_params(&adw::SpringParams::new(1.0, 1.0, (TAU / response).powi(2)))
        .build()
}

fn speed() -> f64 {
    const APPEARANCE: &str = "org.meridian.appearance";
    gio::SettingsSchemaSource::default()
        .and_then(|schemas| schemas.lookup(APPEARANCE, true))
        .filter(|schema| schema.has_key("animation-speed"))
        .map_or(1.0, |_| {
            gio::Settings::new(APPEARANCE).double("animation-speed")
        })
}

pub fn label(text: &str, style: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .max_width_chars(36)
        .justify(Justification::Center)
        .css_classes([style])
        .build()
}
