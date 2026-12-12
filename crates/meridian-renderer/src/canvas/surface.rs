//! Whole-canvas compositing passes: stretching, fading, and clipping a built
//! canvas to a rounded window shape.

use std::time::Instant;

use meridian_canvas::NodeId;
use meridian_vulkan::Renderer;

use super::{
    Painting, Spot,
    builder::built,
    layer::{Layer, Look},
    model::{Model, Resources},
    transform::Resize,
};
use crate::{
    OutputElement,
    geometry::{Logical, Physical, Point, Rectangle, Scale},
    rounded::Radii,
    scene::{Draw, Element, Id},
};

pub(super) fn whole(canvas: &Model) -> Rectangle<f64, Logical> {
    let (width, height) = canvas.tree.size();
    Rectangle::from_size((f64::from(width), f64::from(height)).into())
}

pub(super) fn stretched(
    canvas: &mut Model,
    resources: &Resources,
    renderer: &mut Renderer,
    root: NodeId,
    spot: Spot,
    own_scale: Scale<f64>,
    painting: Painting<'_>,
) -> Vec<OutputElement> {
    let stretch = painting.stretch;
    // Drawn from the picture's own top left, for the picture to stay as it
    // is while it moves, at the canonical unstretched scale so tile cache
    // keys do not drift by floating-point rounding across stretch values.
    let own = Spot {
        origin: Point::default(),
        scale: own_scale,
        alpha: 1.0,
    };
    let unstretched = Painting {
        area: None,
        shape: None,
        stretch: Scale::from(1.0),
        ..painting
    };
    let all = own.physical(whole(canvas));
    let drawn = built(
        canvas,
        resources,
        renderer,
        root,
        own,
        unstretched,
        (all, all),
    );
    let floor = canvas.floor;
    let runs = runs(drawn, |element| {
        element.id == floor || canvas.glass.iter().any(|pane| pane.id == element.id)
    });
    let resize = Resize {
        times: (stretch.x, stretch.y),
        by: (spot.origin.x, spot.origin.y),
        logical: (0.0, 0.0),
    };
    let least = stretch.x.min(stretch.y);
    for pane in &mut canvas.glass {
        pane.placed.rect = resize.exact(pane.placed.rect);
        pane.placed.radii = pane.placed.radii.map(|radius| radius * least);
        pane.placed.fade *= stretch.y;
        pane.placed.scale *= least;
    }
    let margin = crate::scene::texel_margin((stretch.x, stretch.y));
    let look = Look {
        clip: None,
        blur: (0.0, 0.0),
        brightness: 1.0,
        saturation: 1.0,
        shadows: Vec::new(),
        fade: [0.0; 4],
        opacity: 1.0,
    };
    canvas.pictures.stretched_used = Some(painting.now);
    canvas
        .pictures
        .stretched
        .resize_with(runs.len(), Layer::default);
    let mut kept = Vec::new();
    for ((mut inner, mark), layer) in runs.into_iter().zip(&mut canvas.pictures.stretched) {
        let opaque: Vec<_> = inner
            .iter()
            .flat_map(|element| element.opaque.iter())
            .filter(|_| spot.alpha >= 1.0)
            .filter_map(|&rect| crate::scene::opaque_within(resize.exact(rect.to_f64()), margin))
            .collect();
        inner.reverse();
        match layer.elements(renderer, inner, &look, (all, true), "stretched canvas") {
            Ok(mut elements) => {
                elements.reverse();
                for element in &mut elements {
                    element.geometry = resize.physical(element.geometry);
                    element.clip = element.clip.map(|clip| resize.physical(clip));
                    element.alpha *= spot.alpha;
                    element.opaque = opaque
                        .iter()
                        .filter_map(|rect| rect.intersection(element.geometry))
                        .collect();
                }
                kept.extend(elements);
            }
            Err(error) => {
                tracing::warn!("cannot draw a canvas stretched as one picture: {error}");
            }
        }
        if let Some(mut mark) = mark {
            // Cut as the group it is in was, where it is drawn unstretched.
            mark.geometry = resize.physical(mark.geometry);
            mark.clip = mark.clip.map(|clip| resize.physical(clip));
            mark.alpha *= spot.alpha;
            if spot.alpha < 1.0 {
                mark.opaque.clear();
            }
            kept.push(mark);
        }
    }
    kept
}

