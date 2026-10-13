//! The titlebar's shapes, painted by the GPU at the output's resolution:
//! the bar, its top corners and its buttons, whose icons come from the icon
//! theme and are colored there too.

use std::{cell::RefCell, collections::HashMap, path::Path};

use gdk_pixbuf::Pixbuf;
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ImportMem, Texture,
            element::{Element, Id, Kind, RenderElement, UnderlyingStorage},
            gles::{
                GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, GlesTexture,
                Uniform, UniformName, UniformType,
            },
            utils::CommitCounter,
        },
    },
    utils::{Buffer, Logical, Physical, Rectangle, Scale, Size, Transform},
};
use tracing::warn;

use super::spliced;
use crate::{icons::IconTheme, titlebar::Paint};

/// The size symbolic icons are drawn at, in logical pixels.
pub const ICON_SIZE: f64 = 16.0;

#[derive(Debug)]
pub struct TitlebarShader {
    program: GlesPixelProgram,
    symbolic: GlesTexProgram,
    icons: RefCell<ButtonIcons>,
}

#[derive(Debug, Default)]
struct ButtonIcons {
    theme: Option<(String, IconTheme)>,
    textures: HashMap<(&'static str, u32), Option<GlesTexture>>,
}

impl TitlebarShader {
    /// # Errors
    /// When the GPU driver refuses the shader.
    pub fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let float = |name: &'static str| UniformName::new(name, UniformType::_1f);
        let program = renderer.compile_custom_pixel_shader(
            spliced(include_str!("shaders/titlebar.frag")),
            &[
                UniformName::new("bar_size", UniformType::_2f),
                float("pixel"),
                float("radius"),
                UniformName::new("background", UniformType::_4f),
                UniformName::new("foreground", UniformType::_4f),
                float("close"),
                float("maximize"),
                float("minimize"),
                float("maximized"),
                UniformName::new("glyphs", UniformType::_3f),
                UniformName::new("discs", UniformType::_3f),
            ],
        )?;
        let symbolic = renderer.compile_custom_texture_shader(
            spliced(include_str!("shaders/symbolic.frag")),
            &[UniformName::new("color", UniformType::_4f)],
        )?;
        Ok(Self {
            program,
            symbolic,
            icons: RefCell::new(ButtonIcons::default()),
        })
    }

    /// The icon `name` of `theme`, `pixels` square, if the theme has it.
    pub fn icon(
        &self,
        renderer: &mut GlesRenderer,
        theme: &str,
        name: &'static str,
        pixels: u32,
    ) -> Option<GlesTexture> {
        let mut icons = self.icons.borrow_mut();
        if icons
            .theme
            .as_ref()
            .is_none_or(|(loaded, _)| loaded != theme)
        {
            icons.theme = Some((theme.to_owned(), IconTheme::load(theme)));
            icons.textures.clear();
        }
        let ButtonIcons { theme, textures } = &mut *icons;
        let (_, found) = theme.as_ref()?;
        textures
            .entry((name, pixels))
            .or_insert_with(|| {
                let scale = pixels.div_ceil(ICON_SIZE as u32).max(1);
                let file = found.find(name, ICON_SIZE as u32, scale)?;
                upload(renderer, &file, pixels)
                    .inspect_err(|error| warn!("icon {}: {error:#}", file.display()))
                    .ok()
            })
            .clone()
    }
}

fn upload(renderer: &mut GlesRenderer, file: &Path, pixels: u32) -> anyhow::Result<GlesTexture> {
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
    let pixels: Vec<u8> = bytes
        .chunks(rowstride.max(1))
        .flat_map(|row| &row[..row_length.min(row.len())])
        .copied()
        .collect();
    Ok(renderer.import_memory(&pixels, Fourcc::Abgr8888, (width, height).into(), false)?)
}

/// A titlebar laid out `bar` wide and high, drawn over `area`.
#[derive(Debug, Clone)]
pub struct TitlebarShape {
    id: Id,
    commit: CommitCounter,
    program: GlesPixelProgram,
    area: Rectangle<f64, Logical>,
    bar: Size<f64, Logical>,
    paint: Paint,
    glyphs: [bool; 3],
    alpha: f32,
}

impl TitlebarShape {
    pub fn recolor(&mut self, convert: impl Fn([f32; 4]) -> [f32; 4]) {
        self.paint.background = convert(self.paint.background);
        self.paint.foreground = convert(self.paint.foreground);
    }

    /// The id and commit are the window's, so that the bar is drawn again
    /// only when it changes.
    #[expect(
        clippy::too_many_arguments,
        reason = "the window, its commit and the look of its bar"
    )]
    pub fn new(
        id: Id,
        commit: CommitCounter,
        shader: &TitlebarShader,
        area: Rectangle<f64, Logical>,
        bar: Size<f64, Logical>,
        paint: Paint,
        glyphs: [bool; 3],
        alpha: f32,
    ) -> Self {
        Self {
            id,
            commit,
            program: shader.program.clone(),
            area,
            bar,
            paint,
            glyphs,
            alpha,
        }
    }
}

impl Element for TitlebarShape {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size((1.0, 1.0).into())
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.area.to_physical_precise_round(scale)
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for TitlebarShape {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&smithay::utils::user_data::UserDataMap>,
    ) -> Result<(), GlesError> {
        let paint = &self.paint;
        let pixel = (self.bar.w / f64::from(dst.size.w.max(1))) as f32;
        let center = |button: Option<f32>| button.unwrap_or(-1.0);
        frame.render_pixel_shader_to(
            &self.program,
            src,
            dst,
            Size::from((1, 1)),
            Some(damage),
            self.alpha,
            &[
                Uniform::new("bar_size", (self.bar.w as f32, self.bar.h as f32)),
                Uniform::new("pixel", pixel),
                Uniform::new("radius", paint.radius),
                Uniform::new("background", paint.background),
                Uniform::new("foreground", paint.foreground),
                Uniform::new("close", center(paint.close)),
                Uniform::new("maximize", center(paint.maximize)),
                Uniform::new("minimize", center(paint.minimize)),
                Uniform::new("maximized", if paint.maximized { 1.0_f32 } else { 0.0 }),
                Uniform::new(
                    "glyphs",
                    self.glyphs.map(|glyph| f32::from(u8::from(glyph))),
                ),
                Uniform::new("discs", paint.discs),
            ],
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// A button's icon, in the titlebar's foreground color.
#[derive(Debug, Clone)]
pub struct ButtonIcon {
    id: Id,
    commit: CommitCounter,
    program: GlesTexProgram,
    texture: GlesTexture,
    area: Rectangle<f64, Logical>,
    color: [f32; 4],
    alpha: f32,
}

impl ButtonIcon {
    pub fn recolor(&mut self, convert: impl Fn([f32; 4]) -> [f32; 4]) {
        self.color = convert(self.color);
    }

    /// The id and commit are the window's, as for its bar.
    pub fn new(
        id: Id,
        commit: CommitCounter,
        shader: &TitlebarShader,
        texture: GlesTexture,
        area: Rectangle<f64, Logical>,
        color: [f32; 4],
        alpha: f32,
    ) -> Self {
        Self {
            id,
            commit,
            program: shader.symbolic.clone(),
            texture,
            area,
            color,
            alpha,
        }
    }
}

impl Element for ButtonIcon {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(self.texture.size().to_f64())
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.area.to_physical_precise_round(scale)
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for ButtonIcon {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&smithay::utils::user_data::UserDataMap>,
    ) -> Result<(), GlesError> {
        frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            &[],
            Transform::Normal,
            self.alpha,
            Some(&self.program),
            &[Uniform::new("color", self.color)],
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
