//! The titlebar's shapes, painted by the GPU at the output's resolution:
//! the bar, its top corners and its buttons.

use smithay::{
    backend::renderer::{
        element::{Element, Id, Kind, RenderElement, UnderlyingStorage},
        gles::{
            GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, Uniform, UniformName, UniformType,
        },
        utils::CommitCounter,
    },
    utils::{Buffer, Logical, Physical, Rectangle, Scale, Size},
};

use crate::titlebar::Paint;

const COVERAGE: &str = include_str!("shaders/coverage.glsl");

#[derive(Debug)]
pub struct TitlebarShader(GlesPixelProgram);

impl TitlebarShader {
    /// # Errors
    /// When the GPU driver refuses the shader.
    pub fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let float = |name: &'static str| UniformName::new(name, UniformType::_1f);
        renderer
            .compile_custom_pixel_shader(
                include_str!("shaders/titlebar.frag").replace("//_COVERAGE_", COVERAGE),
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
                ],
            )
            .map(Self)
    }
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
    alpha: f32,
}

impl TitlebarShape {
    /// The id and commit are the window's, so that the bar is drawn again
    /// only when it changes.
    pub fn new(
        id: Id,
        commit: CommitCounter,
        shader: &TitlebarShader,
        area: Rectangle<f64, Logical>,
        bar: Size<f64, Logical>,
        paint: Paint,
        alpha: f32,
    ) -> Self {
        Self {
            id,
            commit,
            program: shader.0.clone(),
            area,
            bar,
            paint,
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
            ],
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
