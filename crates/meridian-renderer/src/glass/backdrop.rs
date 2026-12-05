//! What is behind one glass surface on one output: drawn again on its own
//! where it changed, and blurred again only then.

use std::rc::Rc;

use meridian_vulkan::{Renderer, Texture, VulkanError};

use super::chain::Chain;
use crate::{
    OutputElement,
    geometry::{Physical, Point, Rectangle, Transform},
    gpu,
    scene::{self, History, Tracker},
};

pub(super) const HALVED_FROM: u32 = 4;

#[derive(Debug)]
pub struct Backdrop {
    /// Where on the output it is, in its pixels.
    pub area: Rectangle<i32, Physical>,
    /// How many times it is halved, and how far each pass spreads.
    pub halvings: u32,
    pub spread: f32,
    damage: Tracker<Texture>,
    behind: Texture,
    behind_history: Rc<History>,
    drawn: bool,
    chain: Chain,
    /// Changes each time the blur does.
    pub history: Rc<History>,
}

impl Backdrop {
    /// A backdrop of `area`, blurred by `halvings` halvings each spreading
    /// `spread` of its usual reach.
    ///
    /// # Errors
    /// When the GPU has no memory for its pictures.
    pub fn new(
        renderer: &mut Renderer,
        area: Rectangle<i32, Physical>,
        (halvings, spread): (u32, f32),
    ) -> Result<Self, VulkanError> {
        Ok(Self {
            area,
            halvings,
            spread,
            damage: Tracker::default(),
            behind: gpu::texture(renderer, "glass backdrop", (area.size.w, area.size.h))?,
            behind_history: Rc::new(History::default()),
            drawn: false,
            chain: Chain::new(
                renderer,
                area.size,
                halvings,
                spread,
                halvings < HALVED_FROM,
            )?,
            history: Rc::new(History::default()),
        })
    }

    /// The same, only halved `halvings` times, to be measured.
    ///
    /// # Errors
    /// When the GPU has no memory for its pictures.
    pub fn halved(
        renderer: &mut Renderer,
        area: Rectangle<i32, Physical>,
        halvings: u32,
    ) -> Result<Self, VulkanError> {
        Ok(Self {
            area,
            halvings,
            spread: 0.0,
            damage: Tracker::default(),
            behind: gpu::texture(renderer, "gauge backdrop", (area.size.w, area.size.h))?,
            behind_history: Rc::new(History::default()),
            drawn: false,
            chain: Chain::halving(renderer, area.size, halvings)?,
            history: Rc::new(History::default()),
        })
    }

    /// Moves it to `area`, as large as it is: what is behind is drawn and
    /// blurred again whole at the next update, into the textures it has.
    pub fn move_to(&mut self, area: Rectangle<i32, Physical>) {
        debug_assert_eq!(area.size, self.area.size, "a backdrop keeps its size");
        self.area = area;
        self.damage = Tracker::default();
        self.drawn = false;
    }

    /// Draws what changed of what is `below` the glass within `within`, and
    /// blurs it again if anything did: whether it did.
    ///
    /// # Errors
    /// When the GPU has no memory for what it draws into, or fails.
    pub fn update(
        &mut self,
        renderer: &mut Renderer,
        below: &[OutputElement],
        within: Rectangle<i32, Physical>,
        clear: [f32; 4],
    ) -> Result<bool, VulkanError> {
        let area = self.area;
        let Some(within) = within.intersection(area) else {
            return Ok(false);
        };
        let offset = Point::from((-area.loc.x, -area.loc.y));
        let below: Vec<OutputElement> = below
            .iter()
            .filter(|element| element.area().is_some_and(|bounds| bounds.overlaps(within)))
            .map(|element| element.clone().clipped(within).moved(offset))
            .collect();
        let age = usize::from(self.drawn);
        self.drawn = false;
        let drawn = self.damage.frame(below, self.area.size, age, clear);
        if drawn.is_empty() {
            self.drawn = true;
            return Ok(false);
        }
        let mut frame = renderer.frame(&self.behind, self.behind.size())?;
        scene::draw(&mut frame, &drawn, self.area.size, Transform::Normal, clear)?;
        frame.record()?;
        self.drawn = true;
        self.behind_history.changed(
            drawn
                .damage
                .iter()
                .map(|rect| {
                    Rectangle::new(
                        (rect.loc.x, rect.loc.y).into(),
                        (rect.size.w, rect.size.h).into(),
                    )
                })
                .collect(),
        );
        let blurred = self.chain.blur(renderer, &self.behind, &drawn.damage)?;
        self.history.changed(
            blurred
                .into_iter()
                .map(|rect| {
                    Rectangle::new(
                        (rect.loc.x, rect.loc.y).into(),
                        (rect.size.w, rect.size.h).into(),
                    )
                })
                .collect(),
        );
        Ok(true)
    }

    /// What is behind the glass before blurring, in physical pixels over
    /// `self.area`, and its change history.
    pub fn behind(&self) -> (&Texture, &Rc<History>) {
        (&self.behind, &self.behind_history)
    }

    /// The blur, in light, as large as the area, or half as large from
    /// [`HALVED_FROM`] halvings.
    pub fn blurred(&self) -> &Texture {
        self.chain.blurred()
    }

    /// Its smallest halving, in light.
    pub fn smallest(&self) -> &Texture {
        self.chain.smallest()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gpu::testing::Gpu,
        scene::{Draw, Element, Id},
    };

    #[test]
    fn changes_outside_within_do_not_redraw_or_reblur_backdrop() {
        let mut gpu = Gpu::any().expect("a GPU");
        let area = Rectangle::new((0, 0).into(), (128, 128).into());
        let needed = Rectangle::new((0, 0).into(), (128, 64).into());
        let mut backdrop = Backdrop::new(&mut gpu.renderer, area, (2, 1.0)).expect("backdrop");
        let bg = Element::new(Id::new(), area, Draw::Solid([0.1, 0.2, 0.3, 1.0]));
        let window_id = Id::new();
        let win_a = Element::new(
            window_id,
            Rectangle::new((0, 80).into(), (128, 48).into()),
            Draw::Solid([1.0, 0.0, 0.0, 1.0]),
        );
        assert!(
            backdrop
                .update(&mut gpu.renderer, &[win_a, bg.clone()], needed, [0.0; 4])
                .expect("first update")
        );

        // Window changes inside unused SLACK margin (y=80..128, outside needed y=0..64).
        let win_b = Element::new(
            window_id,
            Rectangle::new((0, 80).into(), (128, 48).into()),
            Draw::Solid([0.0, 1.0, 0.0, 1.0]),
        );
        assert!(
            !backdrop
                .update(
                    &mut gpu.renderer,
                    &[win_b.clone(), bg.clone()],
                    needed,
                    [0.0; 4]
                )
                .expect("slack-only change skipped")
        );

        // Once needed expands to cover y=0..96, the backdrop updates for the newly exposed strip.
        let grown = Rectangle::new((0, 0).into(), (128, 96).into());
        assert!(
            backdrop
                .update(&mut gpu.renderer, &[win_b, bg], grown, [0.0; 4])
                .expect("growth into slack updates")
        );
    }
}
