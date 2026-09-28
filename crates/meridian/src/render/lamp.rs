//! A window minimizing bent down into its icon on a dock below, and coming
//! back out of it: a picture of it drawn warped, each point of the output
//! showing the part of the window that pours through there.

use smithay::{
    backend::renderer::{
        Texture,
        element::{Element, Id, Kind, RenderElement, UnderlyingStorage},
        gles::{
            GlesError, GlesFrame, GlesRenderer, GlesTexProgram, Uniform, UniformName, UniformType,
        },
        utils::{CommitCounter, DamageSet},
    },
    utils::{Buffer, Logical, Physical, Rectangle, Scale, user_data::UserDataMap},
};

use super::{Place, snapshot::Snapshot};
use crate::animation::mix;

const SAMPLED: &str = include_str!("shaders/sampled.glsl");
const COVERAGE: &str = include_str!("shaders/coverage.glsl");

/// The program windows are bent with, compiled once per renderer.
#[derive(Debug, Clone)]
pub struct LampShader(GlesTexProgram);

impl LampShader {
    /// # Errors
    /// When the GPU driver refuses the shader.
    pub fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let vec2 = |name: &'static str| UniformName::new(name, UniformType::_2f);
        let program = renderer.compile_custom_texture_shader(
            include_str!("shaders/lamp.frag")
                .replace("//_SAMPLED_", SAMPLED)
                .replace("//_COVERAGE_", COVERAGE),
            &[
                vec2("bounds_origin"),
                vec2("bounds_size"),
                vec2("frame_origin"),
                vec2("frame_size"),
                vec2("icon_origin"),
                vec2("icon_size"),
                vec2("source_origin"),
                vec2("source_size"),
                UniformName::new("radius", UniformType::_1f),
                UniformName::new("along", UniformType::_1f),
            ],
        )?;
        Ok(Self(program))
    }
}

/// A window on its way into its icon or out of it, as it showed at rest.
#[derive(Debug)]
pub struct Lamp {
    id: Id,
    snapshot: Snapshot,
    icon: Rectangle<f64, Logical>,
    was: Rectangle<f64, Logical>,
    radius: f64,
}

impl Lamp {
    pub fn new(snapshot: Snapshot, icon: Rectangle<f64, Logical>, radius: f64) -> Self {
        Self {
            id: Id::new(),
            snapshot,
            icon,
            was: icon,
            radius,
        }
    }

    /// Goes into the icon somewhere else, moving over to it as `settled`,
    /// how far it has come to the one it was told of last, goes from 0 to 1.
    pub fn retarget(&mut self, icon: Rectangle<f64, Logical>, settled: f64) {
        self.was = self.icon_at(settled);
        self.icon = icon;
    }

    fn icon_at(&self, settled: f64) -> Rectangle<f64, Logical> {
        let (was, icon) = (self.was, self.icon);
        Rectangle::new(
            (
                mix(was.loc.x, icon.loc.x, settled),
                mix(was.loc.y, icon.loc.y, settled),
            )
                .into(),
            (
                mix(was.size.w, icon.size.w, settled),
                mix(was.size.h, icon.size.h, settled),
            )
                .into(),
        )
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
        settled: f64,
    ) -> LampElement {
        let frame = self.snapshot.pose().frame;
        let icon = self.icon_at(settled);
        let bounds = place.physical_rect(frame.merge(icon)).to_i32_up();
        let area = self.snapshot.area().to_f64();
        LampElement {
            id: self.id.clone(),
            program: shader.0.clone(),
            snapshot_texture: self.snapshot.texture().clone(),
            bounds,
            frame: place.physical_rect(frame),
            icon: place.physical_rect(icon),
            source: Rectangle::new(
                (-area.loc.x / area.size.w, -area.loc.y / area.size.h).into(),
                (frame.size.w / area.size.w, frame.size.h / area.size.h).into(),
            ),
            radius: self.radius * place.scale.x,
            along,
            alpha: 1.0 - smoothstep(0.85, 1.0, along) as f32,
        }
    }
}

fn smoothstep(from: f64, to: f64, value: f64) -> f64 {
    let t = ((value - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The picture of a window bent as far as it is.
#[derive(Debug, Clone)]
pub struct LampElement {
    id: Id,
    program: GlesTexProgram,
    snapshot_texture: smithay::backend::renderer::gles::GlesTexture,
    bounds: Rectangle<i32, Physical>,
    frame: Rectangle<f64, Physical>,
    icon: Rectangle<f64, Physical>,
    source: Rectangle<f64, Buffer>,
    radius: f64,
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
        frame.render_texture_from_to(
            &self.snapshot_texture,
            src,
            dst,
            damage,
            &[],
            smithay::utils::Transform::Normal,
            self.alpha,
            Some(&self.program),
            &[
                Uniform::new("bounds_origin", vec2(bounds.loc.x, bounds.loc.y)),
                Uniform::new("bounds_size", vec2(bounds.size.w, bounds.size.h)),
                Uniform::new("frame_origin", vec2(self.frame.loc.x, self.frame.loc.y)),
                Uniform::new("frame_size", vec2(self.frame.size.w, self.frame.size.h)),
                Uniform::new("icon_origin", vec2(self.icon.loc.x, self.icon.loc.y)),
                Uniform::new("icon_size", vec2(self.icon.size.w, self.icon.size.h)),
                Uniform::new("source_origin", vec2(self.source.loc.x, self.source.loc.y)),
                Uniform::new("source_size", vec2(self.source.size.w, self.source.size.h)),
                Uniform::new("radius", self.radius as f32),
                Uniform::new("along", self.along as f32),
            ],
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