// `drawn`, bottom first, faded to `alpha` as one picture so overlapping
// elements do not show through; glass fades on its own between runs.
pub(super) fn faded(
    canvas: &mut Model,
    renderer: &mut Renderer,
    drawn: Vec<OutputElement>,
    alpha: f32,
    bounds: Rectangle<i32, Physical>,
    now: Instant,
) -> Vec<OutputElement> {
    let floor = canvas.floor;
    let runs = runs(drawn, |element| {
        element.id == floor || canvas.glass.iter().any(|pane| pane.id == element.id)
    });
    let look = Look {
        clip: None,
        blur: (0.0, 0.0),
        brightness: 1.0,
        saturation: 1.0,
        shadows: Vec::new(),
        fade: [0.0; 4],
        opacity: alpha,
    };
    canvas.pictures.faded_used = Some(now);
    canvas
        .pictures
        .faded
        .resize_with(runs.len(), Layer::default);
    let mut kept = Vec::new();
    for ((mut inner, mark), layer) in runs.into_iter().zip(&mut canvas.pictures.faded) {
        inner.reverse();
        match layer.elements(renderer, inner, &look, (bounds, false), "faded canvas") {
            Ok(mut elements) => {
                elements.reverse();
                kept.extend(elements);
            }
            Err(error) => tracing::warn!("cannot fade a canvas as one picture: {error}"),
        }
        if let Some(mut mark) = mark {
            mark.alpha *= alpha;
            mark.opaque.clear();
            kept.push(mark);
        }
    }
    kept
}

pub(super) fn cut_to(
    canvas: &mut Model,
    renderer: &mut Renderer,
    drawn: Vec<OutputElement>,
    (shape, spot): ((Rectangle<f64, Physical>, Radii), Spot),
    bounds: Rectangle<i32, Physical>,
) -> Vec<OutputElement> {
    let (window, radii) = shape;
    let round = [
        radii.top_left,
        radii.top_right,
        radii.bottom_right,
        radii.bottom_left,
    ];
    let logical = (
        spot.surface(window),
        round.map(|radius| radius / spot.scale.x),
    );
    canvas.glass.retain_mut(|pane| {
        let placed = within_window((pane.placed.rect, pane.placed.radii), (window, round));
        let own = (pane.shape.rect.to_f64(), pane.shape.radii.map(f64::from));
        let (Some(placed), Some(own)) = (placed, within_window(own, logical)) else {
            return false;
        };
        (pane.placed.rect, pane.placed.radii) = placed;
        pane.shape.rect = own.0.to_i32_round();
        pane.shape.radii = own.1.map(|radius| radius.round() as i32);
        true
    });
    let floor = canvas.floor;
    let runs = runs(drawn, |element| {
        element.id == floor || canvas.glass.iter().any(|pane| pane.id == element.id)
    });
    let loc = shape.0.loc.to_i32_round();
    let end = (shape.0.loc + shape.0.size.to_point()).to_i32_round();
    let whole = Rectangle::new(loc, (end - loc).to_size());
    // When unstretched, the canvas surface itself is snapped to whole output
    // pixels (`Spot::physical`). Aligning the window clip to those same whole
    // pixel edges avoids a full-window offscreen pass at fractional scales and
    // keeps only the four rounded corners pictured.
    let look = Look {
        clip: Some((whole.to_f64(), shape.1)),
        blur: (0.0, 0.0),
        brightness: 1.0,
        saturation: 1.0,
        shadows: Vec::new(),
        fade: [0.0; 4],
        opacity: 1.0,
    };
    let corners = shape.1.corners(whole, renderer.simple_corners);
    let overlapping = corners
        .iter()
        .enumerate()
        .any(|(i, a)| corners[i + 1..].iter().any(|b| a.overlaps(*b)));
    let (pictured, within) = if overlapping {
        (vec![whole], Vec::new())
    } else {
        let within = Rectangle::subtract_rects_many(vec![whole], corners.iter().copied());
        (corners, within)
    };
    canvas
        .pictures
        .shaped
        .resize_with(runs.len(), Default::default);
    let mut kept = Vec::new();
    for ((mut inner, mark), layers) in runs.into_iter().zip(&mut canvas.pictures.shaped) {
        inner.reverse();
        let mut cut = Vec::new();
        for (index, layer) in layers.iter_mut().enumerate() {
            let Some(corner) = pictured
                .get(index)
                .and_then(|corner| corner.intersection(bounds))
            else {
                let _ = layer.elements(
                    renderer,
                    Vec::new(),
                    &look,
                    (bounds, false),
                    "window corner",
                );
                continue;
            };
            let under = inner
                .iter()
                .filter(|element| element.area().is_some_and(|area| area.overlaps(corner)))
                .cloned()
                .collect();
            match layer.elements(renderer, under, &look, (corner, false), "window corner") {
                Ok(elements) => cut.extend(elements),
                Err(error) => tracing::warn!("cannot round a canvas window: {error}"),
            }
        }
        for element in inner {
            let Some(area) = element.area() else {
                continue;
            };
            cut.extend(
                within
                    .iter()
                    .filter(|rect| rect.overlaps(area))
                    .map(|&rect| element.clone().clipped(rect)),
            );
        }
        cut.reverse();
        kept.extend(cut);
        kept.extend(mark);
    }
    kept
}

