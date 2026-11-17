//! The accents taken from the wallpaper while the accent follows it, kept
//! in the wallpaper accent's state file for the session's parts to read.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gio::prelude::*;
use meridian_config::groups::{Appearance, Wallpaper, WallpaperAccent};

use crate::config;

/// What a picture is shrunk to before its colors are counted.
const SAMPLE: usize = 64;

pub struct Accent {
    from_wallpaper: Cell<bool>,
    pictures: RefCell<(String, String)>,
    following: RefCell<Vec<config::Following>>,
    /// Counts the pictures asked for, so that an answer about older ones is
    /// dropped.
    asked: Cell<u64>,
}

impl Accent {
    pub fn follow() -> Rc<Self> {
        let accent = Rc::new(Self {
            from_wallpaper: Cell::new(config::get::<Appearance>().accent_from_wallpaper),
            pictures: RefCell::new(pictures(&config::get())),
            following: RefCell::default(),
            asked: Cell::new(0),
        });
        let weak = Rc::downgrade(&accent);
        let appearance = config::follow(move |appearance: Appearance| {
            let Some(accent) = weak.upgrade() else {
                return;
            };
            if accent
                .from_wallpaper
                .replace(appearance.accent_from_wallpaper)
                != appearance.accent_from_wallpaper
            {
                accent.take_from_wallpaper();
            }
        });
        let weak = Rc::downgrade(&accent);
        let wallpaper = config::follow(move |wallpaper: Wallpaper| {
            let Some(accent) = weak.upgrade() else {
                return;
            };
            let shown = pictures(&wallpaper);
            if *accent.pictures.borrow() != shown {
                accent.pictures.replace(shown);
                accent.take_from_wallpaper();
            }
        });
        accent.following.replace(vec![appearance, wallpaper]);
        accent.take_from_wallpaper();
        accent
    }

    fn take_from_wallpaper(self: &Rc<Self>) {
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        if !self.from_wallpaper.get() {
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
                WallpaperAccent {
                    light: accent_of(light_pixels.as_ref(), false),
                    dark: accent_of(dark_pixels.as_ref(), true),
                }
            })
            .await;
            let (Some(accent), Ok(taken)) = (weak.upgrade(), taken) else {
                return;
            };
            if accent.asked.get() == asked && config::get::<WallpaperAccent>() != taken {
                config::change(|kept: &mut WallpaperAccent| *kept = taken);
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
