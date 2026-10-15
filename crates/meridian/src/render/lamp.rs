//! A window minimizing bent down into its icon on a dock below, and coming
//! back out of it: a picture of it drawn warped, each point of the output
//! showing the part of the window that pours through there.

use std::time::Instant;

use smithay::{
    backend::renderer::{
        Texture,
        element::{Element, Id, Kind, RenderElement, UnderlyingStorage},
        utils::{CommitCounter, DamageSet},
    },
    utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, user_data::UserDataMap},
};

use super::{Place, snapshot::Snapshot};
use crate::{
    animation::{AnimatedRect, Spring, smoothstep},
    color::Conversion,
    renderer::{
        GpuFrame, GpuRenderer, GpuTexture, Program, RenderError, program,
        programs::{lamp, lamp_converted},
    },
};

/// The programs windows are bent with, compiled once per renderer: as the
/// picture is, and converting it from SDR.
#[derive(Debug, Clone)]
pub struct LampShader {
    program: Program<lamp::Params>,
    converted: Program<lamp_converted::Params>,
}

impl LampShader {
    /// # Errors
    /// When the GPU driver refuses the shader.
    pub fn compile(renderer: &mut GpuRenderer) -> Result<Self, RenderError> {
        Ok(Self {
            program: program!(renderer, lamp)?,
            converted: program!(renderer, lamp_converted)?,
        })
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
    program: Program<lamp::Params>,
    converted: Program<lamp_converted::Params>,
    conversion: Option<Conversion>,
    snapshot_texture: GpuTexture,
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

impl RenderElement<GpuRenderer> for LampElement {
    fn draw(
        &self,
        frame: &mut GpuFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), RenderError> {
        let vec2 = |x: f64, y: f64| [x as f32, y as f32];
        let bounds = self.bounds.to_f64();
        let params = lamp::Params {
            bounds_origin: vec2(bounds.loc.x, bounds.loc.y),
            bounds_size: vec2(bounds.size.w, bounds.size.h),
            frame_origin: vec2(self.frame.loc.x, self.frame.loc.y),
            frame_size: vec2(self.frame.size.w, self.frame.size.h),
            icon_origin: vec2(self.icon.loc.x, self.icon.loc.y),
            icon_size: vec2(self.icon.size.w, self.icon.size.h),
            picture_origin: vec2(self.picture.loc.x, self.picture.loc.y),
            picture_size: vec2(self.picture.size.w, self.picture.size.h),
            along: self.along as f32,
        };
        let normal = smithay::utils::Transform::Normal;
        match &self.conversion {
            Some(conversion) => frame.render_texture_with(
                &self.snapshot_texture,
                src,
                dst,
                damage,
                &[],
                normal,
                self.alpha,
                &self.converted,
                &lamp_converted::Params {
                    bounds_origin: params.bounds_origin,
                    bounds_size: params.bounds_size,
                    frame_origin: params.frame_origin,
                    frame_size: params.frame_size,
                    icon_origin: params.icon_origin,
                    icon_size: params.icon_size,
                    picture_origin: params.picture_origin,
                    picture_size: params.picture_size,
                    along: params.along,
                    tf: conversion.transfer.0,
                    tf_power: conversion.transfer.1,
                    source_lum: conversion.source,
                    output_lum: conversion.output,
                    to_output: conversion.to_output(),
                },
            ),
            None => frame.render_texture_with(
                &self.snapshot_texture,
                src,
                dst,
                damage,
                &[],
                normal,
                self.alpha,
                &self.program,
                &params,
            ),
        }
    }

    fn underlying_storage(&self, _renderer: &mut GpuRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
