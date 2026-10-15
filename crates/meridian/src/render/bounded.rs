//! An element shown only inside a rectangle of the output. Unlike cropping,
//! it asks nothing of how the element draws: only the damage it is drawn in
//! is cut, so shader elements keep their shape.

use smithay::{
    backend::renderer::{
        element::{Element, Id, Kind, RenderElement},
        utils::{CommitCounter, DamageSet, OpaqueRegions},
    },
    utils::{Buffer, Physical, Point, Rectangle, Scale, Transform, user_data::UserDataMap},
};

use super::OutputElement;
use crate::renderer::{GpuFrame, GpuRenderer, RenderError};

pub struct Bounded {
    element: Box<OutputElement>,
    bounds: Rectangle<i32, Physical>,
}

impl Bounded {
    pub fn new(element: OutputElement, bounds: Rectangle<i32, Physical>) -> Self {
        Self {
            element: Box::new(element),
            bounds,
        }
    }

    pub fn bounds(&self) -> Rectangle<i32, Physical> {
        self.bounds
    }

    /// The same bounds around what `change` makes of the element.
    pub fn map(self, change: impl FnOnce(OutputElement) -> OutputElement) -> Self {
        Self {
            element: Box::new(change(*self.element)),
            bounds: self.bounds,
        }
    }

    fn from(&self, origin: Point<i32, Physical>) -> Rectangle<i32, Physical> {
        Rectangle::new(self.bounds.loc - origin, self.bounds.size)
    }
}

fn within(
    rects: impl IntoIterator<Item = Rectangle<i32, Physical>>,
    bounds: Rectangle<i32, Physical>,
) -> impl Iterator<Item = Rectangle<i32, Physical>> {
    rects
        .into_iter()
        .filter_map(move |rect| rect.intersection(bounds))
}

impl Element for Bounded {
    fn id(&self) -> &Id {
        self.element.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.element.current_commit()
    }

    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.element.location(scale)
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.element.src()
    }

    fn transform(&self) -> Transform {
        self.element.transform()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.element.geometry(scale)
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        let bounds = self.from(self.geometry(scale).loc);
        within(self.element.damage_since(scale, commit), bounds).collect()
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        let bounds = self.from(self.geometry(scale).loc);
        within(self.element.opaque_regions(scale), bounds).collect()
    }

    fn alpha(&self) -> f32 {
        self.element.alpha()
    }

    fn kind(&self) -> Kind {
        self.element.kind()
    }

    fn is_framebuffer_effect(&self) -> bool {
        self.element.is_framebuffer_effect()
    }
}

impl RenderElement<GpuRenderer> for Bounded {
    fn draw(
        &self,
        frame: &mut GpuFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), RenderError> {
        let bounds = self.from(dst.loc);
        let damage: Vec<_> = within(damage.iter().copied(), bounds).collect();
        if damage.is_empty() {
            return Ok(());
        }
        let opaque: Vec<_> = within(opaque_regions.iter().copied(), bounds).collect();
        self.element.draw(frame, src, dst, &damage, &opaque, cache)
    }

    fn capture_framebuffer(
        &self,
        frame: &mut GpuFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        cache: &UserDataMap,
    ) -> Result<(), RenderError> {
        self.element.capture_framebuffer(frame, src, dst, cache)
    }
}
