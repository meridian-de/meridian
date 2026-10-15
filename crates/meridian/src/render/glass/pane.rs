//! One shape of glass as the output draws it: the blur of what is behind,
//! cut to the shape and kept within the contrast what goes over it needs.

use std::rc::Rc;

use meridian_vulkan::Texture;
use smithay::utils::{Physical, Rectangle, Transform};

use crate::{
    glass::Contrast,
    render::OutputElement,
    renderer::programs::glass,
    scene::{Content, Draw, Element, History, Id, Input, Sampled},
};

/// A shape of glass as it is drawn on the output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    /// In the output's pixels.
    pub rect: Rectangle<f64, Physical>,
    /// Top left, top right, bottom right, bottom left. A negative one
    /// flares out past the side along the edge above or below it.
    pub radii: [f64; 4],
    pub opacity: f32,
}

impl Placed {
    /// The rectangle with the flares of its corners beside it.
    pub fn extent(&self) -> Rectangle<f64, Physical> {
        let [top_left, top_right, bottom_right, bottom_left] = self.radii;
        let left = (-top_left).max(-bottom_left).max(0.0);
        let right = (-top_right).max(-bottom_right).max(0.0);
        Rectangle::new(
            (self.rect.loc.x - left, self.rect.loc.y).into(),
            (self.rect.size.w + left + right, self.rect.size.h).into(),
        )
    }
}

/// The blur behind one shape of glass.
#[derive(Debug, Clone)]
pub struct Pane {
    pub id: Id,
    /// In light, as large as `area`.
    pub blur: Texture,
    /// The blur's changes.
    pub history: Rc<History>,
    /// Where the blur is on the output, in its pixels.
    pub area: Rectangle<i32, Physical>,
    pub shape: Placed,
    pub contrast: Contrast,
    /// From 0, frosted, to 1, as clear as glass gets.
    pub clarity: f32,
    /// SDR white in the blur's light: 1, but for a display in HDR.
    pub white: f32,
}

impl Pane {
    pub fn element(self) -> OutputElement {
        let geometry = self.shape.extent().to_i32_up();
        let origin = self.shape.rect.loc - self.area.loc.to_f64();
        let size = self.shape.rect.size;
        let params = pane_params(
            self.area.size.to_f64(),
            (origin.x, origin.y),
            (size.w, size.h),
            self.shape.radii,
            self.contrast,
            self.clarity,
            self.white,
        );
        let src = Rectangle::new(
            (
                f64::from(geometry.loc.x - self.area.loc.x),
                f64::from(geometry.loc.y - self.area.loc.y),
            )
                .into(),
            (f64::from(geometry.size.w), f64::from(geometry.size.h)).into(),
        );
        let input = Input::Texture(Sampled {
            image: self.blur,
            src,
            transform: Transform::Normal,
            content: Some(Content::of(&self.history)),
        });
        let mut element = Element::new(
            self.id,
            geometry,
            Draw::effect(&glass::SHADER, &params, input),
        );
        element.alpha = self.shape.opacity;
        element
    }
}

/// What glass.frag takes, all in the blur's pixels: its size, where the
/// shape is on it and how its corners round; how clear it is, and where SDR
/// white is in its light.
pub fn pane_params(
    blur: smithay::utils::Size<f64, Physical>,
    origin: (f64, f64),
    size: (f64, f64),
    radii: [f64; 4],
    contrast: Contrast,
    clarity: f32,
    white: f32,
) -> glass::Params {
    let contrast: f32 = match contrast {
        Contrast::None => 0.0,
        Contrast::Dark => 1.0,
        Contrast::Light => 2.0,
    };
    glass::Params {
        blur_size: [blur.w as f32, blur.h as f32],
        shape_origin: [origin.0 as f32, origin.1 as f32],
        shape_size: [size.0 as f32, size.1 as f32],
        radii: radii.map(|radius| radius as f32),
        contrast,
        clarity,
        white,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(size: f64, radius: f64, opacity: f32) -> Placed {
        Placed {
            rect: Rectangle::new((0.0, 0.0).into(), (size, size).into()),
            radii: [radius; 4],
            opacity,
        }
    }

    #[test]
    fn flared_corners_reach_out_past_the_sides_and_round_none() {
        let flared = Placed {
            rect: Rectangle::new((100.0, 0.0).into(), (400.0, 32.0).into()),
            radii: [-12.0, -12.0, 12.0, 12.0],
            opacity: 1.0,
        };
        assert_eq!(
            flared.extent(),
            Rectangle::new((88.0, 0.0).into(), (424.0, 32.0).into())
        );
        assert_eq!(
            placed(400.0, 16.0, 1.0).extent(),
            placed(400.0, 16.0, 1.0).rect
        );
    }
}
