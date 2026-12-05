//! Frosted glass and shadows drawn round and under a canvas's panes.

use std::sync::atomic::Ordering;

use meridian_renderer::{
    canvas::{self, Painting, Spot, model::Pace},
    geometry::{Physical, Rectangle, Scale},
    glass::{SLACK, backdrop::Backdrop, evened, grown, pane::Pane, reach, thinned},
    rounded::{Radii, RoundedRect},
    scene::Id,
};
use meridian_vulkan::Renderer;

use super::{Bounds, CLEAR, Frame, Frosted, OwnCanvas, framed};

impl OwnCanvas {
    /// Puts the blur of what the canvas draws under each of `panes` in
    /// place of the pane's mark among `elements`, the lowest pane first, so
    /// that one over another blurs it too. Only what is within `window`,
    /// and within the cut of the group a pane is in, is blurred, and the
    /// blur runs on at their edges as it is there: what is round them is
    /// not behind the glass. A pane with nothing of the canvas under it
    /// shows what is behind the surface alone.
    pub(super) fn frost(
        &self,
        elements: &mut Vec<meridian_renderer::OutputElement>,
        panes: &[canvas::GlassPane],
        renderer: &mut Renderer,
        window: Rectangle<i32, Physical>,
        scale: f64,
    ) {
        let (clarity, refraction, bend) = {
            let look = self.drawing.look.borrow();
            (look.clarity, look.refraction, look.bend)
        };
        let mut frosted = self.frosted.borrow_mut();
        frosted.retain(|pane, _| panes.iter().any(|shown| shown.id == *pane));
        for pane in panes {
            let Some(index) = elements.iter().position(|element| element.id == pane.id) else {
                continue;
            };
            let blur = thinned(pane.frost, f64::from(clarity), scale);
            let Some(window) = elements[index]
                .clip
                .map_or(Some(window), |cut| cut.intersection(window))
            else {
                continue;
            };
            let bent_reach = pane.placed.bend_reach(refraction, bend);
            let needed = grown(
                pane.placed.extent().to_i32_up(),
                reach(blur.0, blur.1) + bent_reach,
            )
            .intersection(window)
            .filter(|needed| {
                elements[index + 1..]
                    .iter()
                    .filter_map(meridian_renderer::OutputElement::area)
                    .any(|area| area.overlaps(*needed))
            });
            let Some(needed) = needed else {
                frosted.remove(&pane.id);
                continue;
            };
            let fits = frosted.get(&pane.id).is_some_and(|kept| {
                let backdrop = &kept.backdrop;
                (backdrop.halvings, backdrop.spread) == blur && backdrop.area.contains_rect(needed)
            });
            if !fits {
                let area = grown(needed, SLACK).intersection(window).unwrap_or(needed);
                match Backdrop::new(renderer, evened(area, 1 << blur.0, window), blur) {
                    Ok(backdrop) => {
                        let inside = frosted
                            .remove(&pane.id)
                            .map_or_else(Id::new, |kept| kept.inside);
                        frosted.insert(pane.id, Frosted { backdrop, inside });
                    }
                    Err(error) => {
                        tracing::warn!("cannot blur under glass: {error}");
                        continue;
                    }
                }
            }
            let Some(kept) = frosted.get_mut(&pane.id) else {
                continue;
            };
            if let Err(error) =
                kept.backdrop
                    .update(renderer, &elements[index + 1..], needed, CLEAR)
            {
                tracing::warn!("cannot blur under glass: {error}");
                continue;
            }
            let backdrop = &kept.backdrop;
            let mut glass = Pane {
                id: pane.id,
                inside_id: kept.inside,
                blur: backdrop.blurred().clone(),
                history: backdrop.history.clone(),
                area: backdrop.area,
                shape: pane.placed,
                contrast: pane.contrast,
                clarity,
                refraction,
                bend,
                white: 1.0,
                rimmed: pane.contrast != meridian_renderer::glass::Contrast::None,
                behind: None,
            }
            .elements();
            // What the canvas draws under it may leave some of the blur
            // clear, where what is behind the surface shows.
            for element in &mut glass {
                element.opaque.clear();
            }
            elements.splice(index..=index, glass);
        }
    }

