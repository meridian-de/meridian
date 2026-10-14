//! The loupe a color is picked through: the pixels around the pointer,
//! each drawn large and square, the one picked ringed, in a rounded frame
//! beside the pointer. And the one over text a finger selects: the text
//! there larger in a pill with a card's rim and shadow.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Offscreen, Renderer, Texture,
            damage::OutputDamageTracker,
            element::{
                Element, Id, Kind, RenderElement, UnderlyingStorage,
                texture::TextureRenderElement,
                utils::{Relocate, RelocateRenderElement},
            },
            gles::{
                GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform,
                UniformName, UniformType,
            },
            utils::{CommitCounter, DamageSet},
        },
    },
    utils::{
        Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform, user_data::UserDataMap,
    },
};

use super::{
    Assets, CardIds, OutputElement,
    rounded::{Radii, RoundedRect, RoundedTexture},
    shadow::Cast,
    spliced, whole,
};
use crate::{glass::CardGlass, settings::Look, text_loupe::View};

const TEXELS: i32 = 11;
const ZOOM: i32 = 12;
const RADIUS: f64 = 20.0;
const GAP: f64 = 24.0;

/// The program the loupe is drawn with, compiled once per renderer.
#[derive(Debug, Clone)]
pub struct LoupeShader(GlesTexProgram);

impl LoupeShader {
    /// # Errors
    /// When the GPU driver refuses the shader.
    pub fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let program = renderer.compile_custom_texture_shader(
            spliced(include_str!("shaders/loupe.frag")),
            &[
                UniformName::new("texels", UniformType::_2f),
                UniformName::new("size", UniformType::_2f),
                UniformName::new("radius", UniformType::_1f),
            ],
        )?;
        Ok(Self(program))
    }
}

/// The loupe for a pointer on the pixel `picked` of an output `output_size`
/// large, shown at `scale`, over what `elements` draw: none where nothing
/// could be drawn.
pub fn element(
    renderer: &mut GlesRenderer,
    shader: &LoupeShader,
    elements: &[OutputElement],
    picked: Point<i32, Physical>,
    output_size: Size<i32, Physical>,
    scale: Scale<f64>,
) -> Option<LoupeElement> {
    let around = Rectangle::new(
        picked - Point::from((TEXELS / 2, TEXELS / 2)),
        Size::from((TEXELS, TEXELS)),
    );
    let texture = pixels_around(renderer, elements, around, scale)
        .inspect_err(|error| tracing::warn!("no loupe: {error}"))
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
    // Drawn anew each frame, as what is under the pointer and where it is
    // change.
    Some(LoupeElement {
        id: Id::new(),
        program: shader.0.clone(),
        texture,
        geometry,
        radius: RADIUS * scale.x,
    })
}

/// The loupe over text as `view` has it, on an output whose layout starts
/// at `origin`, shown at `scale`, over what `elements` draw, frontmost
/// first: the pill's rims, the text and its shadow. None where nothing
/// could be drawn.
pub fn text_elements(
    renderer: &mut GlesRenderer,
    assets: &Assets,
    elements: &[OutputElement],
    view: View,
    ids: &CardIds,
    (origin, scale): (Point<i32, Logical>, Scale<f64>),
    (look, glass): (&Look, bool),
) -> Option<Vec<OutputElement>> {
    let local =
        |rect: Rectangle<f64, Logical>| Rectangle::new(rect.loc - origin.to_f64(), rect.size);
    let around = local(view.source).to_physical(scale).to_i32_round();
    let texture = pixels_around(renderer, elements, around, scale)
        .inspect_err(|error| tracing::warn!("no loupe over the text: {error}"))
        .ok()?;
    let pill = local(view.pill);
    let radius = pill.size.h / 2.0;
    let radii = Radii::all(radius);
    let inner = TextureRenderElement::from_static_texture(
        Id::new(),
        renderer.context_id(),
        pill.loc.to_physical(scale),
        texture.clone(),
        1,
        Transform::Normal,
        Some(view.alpha),
        Some(whole(&texture)),
        Some(pill.size.to_i32_round()),
        None,
        Kind::Unspecified,
    );
    let mut shown = Vec::new();
    let card = CardGlass::for_look(look);
    let rims: Vec<([f32; 4], [f64; 4])> = if glass {
        // All round, then moved down and up by a pixel, as glass panes have.
        card.rim
            .into_iter()
            .zip([[1.0; 4], [0.0, 1.0, 0.0, -1.0], [0.0, -1.0, 0.0, 1.0]])
            .collect()
    } else {
        vec![(card.plain_rim, [1.0; 4])]
    };
    for ((color, inset), id) in rims.into_iter().zip(&ids.rims) {
        shown.push(OutputElement::Shape(
            RoundedRect::new(id.clone(), &assets.shaders, pill, color, radii, view.alpha)
                .hollowed(inset),
        ));
    }
    shown.push(OutputElement::Card(RoundedTexture::new(
        inner,
        texture,
        &assets.shaders,
        pill.to_physical(scale),
        radii.scaled(scale.x),
    )));
    shown.extend(
        assets
            .shadows
            .elements(
                renderer,
                &ids.shadow,
                Cast::Card {
                    radius: radius.round() as i32,
                },
                view.pill,
                1.0,
                (origin, scale),
                view.alpha,
            )
            .into_iter()
            .map(OutputElement::Texture),
    );
    Some(shown)
}

fn pixels_around(
    renderer: &mut GlesRenderer,
    elements: &[OutputElement],
    around: Rectangle<i32, Physical>,
    scale: Scale<f64>,
) -> Result<GlesTexture, GlesError> {
    let offset = Point::from((-around.loc.x, -around.loc.y));
    let shown: Vec<_> = elements
        .iter()
        .filter(|element| element.kind() != Kind::Cursor)
        .map(|element| RelocateRenderElement::from_element(element, offset, Relocate::Relative))
        .collect();
    let mut texture: GlesTexture =
        renderer.create_buffer(Fourcc::Abgr8888, (around.size.w, around.size.h).into())?;
    let mut target = renderer.bind(&mut texture)?;
    OutputDamageTracker::new(around.size, scale, Transform::Normal)
        .render_output(renderer, &mut target, 0, &shown, Color32F::BLACK)
        .map_err(|error| match error {
            smithay::backend::renderer::damage::Error::Rendering(error) => error,
            smithay::backend::renderer::damage::Error::OutputNoMode(_) => GlesError::UnknownSize,
        })?;
    drop(target);
    Ok(texture)
}

#[derive(Debug, Clone)]
pub struct LoupeElement {
    id: Id,
    program: GlesTexProgram,
    texture: GlesTexture,
    geometry: Rectangle<i32, Physical>,
    radius: f64,
}

impl Element for LoupeElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        CommitCounter::default()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(self.texture.size().to_f64())
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry
    }

    fn damage_since(
        &self,
        _scale: Scale<f64>,
        _commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        DamageSet::from_slice(&[Rectangle::from_size(self.geometry.size)])
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for LoupeElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let size = self.geometry.size.to_f64();
        frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            &[],
            Transform::Normal,
            1.0,
            Some(&self.program),
            &[
                Uniform::new("texels", (TEXELS as f32, TEXELS as f32)),
                Uniform::new("size", (size.w as f32, size.h as f32)),
                Uniform::new("radius", self.radius as f32),
            ],
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
