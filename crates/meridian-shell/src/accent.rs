//! The accent taken from the wallpaper while it follows the wallpaper, and
//! `accent-color` kept at the nearest named accent meanwhile.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gio::prelude::*;
use meridian_config::groups::Wallpaper;

use crate::{config, motion};

/// What a picture is shrunk to before its colors are counted.
const SAMPLE: usize = 64;

pub struct Accent {
    appearance: gio::Settings,
    interface: gio::Settings,
    pictures: RefCell<(String, String)>,
    following: RefCell<Option<config::Following>>,
    /// Counts the pictures asked for, so that an answer about older ones is
    /// dropped.
    asked: Cell<u64>,
}

impl Accent {
    pub fn follow() -> Option<Rc<Self>> {
        let appearance = motion::appearance()
            .filter(|appearance| motion::has_key(appearance, "accent-from-wallpaper"))?;
        let interface = motion::settings_if_installed("org.gnome.desktop.interface")?;
        let accent = Rc::new(Self {
            appearance,
            interface,
            pictures: RefCell::new(pictures(&config::get())),
            following: RefCell::default(),
            asked: Cell::new(0),
        });
        for settings in [&accent.interface, &accent.appearance] {
            let weak = Rc::downgrade(&accent);
            settings.connect_changed(None, move |_, key| {
                let Some(accent) = weak.upgrade() else {
                    return;
                };
                if key == "accent-from-wallpaper" {
                    accent.take_from_wallpaper();
                }
                if matches!(
                    key,
                    "accent-color" | "color-scheme" | "accent-from-wallpaper" | "wallpaper-accent"
                ) {
                    accent.changed();
                }
            });
        }
        let weak = Rc::downgrade(&accent);
        let following = config::follow(move |wallpaper: Wallpaper| {
            let Some(accent) = weak.upgrade() else {
                return;
            };
            let shown = pictures(&wallpaper);
            if *accent.pictures.borrow() != shown {
                accent.pictures.replace(shown);
                accent.take_from_wallpaper();
            }
        });
        accent.following.replace(Some(following));
        accent.take_from_wallpaper();
        accent.changed();
        Some(accent)
    }

    fn changed(&self) {
        let color = meridian_accent::from_settings(Some(&self.interface), Some(&self.appearance));
        if self.appearance.boolean("accent-from-wallpaper")
            && motion::has_key(&self.interface, "accent-color")
        {
            let nearest = meridian_accent::NAMED[meridian_accent::nearest_named(color)].name;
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
        let (light, dark) = self.pictures.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let light_frame = frame_of(&light).await;
            let dark_frame = if dark == light {
                None
            } else {
                frame_of(&dark).await
            };
            let taken = gio::spawn_blocking(move || {
                let light_pixels = light_frame.as_ref().map(shrunk);
                let dark_pixels = if dark == light {
                    light_pixels.clone()
                } else {
                    dark_frame.as_ref().map(shrunk)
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

fn pictures(wallpaper: &Wallpaper) -> (String, String) {
    let light = wallpaper.picture.clone();
    let dark = Some(wallpaper.dark_picture.clone())
        .filter(|dark| !dark.is_empty())
        .unwrap_or_else(|| light.clone());
    (light, dark)
}

fn accent_of(picture: Option<&(Vec<[u8; 3]>, usize)>, dark: bool) -> String {
    picture
        .and_then(|(pixels, width)| meridian_accent::from_pixels(pixels, *width, dark))
        .map_or_else(String::new, meridian_accent::hex)
}

struct Frame {
    bytes: Vec<u8>,
    width: usize,
    height: usize,
    stride: usize,
}

async fn frame_of(uri: &str) -> Option<Frame> {
    let file = gio::File::for_uri(uri);
    file.path()?;
    let mut loader = glycin::Loader::new(file);
    loader.accepted_memory_formats(glycin::MemoryFormatSelection::R8g8b8a8);
    let frame = loader.load().await.ok()?.next_frame().await.ok()?;
    (frame.memory_format() == glycin::MemoryFormat::R8g8b8a8).then(|| Frame {
        bytes: frame.buf_slice().to_vec(),
        width: frame.width() as usize,
        height: frame.height() as usize,
        stride: frame.stride() as usize,
    })
}

fn shrunk(frame: &Frame) -> (Vec<[u8; 3]>, usize) {
    let longest = frame.width.max(frame.height).max(1);
    let fit = |side: usize| (side * SAMPLE).div_ceil(longest).clamp(1, SAMPLE);
    let (width, height) = (fit(frame.width), fit(frame.height));
    let mut sums = vec![([0_u32; 3], 0_u32); width * height];
    for (y, row) in frame
        .bytes
        .chunks(frame.stride)
        .take(frame.height)
        .enumerate()
    {
        let down = y * height / frame.height;
        for (x, pixel) in row.chunks_exact(4).take(frame.width).enumerate() {
            let (sum, count) = &mut sums[down * width + x * width / frame.width];
            for (channel, &value) in sum.iter_mut().zip(&pixel[..3]) {
                *channel += u32::from(value);
            }
            *count += 1;
        }
    }
    let pixels = sums
        .into_iter()
        .map(|(sum, count)| {
            sum.map(|channel| u8::try_from(channel / count.max(1)).unwrap_or(u8::MAX))
        })
        .collect();
    (pixels, width)
}
