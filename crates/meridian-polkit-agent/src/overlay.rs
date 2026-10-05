//! What the agent asks on: a card over everything, the screen dimmed
//! around it, rather than a window among the others.

use adw::prelude::*;
use gtk::Justification;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use meridian_glass::{Corners, Glass, Tier};
use meridian_motion::{Fade, Spring};

const CARD_RADIUS: i32 = 28;
/// The card's width as the style sets it, padding and all; long text wraps
/// rather than widening it.
const CARD_WIDTH: i32 = 380;

pub struct Overlay {
    pub window: gtk::Window,
    dim: Fade,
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
        card.add_css_class("shakes");
        let fade = Fade::new(&dim);
        // Not shown until it is on the screen, it fades in once it is.
        let coming = fade.clone();
        dim.connect_map(move |_| coming.to(true, Spring::SWIFT, || ()));
        Self {
            window,
            dim: fade,
            card,
        }
    }

    /// Shows it, fading in.
    pub fn present(&self) {
        self.window.present();
    }

    /// Fades it out, from however far in it is, and takes it down. It lets
    /// go of the keyboard and the pointer at once: what it asked is
    /// answered already.
    pub fn leave(self) {
        self.window.set_keyboard_mode(KeyboardMode::None);
        if let Some(surface) = self.window.surface() {
            surface.set_input_region(Some(&gtk::cairo::Region::create()));
        }
        let window = self.window;
        self.dim.to(false, Spring::SWIFT, move || window.destroy());
    }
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