    pub(super) fn glass(
        &self,
        panes: &[canvas::GlassPane],
        scale: Scale<f64>,
    ) -> Vec<meridian_renderer::OutputElement> {
        let drawing = &*self.drawing;
        let blurs = drawing
            .bound
            .effects
            .as_ref()
            .filter(|(_, blurs)| blurs.load(Ordering::Relaxed));
        let mut bases = self.bases.borrow_mut();
        bases.retain(|pane, _| panes.iter().any(|shown| shown.id == *pane));
        let mut under = |pane: &canvas::GlassPane, color: [f32; 4]| {
            let id = *bases.entry(pane.id).or_default();
            let rect = pane.shape.rect.to_f64();
            let [top_left, top_right, bottom_right, bottom_left] =
                pane.shape.radii.map(|radius| f64::from(radius.max(0)));
            RoundedRect::new(
                id,
                rect,
                color,
                Radii {
                    top_left,
                    top_right,
                    bottom_right,
                    bottom_left,
                },
                pane.shape.opacity,
            )
            .element(scale)
        };
        if let Some((manager, _)) = blurs {
            let region: Vec<Bounds> = panes.iter().flat_map(|pane| strips(&pane.shape)).collect();
            if *self.blurred.borrow() != region {
                let mut effect = self.effect.borrow_mut();
                let effect = effect.get_or_insert_with(|| {
                    manager.get_background_effect(&self.surface, &drawing.handle, ())
                });
                if region.is_empty() {
                    effect.set_blur_region(None);
                } else {
                    let made = drawing.bound.compositor.create_region(&drawing.handle, ());
                    for &(x, y, width, height) in &region {
                        made.add(x, y, width, height);
                    }
                    effect.set_blur_region(Some(&made));
                    made.destroy();
                }
                self.blurred.replace(region);
            }
            return panes
                .iter()
                .filter_map(|pane| Some(under(pane, pane.contrast.veil()?)))
                .collect();
        }
        if let Some(effect) = self.effect.borrow_mut().take() {
            effect.destroy();
            self.blurred.borrow_mut().clear();
        }
        let look = drawing.look.borrow();
        panes.iter().map(|pane| under(pane, look.glass)).collect()
    }

    pub(super) fn shadow(
        &self,
        frame: Frame,
        size: (u32, u32),
        renderer: &mut Renderer,
        spot: Spot,
        painting: Painting<'_>,
    ) -> Vec<meridian_renderer::OutputElement> {
        let framing = &mut *self.framing.borrow_mut();
        if framing.made_for != Some((frame, size)) {
            let mut bytes = Vec::new();
            for edit in framed(frame, size) {
                edit.write_within_limits(&mut bytes);
            }
            framing.model.apply(&bytes, painting.now, Pace::default());
            framing.made_for = Some((frame, size));
        }
        let resources = self.drawing.resources.borrow();
        canvas::elements(&mut framing.model, &resources, renderer, spot, painting)
    }
}

fn strips(shape: &meridian_renderer::glass::Shape) -> Vec<Bounds> {
    let rect = shape.rect;
    let (x, y, width, height) = (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
    if width <= 0 || height <= 0 {
        return Vec::new();
    }
    let [top_left, top_right, bottom_right, bottom_left] = shape
        .radii
        .map(|radius| radius.clamp(0, width.min(height) / 2));
    // How far in from its side a corner of `radius` is, `row` rows in from
    // its end.
    let inset = |radius: i32, row: i32| {
        if row >= radius {
            return 0;
        }
        let from = f64::from(radius - row) - 0.5;
        let radius = f64::from(radius);
        (radius - (radius * radius - from * from).max(0.0).sqrt()).round() as i32
    };
    let mut strips = Vec::new();
    let top = top_left.max(top_right);
    let bottom = bottom_left.max(bottom_right);
    for row in 0..top.min(height) {
        let (left, right) = (inset(top_left, row), inset(top_right, row));
        strips.push((x + left, y + row, width - left - right, 1));
    }
    let middle = height - top - bottom;
    if middle > 0 {
        strips.push((x, y + top, width, middle));
    }
    for row in 0..bottom.min(height - top) {
        let (left, right) = (inset(bottom_left, row), inset(bottom_right, row));
        strips.push((x + left, y + height - 1 - row, width - left - right, 1));
    }
    strips
}

#[cfg(test)]
mod tests {
    use meridian_renderer::{
        geometry::{Point, Rectangle, Size},
        glass::Shape,
    };

    use super::strips;

    fn shape(width: i32, height: i32, radii: [i32; 4]) -> Shape {
        Shape {
            rect: Rectangle::new(Point::from((5, 7)), Size::from((width, height))),
            radii,
            opacity: 1.0,
        }
    }

    #[test]
    fn a_square_pane_is_one_strip_and_a_rounded_one_steps_in_at_its_corners() {
        assert_eq!(strips(&shape(10, 6, [0; 4])), [(5, 7, 10, 6)]);
        assert_eq!(
            strips(&shape(10, 8, [3, 0, 3, 0])),
            [
                (6, 7, 9, 1),
                (5, 8, 10, 1),
                (5, 9, 10, 1),
                (5, 10, 10, 2),
                (5, 14, 9, 1),
                (5, 13, 10, 1),
                (5, 12, 10, 1),
            ]
        );
        assert!(strips(&shape(0, 6, [3; 4])).is_empty());
    }
}
