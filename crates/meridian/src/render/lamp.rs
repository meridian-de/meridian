//! A window minimizing bent down into its icon on a dock below, and coming
//! back out of it: a picture of it drawn warped, each point of the output
//! showing the part of the window that pours through there.

use std::time::Instant;

use smithay::{
    backend::renderer::{
        Texture,
        element::{Element, Id, Kind, RenderElement, UnderlyingStorage},
        gles::{
            GlesError, GlesFrame, GlesRenderer, GlesTexProgram, Uniform, UniformName, UniformType,
        },
        utils::{CommitCounter, DamageSet},
    },
    utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, user_data::UserDataMap},
};

use super::{Place, rounded::conversion_uniforms, snapshot::Snapshot, spliced};
use crate::{
    animation::{AnimatedRect, Spring, smoothstep},
    color::Conversion,
};

/// The programs windows are bent with, compiled once per renderer: as the
/// picture is, and converting it from SDR.
#[derive(Debug, Clone)]
pub struct LampShader {
    program: GlesTexProgram,
    converted: GlesTexProgram,
}

impl LampShader {
    /// # Errors
    /// When the GPU driver refuses the shader.
    pub fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let vec2 = |name: &'static str| UniformName::new(name, UniformType::_2f);
        let uniforms = [
            vec2("bounds_origin"),
            vec2("bounds_size"),
            vec2("frame_origin"),
            vec2("frame_size"),
            vec2("icon_origin"),
            vec2("icon_size"),
            vec2("picture_origin"),
            vec2("picture_size"),
            UniformName::new("along", UniformType::_1f),
        ];
        let source = spliced(include_str!("shaders/lamp.frag"));
        let program = renderer.compile_custom_texture_shader(&source, &uniforms)?;
        let converted = renderer.compile_custom_texture_shader(
            source.replace("//_DEFINES_", "#define CONVERT\n//_DEFINES_"),
            &[
                uniforms.as_slice(),
                &[
                    UniformName::new("tf", UniformType::_1f),
                    UniformName::new("tf_power", UniformType::_1f),
                    UniformName::new("source_lum", UniformType::_3f),
                    UniformName::new("output_lum", UniformType::_3f),
                    UniformName::new("to_output", UniformType::Matrix3x3),
                ],
            ]
            .concat(),
        )?;
        Ok(Self { program, converted })
    }
}

/// A window on its way into its icon or out of it, as it showed at rest.
#[derive(Debug)]
pub struct Lamp {
    id: Id,
    snapshot: Snapshot,
    icon: AnimatedRect,
    moved: Point<f64, Logical>,
}

impl Lamp {
    pub fn new(snapshot: Snapshot, icon: Rectangle<f64, Logical>) -> Self {
        Self {
            id: Id::new(),
            snapshot,
            icon: AnimatedRect::at(icon),
            moved: Point::default(),
        }
    }

    /// Moves along with a window dragged by `by` on its way.
    pub fn shift(&mut self, by: Point<f64, Logical>) {
        self.moved += by;
    }

    /// Goes into the icon somewhere else, moving over to it on `spring`
    /// from where it goes now.
    pub fn retarget(&mut self, icon: Rectangle<f64, Logical>, spring: Spring, now: Instant) {
        self.icon = self.icon.toward(icon, spring, now);
    }

    /// Whether a window with this frame bends into the icon: only down,
    /// into one below its middle.
    pub fn bends_into(frame: Rectangle<i32, Logical>, icon: Rectangle<i32, Logical>) -> bool {
        icon.loc.y + icon.size.h / 2 > frame.loc.y + frame.size.h / 2
    }

    pub(super) fn element(
        &self,
        shader: &LampShader,
        place: Place,
        along: f64,
        now: Instant,
    ) -> LampElement {
        let mut frame = self.snapshot.pose().frame;
        frame.loc += self.moved;
        let icon = self.icon.value(now);
        // The shadow and what the client draws around the frame bend with
        // it, shrunk into the icon about as much as the frame is.
        let area = self.snapshot.area().to_f64();
        let around = |rect: Rectangle<f64, Logical>| {
            let shrunk = |to: f64, from: f64| if from > 0.0 { to / from } else { 1.0 };
            let (x, y) = (
                shrunk(rect.size.w, frame.size.w),
                shrunk(rect.size.h, frame.size.h),
            );
            Rectangle::new(
                rect.loc + Point::from((area.loc.x * x, area.loc.y * y)),
                Size::from((area.size.w * x, area.size.h * y)),
            )
        };
        let bounds = place
            .physical_rect(around(frame).merge(around(icon)))
            .to_i32_up();
        LampElement {
            id: self.id.clone(),
            program: shader.program.clone(),
            converted: shader.converted.clone(),
            conversion: None,
            snapshot_texture: self.snapshot.texture().clone(),
            bounds,
            frame: place.physical_rect(frame),
            icon: place.physical_rect(icon),
            picture: area.to_physical(place.scale),
            along,
            alpha: 1.0 - smoothstep(0.85, 1.0, along) as f32,
        }
    }
}

impl LampElement {
    pub fn convert(&mut self, conversion: Conversion) {
        self.conversion = Some(conversion);
    }
}

/// The picture of a window bent as far as it is.
#[derive(Debug, Clone)]
pub struct LampElement {
    id: Id,
    program: GlesTexProgram,
    converted: GlesTexProgram,
    conversion: Option<Conversion>,
    snapshot_texture: smithay::backend::renderer::gles::GlesTexture,
    bounds: Rectangle<i32, Physical>,
    frame: Rectangle<f64, Physical>,
    icon: Rectangle<f64, Physical>,
    picture: Rectangle<f64, Physical>,
    along: f64,
    alpha: f32,
}

impl Element for LampElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        CommitCounter::default()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(self.snapshot_texture.size().to_f64())
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.bounds
    }

    fn damage_since(
        &self,
        _scale: Scale<f64>,
        _commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        DamageSet::from_slice(&[Rectangle::from_size(self.bounds.size)])
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for LampElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let vec2 = |x: f64, y: f64| (x as f32, y as f32);
        let bounds = self.bounds.to_f64();
        let mut uniforms = vec![
            Uniform::new("bounds_origin", vec2(bounds.loc.x, bounds.loc.y)),
            Uniform::new("bounds_size", vec2(bounds.size.w, bounds.size.h)),
            Uniform::new("frame_origin", vec2(self.frame.loc.x, self.frame.loc.y)),
            Uniform::new("frame_size", vec2(self.frame.size.w, self.frame.size.h)),
            Uniform::new("icon_origin", vec2(self.icon.loc.x, self.icon.loc.y)),
            Uniform::new("icon_size", vec2(self.icon.size.w, self.icon.size.h)),
            Uniform::new(
                "picture_origin",
                vec2(self.picture.loc.x, self.picture.loc.y),
            ),
            Uniform::new(
                "picture_size",
                vec2(self.picture.size.w, self.picture.size.h),
            ),
            Uniform::new("along", self.along as f32),
        ];
        let program = match &self.conversion {
            Some(conversion) => {
                uniforms.extend(conversion_uniforms(conversion));
                &self.converted
            }
            None => &self.program,
        };
        frame.render_texture_from_to(
            &self.snapshot_texture,
            src,
            dst,
            damage,
            &[],
            smithay::utils::Transform::Normal,
            self.alpha,
            Some(program),
            &uniforms,
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
