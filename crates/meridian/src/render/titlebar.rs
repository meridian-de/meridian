//! The titlebar's shapes, painted by the GPU at the output's resolution:
//! the bar, its top corners and its buttons, whose icons come from the icon
//! theme and are colored there too.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::Path,
    sync::mpsc,
    thread,
};

use gdk_pixbuf::Pixbuf;
use meridian_vulkan::{Renderer, Texture};
use smithay::{
    backend::allocator::Fourcc,
    reexports::calloop::ping::Ping,
    utils::{Logical, Physical, Rectangle, Scale, Size, Transform},
};
use tracing::warn;

use super::{OutputElement, rounded::unit_space};
use crate::{
    icons::IconTheme,
    renderer::programs::{symbolic, titlebar},
    scene::{Draw, Element, Id, Input, Sampled},
    titlebar::Paint,
};

/// The size symbolic icons are drawn at, in logical pixels.
pub const ICON_SIZE: f64 = 16.0;

const NAMES: [&str; 5] = [
    "window-close-symbolic",
    "window-maximize-symbolic",
    "window-restore-symbolic",
    "window-minimize-symbolic",
    "go-previous-symbolic",
];

/// The icons of the theme last asked for, each on the GPU once it was.
/// They are decoded away from the compositor's thread: the first SVG a
/// process decodes takes 100 ms, far longer under load.
#[derive(Debug)]
pub struct ButtonIcons {
    icons: RefCell<Loaded>,
}

#[derive(Debug)]
struct Loaded {
    theme: Option<String>,
    textures: HashMap<(&'static str, u32), Option<Texture>>,
    asked: HashSet<u32>,
    awaited: usize,
    taken: u64,
    sender: mpsc::Sender<Decoded>,
    decoded: mpsc::Receiver<Decoded>,
    wake: Option<Ping>,
}

impl Default for ButtonIcons {
    fn default() -> Self {
        let (sender, decoded) = mpsc::channel();
        Self {
            icons: RefCell::new(Loaded {
                theme: None,
                textures: HashMap::new(),
                asked: HashSet::new(),
                awaited: 0,
                taken: 0,
                sender,
                decoded,
                wake: None,
            }),
        }
    }
}

#[derive(Debug)]
struct Decoded {
    theme: String,
    name: &'static str,
    pixels: u32,
    coverage: Option<Coverage>,
}

#[derive(Debug)]
struct Coverage {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
}

impl ButtonIcons {
    /// Has `ping` pinged once icons asked for are decoded.
    pub fn wake_with(&self, ping: Ping) {
        self.icons.borrow_mut().wake = Some(ping);
    }

    /// Asks for the icons of `theme` `pixels` square, unless they were.
    pub fn prepare(&self, theme: &str, pixels: u32) {
        let mut icons = self.icons.borrow_mut();
        if icons.theme.as_deref() != Some(theme) {
            icons.theme = Some(theme.to_owned());
            icons.textures.clear();
            icons.asked.clear();
        }
        icons.ask(pixels);
    }

    /// Takes up the icons decoded since onto the GPU.
    pub fn take_up(&self, renderer: &mut Renderer) {
        let mut icons = self.icons.borrow_mut();
        icons.taken += 1;
        while let Ok(decoded) = icons.decoded.try_recv() {
            icons.awaited -= 1;
            if icons.theme.as_deref() != Some(decoded.theme.as_str()) {
                continue;
            }
            let texture = decoded.coverage.and_then(|coverage| {
                renderer
                    .import_memory(
                        &coverage.bytes,
                        Fourcc::Abgr8888 as u32,
                        (coverage.width, coverage.height),
                        coverage.width as usize * 4,
                        false,
                    )
                    .inspect_err(|error| warn!("icon {}: {error}", decoded.name))
                    .ok()
            });
            icons
                .textures
                .insert((decoded.name, decoded.pixels), texture);
        }
    }

    /// Changes each time icons are taken up, for pictures drawn once with
    /// what there was to be drawn again.
    pub fn taken(&self) -> u64 {
        self.icons.borrow().taken
    }

    /// Whether icons asked for are still to be taken up.
    pub fn decoding(&self) -> bool {
        self.icons.borrow().awaited > 0
    }

