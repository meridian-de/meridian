//! The loupe a color is picked through: the pixels around the pointer,
//! each drawn large and square, the one picked ringed, in a rounded frame
//! beside the pointer. And the one over text a finger selects: the text
//! there larger in a pill with a card's rim and shadow.

use meridian_vulkan::{Renderer, Texture, VulkanError};

use super::{
    Assets, CardIds, OutputElement,
    rounded::{Radii, RoundedRect, shaped},
    shadow::Cast,
    target::Target,
    whole,
};
use crate::{
    geometry::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    glass::CardGlass,
    renderer::{self, programs::loupe},
    scene::{self, Draw, Element, Id, Input},
    settings::Look,
    text_loupe::View,
};

const TEXELS: i32 = 11;
const ZOOM: i32 = 12;
const RADIUS: f64 = 20.0;
const GAP: f64 = 24.0;

/// The loupe for a pointer on the pixel `picked` of an output `output_size`
/// large, shown at `scale`, over what `elements` draw, the cursor left out:
/// none where nothing could be drawn.
pub fn element(
    renderer: &mut Renderer,
    elements: &[OutputElement],
    picked: Point<i32, Physical>,
    output_size: Size<i32, Physical>,
    scale: Scale<f64>,
) -> Option<OutputElement> {
    let around = Rectangle::new(
        picked - Point::from((TEXELS / 2, TEXELS / 2)),
        Size::from((TEXELS, TEXELS)),
    );
    let texture = pixels_around(renderer, elements, around)
        .inspect_err(|error| {
            if !error.is_device_lost() {
                tracing::warn!("no loupe: {error}");
            }
        })
        .ok()?;
    let side = f64::from(TEXELS * ZOOM) * scale.x;
    let gap = GAP * scale.x;
    let output = output_size.to_f64();
    let picked = picked.to_f64();
    // Down and right of the pointer, or the other way where it would leave
    // the output.
    let along = |at: f64, room: f64| {
        if at + gap + side <= room {
            at + gap
        } else {
            (at - gap - side).max(0.0)
        }
    };
    let geometry = Rectangle::new(
        Point::from((along(picked.x, output.w), along(picked.y, output.h))),
        Size::from((side, side)),
    )
    .to_i32_round();
    let shown = geometry.size.to_f64();
    let params = loupe::Params {
        texels: [TEXELS as f32, TEXELS as f32],
        size: [shown.w as f32, shown.h as f32],
        radius: (RADIUS * scale.x) as f32,
    };
    // Drawn anew each frame, as what is under the pointer and where it is
    // change.
    Some(Element::new(
        Id::new(),
        geometry,
        Draw::effect(&loupe::SHADER, &params, Input::Texture(whole(&texture))),
    ))
}

/// The loupe over text as `view` has it, on an output whose layout starts
/// at `origin`, shown at `scale` in `target`, over what `elements` draw,
/// the cursor left out, frontmost first: the pill's rim, the text and its
/// shadow. None where nothing could be drawn.
#[expect(
    clippy::too_many_arguments,
    reason = "what the loupe shows, where, and in what look"
)]
pub fn text_elements(
    renderer: &mut Renderer,
    assets: &Assets,
    elements: &[OutputElement],
    view: View,
    ids: &CardIds,
    (origin, scale): (Point<i32, Logical>, Scale<f64>),
    target: &Target,
    (look, glass): (&Look, bool),
) -> Option<Vec<OutputElement>> {
    let local =
        |rect: Rectangle<f64, Logical>| Rectangle::new(rect.loc - origin.to_f64(), rect.size);
    let around = local(view.source).to_physical(scale).to_i32_round();
    let texture = pixels_around(renderer, elements, around)
        .inspect_err(|error| {
            if !error.is_device_lost() {
                tracing::warn!("no loupe over the text: {error}");
            }
        })
        .ok()?;
    let pill = local(view.pill);
    let radius = pill.size.h / 2.0;
    let radii = Radii::all(radius);
    let mut shown = Vec::new();
    let card = CardGlass::for_look(look);
    let mut shape = |rect: RoundedRect| {
        let mut rect = rect;
        rect.recolor(|color| target.color(color));
        shown.push(rect.element(scale));
    };
    let rim = if glass { card.rim } else { card.plain_rim };
    shape(RoundedRect::new(ids.rim, pill, rim, radii, view.alpha).hollowed([1.0; 4]));
    let dst = pill.to_physical_precise_round(scale);
    let mut text = Element::new(
        ids.fill,
        dst,
        shaped(
            whole(&texture),
            dst,
            Some((pill.to_physical(scale), radii.scaled(scale.x))),
            None,
        ),
    );
    text.alpha = view.alpha;
    shown.push(text);
    shown.extend(assets.shadows.elements(
        renderer,
        &ids.shadow,
        Cast::Card {
            radius: radius.round() as i32,
        },
        view.pill,
        1.0,
        (origin, scale),
        view.alpha,
    ));
    Some(shown)
}

fn pixels_around(
    renderer: &mut Renderer,
    elements: &[OutputElement],
    around: Rectangle<i32, Physical>,
) -> Result<Texture, VulkanError> {
    let offset = Point::from((-around.loc.x, -around.loc.y));
    let shown: Vec<OutputElement> = elements
        .iter()
        .map(|element| element.clone().moved(offset))
        .collect();
    let texture = renderer::texture(renderer, "loupe", (around.size.w, around.size.h))?;
    scene::draw_into(
        renderer,
        &texture,
        shown,
        around.size,
        Transform::Normal,
        [0.0, 0.0, 0.0, 1.0],
    )?;
    Ok(texture)
}