fn within_window<Kind>(
    (rect, radii): (Rectangle<f64, Kind>, [f64; 4]),
    (window, round): (Rectangle<f64, Kind>, [f64; 4]),
) -> Option<(Rectangle<f64, Kind>, [f64; 4])> {
    let cut = rect.intersection(window)?;
    let left = cut.loc.x - window.loc.x;
    let top = cut.loc.y - window.loc.y;
    let right = window.loc.x + window.size.w - cut.loc.x - cut.size.w;
    let bottom = window.loc.y + window.size.h - cut.loc.y - cut.size.h;
    let past_left = rect.loc.x < window.loc.x;
    let past_top = rect.loc.y < window.loc.y;
    let past_right = rect.loc.x + rect.size.w > window.loc.x + window.size.w;
    let past_bottom = rect.loc.y + rect.size.h > window.loc.y + window.size.h;
    let corners = [
        (left.max(top), past_left || past_top),
        (right.max(top), past_right || past_top),
        (right.max(bottom), past_right || past_bottom),
        (left.max(bottom), past_left || past_bottom),
    ];
    let radii = std::array::from_fn(|corner| {
        let (inset, past) = corners[corner];
        // Cut there, its own corner is outside the window.
        let own = if past { 0.0 } else { radii[corner] };
        // A flare reaches out past the side, as no corner of a window does.
        if own < 0.0 {
            own
        } else {
            own.max(round[corner] - inset)
        }
    });
    Some((cut, radii))
}

// Split `drawn` at glass boundaries so a picture holds only what is under
// or over a glass pane, never both.
pub(super) fn runs(
    drawn: Vec<OutputElement>,
    marks: impl Fn(&OutputElement) -> bool,
) -> Vec<(Vec<OutputElement>, Option<OutputElement>)> {
    let mut runs = Vec::new();
    let mut run = Vec::new();
    for element in drawn {
        if marks(&element) {
            runs.push((std::mem::take(&mut run), Some(element)));
        } else {
            run.push(element);
        }
    }
    runs.push((run, None));
    runs
}

pub(super) fn marker(id: Id, at: Point<i32, Physical>) -> OutputElement {
    Element::new(id, Rectangle::new(at, (0, 0).into()), Draw::Solid([0.0; 4]))
}
