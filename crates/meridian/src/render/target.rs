//! What a display is drawn in, and taking what Meridian draws in SDR into
//! it: for a display in HDR, each element's colors are converted as it is
//! drawn, so that SDR white sits at SDR brightness and nothing needs a pass
//! of its own. In SDR, nothing changes.

use smithay::backend::renderer::{
    element::{
        Element, Id, Kind, RenderElement, UnderlyingStorage, solid::SolidColorRenderElement,
    },
    utils::{CommitCounter, DamageSet, OpaqueRegions},
};
use smithay::utils::{
    Buffer, Physical, Point, Rectangle, Scale, Transform, user_data::UserDataMap,
};

use super::{OutputElement, rounded::Shaders};
use crate::{
    color::{Conversion, Description, OUTPUT},
    renderer::{GpuFrame, GpuRenderer, Program, RenderError, programs::rounded_texture_converted},
};

/// The color space a display is drawn in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub description: Description,
    /// From what Meridian and SDR apps draw in; none when that is the
    /// target.
    pub sdr: Option<Conversion>,
}

impl Target {
    pub const SDR: Self = Self {
        description: OUTPUT,
        sdr: None,
    };

    pub fn of(description: Description) -> Self {
        Self {
            description,
            sdr: Conversion::between(&OUTPUT, &description),
        }
    }

    /// From a surface's color space, or SDR when it says none.
    pub fn conversion(&self, from: Option<&Description>) -> Option<Conversion> {
        Conversion::between(from.unwrap_or(&OUTPUT), &self.description)
    }

    /// SDR white in linear light, as a share of what the display shows at
    /// most: 1 in SDR.
    pub fn white(&self) -> f32 {
        let luminances = self.description.luminances;
        ((luminances.reference - luminances.min) / (luminances.max - luminances.min)).min(1.0)
            as f32
    }

    /// A premultiplied SDR color, as it is drawn.
    pub fn color(&self, color: [f32; 4]) -> [f32; 4] {
        self.sdr.map_or(color, |sdr| sdr.apply(color))
    }
}

/// Converts what `elements` draw in SDR to `target`, and the surfaces in
/// `spaces`, drawn as they are, from their own color space. Windows are
/// converted as they are made, and the loupe shows what is drawn already.
pub fn convert(
    elements: Vec<OutputElement>,
    target: &Target,
    shaders: &Shaders,
    spaces: &[(Id, Conversion)],
) -> Vec<OutputElement> {
    if target.sdr.is_none() && spaces.is_empty() {
        return elements;
    }
    elements
        .into_iter()
        .map(|element| converted(element, target.sdr.as_ref(), spaces, shaders))
        .collect()
}

fn converted(
    element: OutputElement,
    sdr: Option<&Conversion>,
    spaces: &[(Id, Conversion)],
    shaders: &Shaders,
) -> OutputElement {
    let wrapped = |conversion: Conversion| (shaders.converted().clone(), conversion);
    let element = match element {
        OutputElement::Surface(inner) => {
            let own = spaces
                .iter()
                .find(|(id, _)| id == inner.id())
                .map(|&(_, conversion)| conversion);
            return match own.or(sdr.copied()) {
                Some(conversion) => {
                    OutputElement::TargetedSurface(Targeted::new(inner, wrapped(conversion)))
                }
                None => OutputElement::Surface(inner),
            };
        }
        OutputElement::Bounded(bounded) => {
            return OutputElement::Bounded(
                bounded.map(|inner| converted(inner, sdr, spaces, shaders)),
            );
        }
        other => other,
    };
    let Some(sdr) = sdr else {
        return element;
    };
    match element {
        OutputElement::Buffer(inner) => {
            OutputElement::TargetedBuffer(Targeted::new(inner, wrapped(*sdr)))
        }
        OutputElement::Texture(inner) => {
            OutputElement::TargetedTexture(Targeted::new(inner, wrapped(*sdr)))
        }
        OutputElement::Shape(mut shape) => {
            shape.recolor(|color| sdr.apply(color));
            OutputElement::Shape(shape)
        }
        OutputElement::Titlebar(mut bar) => {
            bar.recolor(|color| sdr.apply(color));
            OutputElement::Titlebar(bar)
        }
        OutputElement::Icon(mut icon) => {
            icon.recolor(|color| sdr.apply(color));
            OutputElement::Icon(icon)
        }
        OutputElement::Card(mut card) => {
            card.convert(*sdr);
            OutputElement::Card(card)
        }
        OutputElement::Lamp(mut lamp) => {
            lamp.convert(*sdr);
            OutputElement::Lamp(lamp)
        }
        OutputElement::Solid(solid) => OutputElement::Solid(SolidColorRenderElement::new(
            solid.id().clone(),
            solid.geometry(Scale::from(1.0)),
            solid.current_commit(),
            sdr.apply(solid.color().components()),
            solid.kind(),
        )),
        other => other,
    }
}

/// An element smithay draws from a texture, its colors converted from SDR
/// as it is drawn.
#[derive(Debug)]
pub struct Targeted<E> {
    inner: E,
    program: Program<rounded_texture_converted::Params>,
    conversion: Conversion,
}

impl<E> Targeted<E> {
    fn new(
        inner: E,
        (program, conversion): (Program<rounded_texture_converted::Params>, Conversion),
    ) -> Self {
        Self {
            inner,
            program,
            conversion,
        }
    }
}

impl<E: Element> Element for Targeted<E> {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.inner.location(scale)
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.inner.opaque_regions(scale)
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl<E: RenderElement<GpuRenderer>> RenderElement<GpuRenderer> for Targeted<E> {
    fn draw(
        &self,
        frame: &mut GpuFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), RenderError> {
        frame.override_program(
            &self.program,
            &super::rounded::unshaped_params(&self.conversion),
        )?;
        let drawn = self
            .inner
            .draw(frame, src, dst, damage, opaque_regions, cache);
        frame.clear_program_override();
        drawn
    }

    fn underlying_storage(&self, _renderer: &mut GpuRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
