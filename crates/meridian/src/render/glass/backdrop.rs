//! What is behind one glass surface on one output: drawn again on its own
//! where it changed, and blurred again only then.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Offscreen,
            damage::{self, OutputDamageTracker},
            element::utils::{Relocate, RelocateRenderElement},
            utils::CommitCounter,
        },
    },
    utils::{Physical, Point, Rectangle, Scale, Transform},
};

use super::{GlassShaders, chain::Chain};
use crate::{
    render::OutputElement,
    renderer::{GpuRenderer, GpuTexture, RenderError},
};

#[derive(Debug)]
pub struct Backdrop {
    /// Where on the output it is, in its pixels.
    pub area: Rectangle<i32, Physical>,
    /// How many times it is halved, and how far each pass spreads.
    pub halvings: u32,
    pub spread: f32,
    damage: OutputDamageTracker,
    behind: GpuTexture,
    drawn: bool,
    chain: Chain,
    /// Goes up each time the blur changes.
    pub commit: CommitCounter,
}

impl Backdrop {
    pub fn new(
        renderer: &mut GpuRenderer,
        area: Rectangle<i32, Physical>,
        (halvings, spread): (u32, f32),
        scale: Scale<f64>,
    ) -> Result<Self, RenderError> {
        let size = (area.size.w.max(1), area.size.h.max(1)).into();
        Ok(Self {
            area,
            halvings,
            spread,
            damage: OutputDamageTracker::new(area.size, scale, Transform::Normal),
            behind: renderer.create_buffer(Fourcc::Abgr8888, size)?,
            drawn: false,
            chain: Chain::new(renderer, area.size, halvings, spread, true)?,
            commit: CommitCounter::default(),
        })
    }

    /// Draws what changed of what is `below` the glass, and blurs it again
    /// if anything did.
    pub fn update(
        &mut self,
        renderer: &mut GpuRenderer,
        shaders: &GlassShaders,
        below: &[OutputElement],
        clear: Color32F,
    ) -> Result<(), RenderError> {
        let offset = Point::from((-self.area.loc.x, -self.area.loc.y));
        let below: Vec<_> = below
            .iter()
            .map(|element| RelocateRenderElement::from_element(element, offset, Relocate::Relative))
            .collect();
        let age = usize::from(self.drawn);
        let mut target = renderer.bind(&mut self.behind)?;
        let drawn = self
            .damage
            .render_output(renderer, &mut target, age, &below, clear);
        drop(target);
        self.drawn = drawn.is_ok();
        let changed = match drawn {
            Ok(result) => result.damage.is_some_and(|damage| !damage.is_empty()),
            Err(damage::Error::Rendering(error)) => return Err(error),
            Err(damage::Error::OutputNoMode(_)) => return Err(RenderError::NoSize),
        };
        if changed {
            self.chain.blur(renderer, shaders, &self.behind)?;
            self.commit.increment();
        }
        Ok(())
    }

    /// The blur, in light, as large as the area.
    pub fn blurred(&self) -> &GpuTexture {
        self.chain.blurred()
    }
}
