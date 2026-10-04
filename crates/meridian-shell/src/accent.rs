//! The accent taken from the wallpaper while it follows the wallpaper, and
//! `accent-color` kept at the nearest of libadwaita's meanwhile.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use gtk::gdk_pixbuf::Pixbuf;

use crate::motion;

/// What a picture is shrunk to before its colors are counted.
const SAMPLE: i32 = 64;

pub struct Accent {
    style: Rc<meridian_accent::Style>,
    appearance: gio::Settings,
    interface: gio::Settings,
    background: Option<gio::Settings>,
    /// Counts the pictures asked for, so that an answer about older ones is
    /// dropped.
    asked: Cell<u64>,
}

impl Accent {
    pub fn follow(style: Rc<meridian_accent::Style>) -> Option<Rc<Self>> {
        let appearance = motion::appearance()
            .filter(|appearance| motion::has_key(appearance, "accent-from-wallpaper"))?;
        let interface = motion::settings_if_installed("org.gnome.desktop.interface")?;
        let accent = Rc::new(Self {
            style,
            appearance,
            interface,
            background: motion::settings_if_installed("org.gnome.desktop.background"),
            asked: Cell::new(0),
        });
        let weak = Rc::downgrade(&accent);
        accent.style.connect_changed(move |color| {
            if let Some(accent) = weak.upgrade() {
                accent.changed(color);
            }
        });
        let weak = Rc::downgrade(&accent);
        accent
            .appearance
            .connect_changed(Some("accent-from-wallpaper"), move |_, _| {
                if let Some(accent) = weak.upgrade() {
                    accent.take_from_wallpaper();
                }
            });
        if let Some(background) = &accent.background {
            let weak = Rc::downgrade(&accent);
            background.connect_changed(None, move |_, key| {
                if matches!(key, "picture-uri" | "picture-uri-dark")
                    && let Some(accent) = weak.upgrade()
                {
                    accent.take_from_wallpaper();
                }
            });
        }
        accent.take_from_wallpaper();
        accent.changed(accent.style.accent());
        Some(accent)
    }

    fn changed(&self, color: u32) {
        if self.appearance.boolean("accent-from-wallpaper")
            && motion::has_key(&self.interface, "accent-color")
        {
            let nearest =
                meridian_accent::LIBADWAITA[meridian_accent::nearest_libadwaita(color)].name;
            if self.interface.string("accent-color") != nearest {
                let _ = self.interface.set_string("accent-color", nearest);
            }
        }
    }

    fn take_from_wallpaper(self: &Rc<Self>) {
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        if !self.appearance.boolean("accent-from-wallpaper") {
            return;
        }
        let Some(background) = &self.background else {
            return;
        };
        let light = background.string("picture-uri").to_string();
        let dark = Some(background.string("picture-uri-dark").to_string())
            .filter(|dark| !dark.is_empty())
            .unwrap_or_else(|| light.clone());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let taken = gio::spawn_blocking(move || {
                let light_pixels = pixels_of(&light);
                let dark_pixels = if dark == light {
                    light_pixels.clone()
                } else {
                    pixels_of(&dark)
                };
                (
                    accent_of(light_pixels.as_ref(), false),
                    accent_of(dark_pixels.as_ref(), true),
                )
            })
            .await;
            let (Some(accent), Ok(taken)) = (weak.upgrade(), taken) else {
                return;
            };
            if accent.asked.get() == asked
                && accent
                    .appearance
                    .value("wallpaper-accent")
                    .get::<(String, String)>()
                    != Some(taken.clone())
            {
                let _ = accent
                    .appearance
                    .set_value("wallpaper-accent", &taken.to_variant());
            }
        });
    }
}

fn accent_of(picture: Option<&(Vec<[u8; 3]>, usize)>, dark: bool) -> String {
    picture
        .and_then(|(pixels, width)| meridian_accent::from_pixels(pixels, *width, dark))
        .map_or_else(String::new, meridian_accent::hex)
}

fn pixels_of(uri: &str) -> Option<(Vec<[u8; 3]>, usize)> {
    let path = gio::File::for_uri(uri).path()?;
    let pixbuf = Pixbuf::from_file_at_scale(path, SAMPLE, SAMPLE, true).ok()?;
    let bytes = pixbuf.read_pixel_bytes();
    let (stride, channels) = (pixbuf.rowstride() as usize, pixbuf.n_channels() as usize);
    let width = pixbuf.width() as usize;
    let pixels = (0..pixbuf.height() as usize)
        .flat_map(|row| {
            let bytes = &bytes;
            (0..width).map(move |column| {
                let at = row * stride + column * channels;
                [bytes[at], bytes[at + 1], bytes[at + 2]]
            })
        })
        .collect();
    Some((pixels, width))
}
