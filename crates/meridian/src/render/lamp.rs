//! A window minimizing bent down into its icon on a dock below, and coming
//! back out of it: a picture of it drawn warped, each point of the output
//! showing the part of the window that pours through there.

use std::time::Instant;

use meridian_vulkan::Texture;
use smithay::utils::{Logical, Point, Rectangle, Size, Transform};

use super::{OutputElement, Place, snapshot::Snapshot};
use crate::{
    animation::{AnimatedRect, Spring, smoothstep},
    color::Conversion,
    renderer::programs::{lamp, lamp_converted},
    scene::{Draw, Element, Id, Input, Sampled},
};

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
        place: Place,
        along: f64,
        now: Instant,
        conversion: Option<Conversion>,
    ) -> OutputElement {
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
        let frame = place.physical_rect(frame);
        let icon = place.physical_rect(icon);
        let picture = area.to_physical(place.scale);
        let vec2 = |x: f64, y: f64| [x as f32, y as f32];
        let edges = bounds.to_f64();
        let params = lamp::Params {
            bounds_origin: vec2(edges.loc.x, edges.loc.y),
            bounds_size: vec2(edges.size.w, edges.size.h),
            frame_origin: vec2(frame.loc.x, frame.loc.y),
            frame_size: vec2(frame.size.w, frame.size.h),
            icon_origin: vec2(icon.loc.x, icon.loc.y),
            icon_size: vec2(icon.size.w, icon.size.h),
            picture_origin: vec2(picture.loc.x, picture.loc.y),
            picture_size: vec2(picture.size.w, picture.size.h),
            along: along as f32,
        };
        let texture: &Texture = self.snapshot.texture();
        let (width, height) = texture.size();
        let input = Input::Texture(Sampled {
            image: texture.clone(),
            src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
            transform: Transform::Normal,
            content: None,
        });
        let draw = match conversion {
            Some(conversion) => Draw::effect(
                &lamp_converted::SHADER,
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
                input,
            ),
            None => Draw::effect(&lamp::SHADER, &params, input),
        };
        let mut element = Element::new(self.id, bounds, draw);
        element.alpha = 1.0 - smoothstep(0.85, 1.0, along) as f32;
        element
    }
}