    /// The icon `name` of `theme`, `pixels` square, once decoded, if the
    /// theme has it; asked for at that size where it was not.
    pub fn icon(&self, theme: &str, name: &'static str, pixels: u32) -> Option<Texture> {
        let mut icons = self.icons.borrow_mut();
        if icons.theme.as_deref() != Some(theme) {
            return None;
        }
        icons.ask(pixels);
        icons.textures.get(&(name, pixels)).cloned().flatten()
    }
}

impl Loaded {
    fn ask(&mut self, pixels: u32) {
        let Some(theme) = self.theme.clone() else {
            return;
        };
        if !self.asked.insert(pixels) {
            return;
        }
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        let spawned = thread::Builder::new()
            .name("icons".to_owned())
            .spawn(move || decode_all(&theme, pixels, &sender, wake.as_ref()));
        match spawned {
            Ok(_) => self.awaited += NAMES.len(),
            Err(error) => warn!("icons are not decoded: {error}"),
        }
    }
}

fn decode_all(theme: &str, pixels: u32, sender: &mpsc::Sender<Decoded>, wake: Option<&Ping>) {
    let found = IconTheme::load(theme);
    let scale = pixels.div_ceil(ICON_SIZE as u32).max(1);
    for name in NAMES {
        let coverage = found.find(name, ICON_SIZE as u32, scale).and_then(|file| {
            decode(&file, pixels)
                .inspect_err(|error| warn!("icon {}: {error:#}", file.display()))
                .ok()
        });
        let decoded = Decoded {
            theme: theme.to_owned(),
            name,
            pixels,
            coverage,
        };
        if sender.send(decoded).is_err() {
            return;
        }
    }
    if let Some(wake) = wake {
        wake.ping();
    }
}

fn decode(file: &Path, pixels: u32) -> anyhow::Result<Coverage> {
    let side = i32::try_from(pixels)?;
    let pixbuf = Pixbuf::from_file_at_scale(file, side, side, false)?;
    anyhow::ensure!(
        pixbuf.has_alpha(),
        "no alpha channel to take its shape from"
    );
    let (width, height) = (pixbuf.width(), pixbuf.height());
    let rowstride = usize::try_from(pixbuf.rowstride())?;
    let row_length = usize::try_from(width)? * usize::try_from(pixbuf.n_channels())?;
    let bytes = pixbuf.read_pixel_bytes();
    // The last row can stop short of the stride.
    let bytes: Vec<u8> = bytes
        .chunks(rowstride.max(1))
        .flat_map(|row| &row[..row_length.min(row.len())])
        .copied()
        .collect();
    Ok(Coverage {
        bytes,
        width: u32::try_from(width)?,
        height: u32::try_from(height)?,
    })
}

/// A titlebar laid out `bar` wide and high, drawn over `area`, relative to
/// an output at `scale`, in `paint`; `glyphs` say which buttons, close,
/// maximize and minimize, have no icon from the theme and get a glyph of
/// the shader's own.
pub fn titlebar(
    id: Id,
    (area, scale): (Rectangle<f64, Logical>, Scale<f64>),
    bar: Size<f64, Logical>,
    paint: &Paint,
    glyphs: [bool; 3],
    alpha: f32,
) -> OutputElement {
    let dst: Rectangle<i32, Physical> = area.to_physical_precise_round(scale);
    let pixel = (bar.w / f64::from(dst.size.w.max(1))) as f32;
    let center = |button: Option<f32>| button.unwrap_or(-1.0);
    let params = titlebar::Params {
        bar_size: [bar.w as f32, bar.h as f32],
        pixel,
        radius: paint.radius,
        background: paint.background,
        foreground: paint.foreground,
        close: center(paint.close),
        maximize: center(paint.maximize),
        minimize: center(paint.minimize),
        maximized: if paint.maximized { 1.0 } else { 0.0 },
        glyphs: glyphs.map(|glyph| f32::from(u8::from(glyph))),
        discs: paint.discs,
    };
    let mut element = Element::new(
        id,
        dst,
        Draw::effect(&titlebar::SHADER, &params, unit_space()),
    );
    element.alpha = alpha;
    element
}

/// A symbolic icon in `color`, over `area` relative to an output at
/// `scale`.
pub fn icon(
    id: Id,
    texture: Texture,
    (area, scale): (Rectangle<f64, Logical>, Scale<f64>),
    color: [f32; 4],
    alpha: f32,
) -> OutputElement {
    let (width, height) = texture.size();
    let input = Input::Texture(Sampled {
        image: texture,
        src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
        transform: Transform::Normal,
        content: None,
    });
    let mut element = Element::new(
        id,
        area.to_physical_precise_round(scale),
        Draw::effect(&symbolic::SHADER, &symbolic::Params { color }, input),
    );
    element.alpha = alpha;
    element
}
