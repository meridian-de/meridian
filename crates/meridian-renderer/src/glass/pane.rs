//! One shape of glass as the output draws it: the blur of what is behind,
//! cut to the shape and kept within the contrast what goes over it needs.

use std::rc::Rc;

use meridian_vulkan::Texture;

use crate::{
    OutputElement,
    geometry::{Logical, Physical, Rectangle, Transform},
    gpu::programs::{glass, glass_inside},
    scene::{Content, Draw, Element, History, Id, Input, Sampled},
};

/// What shows through glass is kept within reach of what goes over it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Contrast {
    #[default]
    None,
    /// Light content goes over it: what shows through is kept dark enough.
    Dark,
    /// Dark content goes over it: what shows through is kept light enough.
    Light,
}

impl Contrast {
    /// What keeps a blur drawn with no contrast within the bounds glass
    /// keeps, over any backdrop: black or white, premultiplied, laid over
    /// it. Dark glass shows white at most 0.4 as bright, light
    /// glass black at least 0.6 (glass.frag's `BRIGHTEST_UNDER_DARK` and
    /// `DARKEST_UNDER_LIGHT`, encoded), which a veil of 0.6 keeps however
    /// light or dark what is behind; heavier than glass over most
    /// backdrops, which measures what it darkens or lightens.
    pub fn veil(self) -> Option<[f32; 4]> {
        match self {
            Self::None => None,
            Self::Dark => Some([0.0, 0.0, 0.0, 0.6]),
            Self::Light => Some([0.6, 0.6, 0.6, 0.6]),
        }
    }
}

/// Which way the edge of glass bends what is behind into view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Bend {
    /// The edge folds what lies further in along the squircle bevel.
    #[default]
    Inward,
    /// The edge shows what lies just outside it, compressed monotonically
    /// into the band along it.
    Outward,
}

impl Bend {
    /// Outward where `outward` is, inward otherwise.
    pub fn outward_if(outward: bool) -> Self {
        if outward { Self::Outward } else { Self::Inward }
    }
}

/// How glass shows what is behind it, as the desktop's settings have it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Optics {
    /// From 0, frosted, to 1, as clear as glass gets.
    pub clarity: f64,
    /// From 0, straight through, to 1, how far its edges bend what is
    /// behind, as [`Placed::bevel`] has it.
    pub refraction: f64,
    pub bend: Bend,
}

impl Default for Optics {
    fn default() -> Self {
        Self {
            clarity: 0.5,
            refraction: 0.5,
            bend: Bend::Inward,
        }
    }
}

/// A rounded rectangle of glass, in the surface's coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub rect: Rectangle<i32, Logical>,
    /// Top left, top right, bottom right, bottom left. A negative one
    /// flares out along the edge the glass hangs from, as
    /// [`Placed::radii`] has it.
    pub radii: [i32; 4],
    /// Below 1, what is behind shows through the blur too.
    pub opacity: f32,
}

/// A shape of glass as it is drawn on the output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    /// In the output's pixels.
    pub rect: Rectangle<f64, Physical>,
    /// Top left, top right, bottom right, bottom left. A negative one
    /// flares out along the edge the glass hangs from: past the side,
    /// along the edge above or below, or, where both corners at its left
    /// or right flare, past the top or bottom, along the edge beside it.
    pub radii: [f64; 4],
    pub opacity: f32,
    /// How far up from its bottom edge it fades out, in the output's
    /// pixels.
    pub fade: f64,
    /// The output's pixels a logical pixel of the shape spans.
    pub scale: f64,
    /// Top, right, bottom, left: the sides at the edge of the display,
    /// which run on past it.
    pub at_edge: [bool; 4],
}

impl Placed {
    /// Whether its flares go past its top and bottom, along an edge at its
    /// left or right: both corners at one of those sides flare.
    pub fn upright(&self) -> bool {
        let [top_left, top_right, bottom_right, bottom_left] = self.radii;
        (top_left < 0.0 && bottom_left < 0.0) || (top_right < 0.0 && bottom_right < 0.0)
    }

    /// Top, right, bottom, left: the sides that run on into what is beside
    /// them and bend nothing. Those at the edge of the display, those a
    /// flare at either end goes past or along, and the bottom where it
    /// fades out.
    pub fn runs_on(&self) -> [bool; 4] {
        let [top_left, top_right, bottom_right, bottom_left] =
            self.radii.map(|radius| radius < 0.0);
        let [top, right, bottom, left] = self.at_edge;
        [
            top || top_left || top_right,
            right || top_right || bottom_right,
            bottom || bottom_left || bottom_right || self.fade > 0.0,
            left || top_left || bottom_left,
        ]
    }

    /// The rectangle with the flares of its corners beside it.
    pub fn extent(&self) -> Rectangle<f64, Physical> {
        let [top_left, top_right, bottom_right, bottom_left] =
            self.radii.map(|radius| (-radius).max(0.0));
        let rect = self.rect;
        if self.upright() {
            let above = top_left.max(top_right);
            let below = bottom_left.max(bottom_right);
            return Rectangle::new(
                (rect.loc.x, rect.loc.y - above).into(),
                (rect.size.w, rect.size.h + above + below).into(),
            );
        }
        let left = top_left.max(bottom_left);
        let right = top_right.max(bottom_right);
        Rectangle::new(
            (rect.loc.x - left, rect.loc.y).into(),
            (rect.size.w + left + right, rect.size.h).into(),
        )
    }

    /// How deep the band along its edge that bends what is behind is, and
    /// how far from where it is what its outermost pixel shows lies, in the
    /// output's pixels, as far as the refraction has it of the most.
    ///
    /// Bent inward, a quarter of its shorter side from 4 to 20 logical
    /// pixels deep, and up to `min(0.8 * shorter, 80)` logical pixels in at
    /// full refraction (Snell fold along the squircle bevel). Bent outward,
    /// a quarter of its shorter side from 4 to 18 logical pixels deep, and
    /// at most 1.8 times that past the edge, compressing what crosses the
    /// edge monotonically into the band.
    pub fn bevel(&self, refraction: f32, bend: Bend) -> (f64, f64) {
        let shorter = self.rect.size.w.min(self.rect.size.h);
        let scale = self.scale.max(f64::EPSILON);
        let logical = shorter / scale;
        let amount = f64::from(refraction.clamp(0.0, 1.0));
        let (bezel, reach) = match bend {
            Bend::Inward => {
                let bezel = ((logical * 0.25).clamp(4.0, 20.0) * scale).min(shorter * 0.5);
                let reach = (logical * 0.8).min(80.0) * scale * amount;
                (bezel, reach)
            }
            Bend::Outward => {
                let bezel = ((logical * 0.25).clamp(4.0, 18.0) * scale).min(shorter * 0.5);
                let reach = bezel * 1.8 * amount;
                (bezel, reach)
            }
        };
        (bezel.max(0.0), reach.max(0.0))
    }

    /// How far from where it is what its bent edge shows can lie, dispersion
    /// included, in the output's pixels.
    pub fn bend_reach(&self, refraction: f32, bend: Bend) -> i32 {
        let (_, bend) = self.bevel(refraction, bend);
        if bend > 0.0 {
            (bend * 1.05).ceil() as i32 + 1
        } else {
            0
        }
    }

    fn inside(
        &self,
        refraction: f32,
        bend: Bend,
        rimmed: bool,
    ) -> Option<Rectangle<i32, Physical>> {
        let (bezel, bend) = self.bevel(refraction, bend);
        let rim = if rimmed {
            3.0 * self.scale.max(1.0)
        } else {
            0.0
        };
        let inset = if bend > 0.0 { bezel.max(rim) } else { rim };
        let [top_on, right_on, bottom_on, left_on] = self.runs_on();
        let depth = |runs_on: bool| if runs_on { 0.0 } else { inset };
        let [top_left, top_right, bottom_right, bottom_left] =
            self.radii.map(|radius| radius.max(0.0));
        let rect = self.rect;
        let left = (rect.loc.x + top_left.max(bottom_left).max(depth(left_on)) + 1.0).ceil();
        let top = (rect.loc.y + top_left.max(top_right).max(depth(top_on)) + 1.0).ceil();
        let right =
            (rect.loc.x + rect.size.w - top_right.max(bottom_right).max(depth(right_on)) - 1.0)
                .floor();
        let bottom = (rect.loc.y + rect.size.h
            - (bottom_left.max(bottom_right).max(depth(bottom_on)) + 1.0).max(self.fade))
        .floor();
        (right > left && bottom > top).then(|| {
            Rectangle::new(
                (left as i32, top as i32).into(),
                ((right - left) as i32, (bottom - top) as i32).into(),
            )
        })
    }
}

/// The blur behind one shape of glass.
#[derive(Debug, Clone)]
pub struct Pane {
    pub id: Id,
    /// Its inside's, drawn on its own clear of the corners.
    pub inside_id: Id,
    /// In light, over `area`: as large, or smaller and sampled up.
    pub blur: Texture,
    /// The blur's changes.
    pub history: Rc<History>,
    /// Where the blur is on the output, in its pixels.
    pub area: Rectangle<i32, Physical>,
    pub shape: Placed,
    pub contrast: Contrast,
    /// From 0, frosted, to 1, as clear as glass gets.
    pub clarity: f32,
    /// From 0, straight through, to 1, how far its edge bends what is
    /// behind.
    pub refraction: f32,
    pub bend: Bend,
    /// SDR white in the blur's light: 1, but for a display in HDR.
    pub white: f32,
    /// Whether the perimeter draws the optical glass rim and edge light spill.
    pub rimmed: bool,
    /// The unblurred backdrop over `area`, when the pane is translucent on
    /// an opaque display target: placed opaque directly under `inside` so
    /// elements behind the fading glass are culled instead of redrawn.
    pub behind: Option<(Id, Texture, Rc<History>)>,
}

impl Pane {
    /// Its edges and corners, and apart from them its inside, cheaper to
    /// draw.
    pub fn elements(self) -> Vec<OutputElement> {
        let geometry = self.shape.extent().to_i32_up();
        let origin = self.shape.rect.loc - self.area.loc.to_f64();
        let size = self.shape.rect.size;
        let (bezel, bend) = self.shape.bevel(self.refraction, self.bend);
        let params = glass::Params {
            bezel: bezel as f32,
            bend: bend as f32,
            runs_on: self
                .shape
                .runs_on()
                .map(|runs_on| if runs_on { 1.0 } else { 0.0 }),
            upright: if self.shape.upright() { 1.0 } else { 0.0 },
            bends_outward: if self.bend == Bend::Outward { 1.0 } else { 0.0 },
            scale: self.shape.scale.max(1.0) as f32,
            rimmed: if self.rimmed { 1.0 } else { 0.0 },
            ..pane_params(
                self.area.size.to_f64(),
                (origin.x, origin.y),
                (size.w, size.h),
                (self.shape.radii, self.shape.fade),
                self.contrast,
                self.clarity,
                self.white,
            )
        };
        let (width, height) = self.blur.size();
        let across = f64::from(width) / f64::from(self.area.size.w.max(1));
        let down = f64::from(height) / f64::from(self.area.size.h.max(1));
        let input = |drawn: Rectangle<i32, Physical>| {
            let src = Rectangle::new(
                (
                    f64::from(drawn.loc.x - self.area.loc.x) * across,
                    f64::from(drawn.loc.y - self.area.loc.y) * down,
                )
                    .into(),
                (
                    f64::from(drawn.size.w) * across,
                    f64::from(drawn.size.h) * down,
                )
                    .into(),
            );
            Input::Texture(Sampled {
                image: self.blur.clone(),
                src,
                transform: Transform::Normal,
                content: Some(Content::of(&self.history)),
            })
        };
        let inside = self
            .shape
            .inside(self.refraction, self.bend, self.rimmed)
            .filter(|inside| geometry.contains_rect(*inside));
        let mut rimmed = Element::new(
            self.id,
            geometry,
            Draw::effect(&glass::SHADER, &params, input(geometry)),
        );
        rimmed.alpha = self.shape.opacity;
        rimmed.hole = inside;
        // Its edge shows what lies up to the bend plus dispersion away, and
        // rimmed glass with refraction also spills light from just outside the
        // edge across the bezel: a change there changes the edge too.
        let mut reach = self.shape.bend_reach(self.refraction, self.bend);
        if self.rimmed && bend > 0.0 && bezel > 0.0 {
            reach = reach.max((bezel + 4.0 * self.shape.scale.max(1.0)).ceil() as i32 + 1);
        }
        rimmed.reach = reach;
        let inside = inside.map(|inside| {
            let mut element = Element::new(
                self.inside_id,
                inside,
                Draw::effect(&glass_inside::SHADER, &params, input(inside)),
            );
            element.alpha = self.shape.opacity;
            // What is behind is drawn on the wallpaper's color, so its
            // blur hides all under it.
            if self.shape.opacity >= 1.0 {
                element.opaque = vec![inside];
            }
            element
        });
        let sharp_behind = inside
            .as_ref()
            .filter(|_| self.shape.opacity > 0.0 && self.shape.opacity < 1.0)
            .zip(self.behind)
            .and_then(|(inside_el, behind)| sharp_behind(inside_el.geometry, self.area, behind));
        [rimmed]
            .into_iter()
            .chain(inside)
            .chain(sharp_behind)
            .collect()
    }
}

fn sharp_behind(
    inside: Rectangle<i32, Physical>,
    area: Rectangle<i32, Physical>,
    (id, texture, history): (Id, Texture, Rc<History>),
) -> Option<OutputElement> {
    let covered = inside.intersection(area)?;
    let src = Rectangle::new(
        (
            f64::from(covered.loc.x - area.loc.x),
            f64::from(covered.loc.y - area.loc.y),
        )
            .into(),
        (f64::from(covered.size.w), f64::from(covered.size.h)).into(),
    );
    let mut element = Element::new(
        id,
        covered,
        Draw::Texture(Sampled {
            image: texture,
            src,
            transform: Transform::Normal,
            content: Some(Content::of(&history)),
        }),
    );
    element.opaque = vec![covered];
    Some(element)
}

/// What glass.frag takes, all in the blur's pixels: its size, where the
/// shape is on it, how its corners round and how far up it fades out; how
/// clear it is, and where SDR white is in its light; glass that bends
/// nothing.
pub fn pane_params(
    blur: crate::geometry::Size<f64, Physical>,
    origin: (f64, f64),
    size: (f64, f64),
    (radii, fade): ([f64; 4], f64),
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
        fade: fade as f32,
        contrast,
        clarity,
        white,
        bezel: 0.0,
        bend: 0.0,
        runs_on: [0.0; 4],
        upright: 0.0,
        bends_outward: 0.0,
        scale: 1.0,
        rimmed: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use meridian_vulkan::{Region, Renderer};

    use super::*;

    fn placed(size: f64, radius: f64, opacity: f32) -> Placed {
        Placed {
            rect: Rectangle::new((0.0, 0.0).into(), (size, size).into()),
            radii: [radius; 4],
            opacity,
            fade: 0.0,
            scale: 1.0,
            at_edge: [false; 4],
        }
    }

    #[test]
    fn flared_corners_reach_out_past_the_sides_and_round_none() {
        let flared = Placed {
            rect: Rectangle::new((100.0, 0.0).into(), (400.0, 32.0).into()),
            radii: [-12.0, -12.0, 12.0, 12.0],
            opacity: 1.0,
            fade: 0.0,
            scale: 1.0,
            at_edge: [false; 4],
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

    #[test]
    fn the_inside_keeps_clear_of_the_corners_at_the_ends_of_each_side() {
        let shape = Placed {
            rect: Rectangle::new((10.5, 20.0).into(), (400.0, 300.0).into()),
            radii: [24.0, 24.0, 0.0, 0.0],
            opacity: 1.0,
            fade: 0.0,
            scale: 1.0,
            at_edge: [false; 4],
        };
        let inside = shape.inside(0.5, Bend::Inward, false).expect("an inside");
        // Rounded at the top, square below: in by the top corners at the
        // top and both sides, and by the band that bends, 20 deep, at the
        // bottom.
        assert_eq!(
            inside,
            Rectangle::new((36, 45).into(), (349, 254).into()),
            "{inside:?}"
        );
        // Bent outward, the band is 18 deep.
        assert_eq!(
            shape.inside(0.5, Bend::Outward, false),
            Some(Rectangle::new((36, 45).into(), (349, 256).into()))
        );
        let bar = Placed {
            rect: Rectangle::new((100.0, 0.0).into(), (400.0, 32.0).into()),
            radii: [-12.0, -12.0, 12.0, 12.0],
            opacity: 1.0,
            fade: 0.0,
            scale: 1.0,
            at_edge: [false; 4],
        };
        // Flared at the top, its top corners are square, and its top edge
        // runs on into what is above and bends nothing.
        assert_eq!(
            bar.inside(0.5, Bend::Outward, false),
            Some(Rectangle::new((113, 1).into(), (374, 18).into()))
        );
        let small = placed(20.0, 16.0, 1.0);
        assert_eq!(small.inside(0.5, Bend::Inward, false), None);
        // Square corners still keep the band that bends out of the inside.
        assert_eq!(
            placed(400.0, 0.0, 1.0).inside(0.5, Bend::Inward, false),
            Some(Rectangle::new((21, 21).into(), (358, 358).into()))
        );
        // Glass that bends nothing and has no rim is all inside but the blended pixel.
        assert_eq!(
            placed(400.0, 0.0, 1.0).inside(0.0, Bend::Inward, false),
            Some(Rectangle::new((1, 1).into(), (398, 398).into()))
        );
        // Rimmed glass with no refraction keeps only the 3px optical rim band out of the inside.
        assert_eq!(
            placed(400.0, 0.0, 1.0).inside(0.0, Bend::Inward, true),
            Some(Rectangle::new((4, 4).into(), (392, 392).into()))
        );
        let scaled = Placed {
            scale: 2.0,
            ..placed(400.0, 0.0, 1.0)
        };
        assert_eq!(
            scaled.inside(0.0, Bend::Inward, true),
            Some(Rectangle::new((7, 7).into(), (386, 386).into()))
        );
    }

    fn assert_bevel(shape: &Placed, refraction: f32, bend: Bend, expected: (f64, f64)) {
        let bevel = shape.bevel(refraction, bend);
        assert!(
            (bevel.0 - expected.0).abs() < 1e-9 && (bevel.1 - expected.1).abs() < 1e-9,
            "{bevel:?} at {refraction} {bend:?}, not {expected:?}"
        );
    }

    #[test]
    fn the_band_that_bends_inward_scales_with_the_shape_up_to_its_limit() {
        let pill = Placed {
            rect: Rectangle::new((0.0, 0.0).into(), (200.0, 36.0).into()),
            radii: [18.0; 4],
            opacity: 1.0,
            fade: 0.0,
            scale: 1.0,
            at_edge: [false; 4],
        };
        assert_bevel(&pill, 1.0, Bend::Inward, (9.0, 36.0 * 0.8));
        assert_bevel(&pill, 0.5, Bend::Inward, (9.0, 36.0 * 0.4));
        let card = placed(400.0, 16.0, 1.0);
        assert_bevel(&card, 1.0, Bend::Inward, (20.0, 80.0));
        assert_bevel(&card, 0.5, Bend::Inward, (20.0, 40.0));
        assert_bevel(&card, 0.0, Bend::Inward, (20.0, 0.0));
    }

    #[test]
    fn the_band_that_bends_outward_grows_with_the_glass_and_the_scale_up_to_a_limit() {
        let pill = Placed {
            rect: Rectangle::new((0.0, 0.0).into(), (200.0, 36.0).into()),
            radii: [18.0; 4],
            opacity: 1.0,
            fade: 0.0,
            scale: 1.0,
            at_edge: [false; 4],
        };
        assert_bevel(&pill, 1.0, Bend::Outward, (9.0, 9.0 * 1.8));
        assert_bevel(&pill, 0.5, Bend::Outward, (9.0, 9.0 * 0.9));
        assert_bevel(&pill, 0.25, Bend::Outward, (9.0, 9.0 * 0.45));
        let doubled = Placed {
            rect: Rectangle::new((0.0, 0.0).into(), (400.0, 72.0).into()),
            scale: 2.0,
            ..pill
        };
        assert_bevel(&doubled, 0.5, Bend::Outward, (18.0, 18.0 * 0.9));
        let card = placed(400.0, 16.0, 1.0);
        assert_bevel(&card, 1.0, Bend::Outward, (18.0, 18.0 * 1.8));
        assert_bevel(&card, 0.5, Bend::Outward, (18.0, 18.0 * 0.9));
        assert_bevel(&card, 0.0, Bend::Outward, (18.0, 0.0));
        assert!((placed(6.0, 0.0, 1.0).bevel(0.5, Bend::Outward).0 - 3.0).abs() < 1e-9);
    }

    #[test]
    fn a_side_at_the_edge_of_the_display_or_by_a_flare_bends_nothing() {
        // Hung from the top: its top runs on into the edge, and its sides
        // into the flares beside them; only its bottom bends.
        let bar = Placed {
            rect: Rectangle::new((100.0, 0.0).into(), (400.0, 32.0).into()),
            radii: [-12.0, -12.0, 12.0, 12.0],
            opacity: 1.0,
            fade: 0.0,
            scale: 1.0,
            at_edge: [true, false, false, false],
        };
        assert_eq!(bar.runs_on(), [true, true, false, true]);
        // Across all of the display, none of it bends.
        let across = Placed {
            at_edge: [true; 4],
            ..placed(400.0, 0.0, 1.0)
        };
        assert_eq!(across.runs_on(), [true; 4]);
        assert_eq!(
            across.inside(0.5, Bend::Inward, true),
            Some(Rectangle::new((1, 1).into(), (398, 398).into()))
        );
        // Fading out at its bottom, it runs on there.
        let fading = Placed {
            fade: 40.0,
            ..placed(400.0, 0.0, 1.0)
        };
        assert_eq!(fading.runs_on(), [false, false, true, false]);
    }

    #[test]
    fn flares_at_both_corners_of_a_side_go_past_the_top_and_bottom() {
        // Hung from the left edge, its flares go along it, above and below.
        let dock = Placed {
            rect: Rectangle::new((0.0, 100.0).into(), (64.0, 400.0).into()),
            radii: [-12.0, 12.0, 12.0, -12.0],
            opacity: 1.0,
            fade: 0.0,
            scale: 1.0,
            at_edge: [false, false, false, true],
        };
        assert!(dock.upright());
        assert_eq!(
            dock.extent(),
            Rectangle::new((0.0, 88.0).into(), (64.0, 424.0).into())
        );
        assert_eq!(dock.runs_on(), [true, false, true, true]);
        // Hung from the top, they go along it, to the left and right.
        let bar = Placed {
            radii: [-12.0, -12.0, 12.0, 12.0],
            ..dock
        };
        assert!(!bar.upright());
    }

    fn renderer() -> Renderer {
        let node = crate::gpu::testing::test_node().map(|path| {
            let file = File::open(path).expect("the node opens");
            rustix::fs::fstat(&file).expect("the node stats").st_rdev
        });
        crate::gpu::open(node, true).expect("a renderer")
    }

    fn through_dark_glass(renderer: &mut Renderer, light: u16) -> [u8; 4] {
        const SIZE: u32 = 8;
        let texel: Vec<u8> = [light, light, light, 0x3c00]
            .iter()
            .flat_map(|half| half.to_le_bytes())
            .collect();
        let bytes = texel.repeat((SIZE * SIZE) as usize);
        let behind = renderer
            .import_memory(
                &bytes,
                u32::from_le_bytes(*b"AB4H"),
                (SIZE, SIZE),
                SIZE as usize * 8,
                false,
            )
            .expect("the light uploads");
        let shown = crate::gpu::texture(renderer, "glass", (8, 8)).expect("a target");
        let size = f64::from(SIZE);
        let params = pane_params(
            (size, size).into(),
            (0.0, 0.0),
            (size, size),
            ([0.0; 4], 0.0),
            Contrast::Dark,
            0.0,
            0.25,
        );
        crate::scene::pass(renderer, &glass::SHADER, &params, Some(&behind), &shown)
            .expect("the glass draws");
        let region = Region {
            x: 4,
            y: 4,
            width: 1,
            height: 1,
        };
        let pixel = renderer
            .read(&shown, region)
            .and_then(|readback| readback.rgba())
            .expect("the glass reads back");
        [pixel[0], pixel[1], pixel[2], pixel[3]]
    }

    fn across_the_left_edge(renderer: &mut Renderer, bend: Bend) -> Vec<[u8; 4]> {
        const SIZE: u32 = 128;
        let bytes: Vec<u8> = (0..SIZE)
            .flat_map(|_| {
                (0..SIZE).flat_map(|x| [(x * 2) as u8, (x * 2) as u8, (x * 2) as u8, 255])
            })
            .collect();
        let behind = renderer
            .import_memory(
                &bytes,
                u32::from_le_bytes(*b"AB24"),
                (SIZE, SIZE),
                SIZE as usize * 4,
                false,
            )
            .expect("the ramp uploads");
        let shown =
            crate::gpu::texture(renderer, "glass", (SIZE.cast_signed(), SIZE.cast_signed()))
                .expect("a target");
        let size = f64::from(SIZE);
        let (bezel, reach) = placed(size, 0.0, 1.0).bevel(1.0, bend);
        let params = glass::Params {
            bezel: bezel as f32,
            bend: reach as f32,
            bends_outward: if bend == Bend::Outward { 1.0 } else { 0.0 },
            ..pane_params(
                (size, size).into(),
                (0.0, 0.0),
                (size, size),
                ([0.0; 4], 0.0),
                Contrast::None,
                0.0,
                1.0,
            )
        };
        crate::scene::pass(renderer, &glass::SHADER, &params, Some(&behind), &shown)
            .expect("the glass draws");
        let region = Region {
            x: 0,
            y: SIZE / 2,
            width: 40,
            height: 1,
        };
        let row = renderer
            .read(&shown, region)
            .and_then(|readback| readback.rgba())
            .expect("the glass reads back");
        row.chunks(4)
            .map(|pixel| [pixel[0], pixel[1], pixel[2], pixel[3]])
            .collect()
    }

    #[test]
    fn outward_stays_in_order_and_inward_folds_the_bevel() {
        let mut renderer = renderer();
        let inward = across_the_left_edge(&mut renderer, Bend::Inward);
        let outward = across_the_left_edge(&mut renderer, Bend::Outward);
        // Outward stays strictly monotonic across every color channel.
        for channel in 0..3 {
            for (at, pair) in outward.windows(2).enumerate().skip(1) {
                assert!(
                    pair[1][channel] >= pair[0][channel],
                    "Outward: channel {channel} turns back at {at}: {outward:?}"
                );
            }
        }
        // Inward Snell fold pulls bright interior pixels out to the edge,
        // so the outer edge is brighter than the inner edge of the bevel.
        assert!(inward[1][1] > inward[15][1], "{inward:?}");
        assert!(inward[1][1] > outward[1][1], "{inward:?} {outward:?}");
        assert_eq!(inward[30], outward[30]);
    }

    #[test]
    fn dark_glass_over_black_keeps_a_smoky_charcoal_floor() {
        const SIZE: u32 = 16;
        let mut renderer = renderer();
        let bytes = [0u8, 0, 0, 255].repeat((SIZE * SIZE) as usize);
        let behind = renderer
            .import_memory(
                &bytes,
                u32::from_le_bytes(*b"AB24"),
                (SIZE, SIZE),
                SIZE as usize * 4,
                false,
            )
            .expect("black uploads");
        let size = f64::from(SIZE);
        let mut sample = |clarity: f32| -> u8 {
            let shown = crate::gpu::texture(&mut renderer, "dark_floor", (16, 16)).expect("target");
            let params = pane_params(
                (size, size).into(),
                (0.0, 0.0),
                (size, size),
                ([0.0; 4], 0.0),
                Contrast::Dark,
                clarity,
                1.0,
            );
            crate::scene::pass(
                &mut renderer,
                &glass::SHADER,
                &params,
                Some(&behind),
                &shown,
            )
            .expect("draws");
            renderer
                .read(
                    &shown,
                    Region {
                        x: SIZE / 2,
                        y: SIZE / 2,
                        width: 1,
                        height: 1,
                    },
                )
                .and_then(|r| r.rgba())
                .expect("reads")[0]
        };
        let frosted = sample(0.0);
        let clear = sample(1.0);
        assert!(
            (4..=18).contains(&frosted),
            "frosted dark glass over black should stay deep obsidian: got {frosted}"
        );
        assert!(
            clear <= 8 && clear < frosted,
            "clear dark glass over black should stay deeper than frosted: got {clear} vs {frosted}"
        );
    }

    #[test]
    fn opposite_polarity_backdrops_stay_clean_smoked_and_pearly_frosted() {
        const SIZE: u32 = 16;
        let mut renderer = renderer();
        let size = f64::from(SIZE);
        let mut sample = |rgba: [u8; 4], contrast: Contrast, clarity: f32| -> [u8; 4] {
            let bytes = rgba.repeat((SIZE * SIZE) as usize);
            let behind = renderer
                .import_memory(
                    &bytes,
                    u32::from_le_bytes(*b"AB24"),
                    (SIZE, SIZE),
                    SIZE as usize * 4,
                    false,
                )
                .expect("backdrop uploads");
            let shown =
                crate::gpu::texture(&mut renderer, "cross_backdrop", (16, 16)).expect("target");
            let params = pane_params(
                (size, size).into(),
                (0.0, 0.0),
                (size, size),
                ([0.0; 4], 0.0),
                contrast,
                clarity,
                1.0,
            );
            crate::scene::pass(
                &mut renderer,
                &glass::SHADER,
                &params,
                Some(&behind),
                &shown,
            )
            .expect("draws");
            let px = renderer
                .read(
                    &shown,
                    Region {
                        x: SIZE / 2,
                        y: SIZE / 2,
                        width: 1,
                        height: 1,
                    },
                )
                .and_then(|r| r.rgba())
                .expect("reads");
            [px[0], px[1], px[2], px[3]]
        };
        // Warm cream under frosted dark glass stays smoked below the dark
        // ceiling without muddying or exceeding readable contrast.
        let warm_dark = sample([252, 236, 196, 255], Contrast::Dark, 0.0);
        assert!(
            warm_dark[0] <= 112 && warm_dark[0].abs_diff(warm_dark[2]) <= 28,
            "warm cream under dark glass should stay clean smoked: {warm_dark:?}"
        );
        // Black under light glass lifts into luminous pearl frost so dark text
        // and gray icons stay legible, relaxing as clarity rises.
        let black_light_frosted = sample([0, 0, 0, 255], Contrast::Light, 0.0);
        let black_light_clear = sample([0, 0, 0, 255], Contrast::Light, 1.0);
        assert!(
            (180..=210).contains(&black_light_frosted[0]),
            "frosted light glass over black should read luminous pearl: {black_light_frosted:?}"
        );
        assert!(
            (138..=168).contains(&black_light_clear[0])
                && black_light_clear[0] < black_light_frosted[0],
            "clear light glass over black should stay more translucent: {black_light_clear:?} vs {black_light_frosted:?}"
        );
    }

    #[test]
    fn dark_glass_shows_what_is_brighter_than_white_as_white() {
        let mut renderer = renderer();
        // SDR white, and a highlight sixteen times as bright, in halves.
        let white = through_dark_glass(&mut renderer, 0x3400);
        let highlight = through_dark_glass(&mut renderer, 0x4400);
        assert!(
            white
                .iter()
                .zip(highlight)
                .all(|(white, highlight)| white.abs_diff(highlight) <= 2),
            "a highlight shows as {highlight:?}, white as {white:?}"
        );
    }

    #[test]
    fn optical_rim_lights_the_top_darkens_the_outer_side_and_stops_on_attached_edges() {
        const SIZE: u32 = 128;
        let mut renderer = renderer();
        let bytes = [90u8, 120, 140, 255].repeat((SIZE * SIZE) as usize);
        let behind = renderer
            .import_memory(
                &bytes,
                u32::from_le_bytes(*b"AB24"),
                (SIZE, SIZE),
                SIZE as usize * 4,
                false,
            )
            .expect("backdrop uploads");
        let size = f64::from(SIZE);
        let mut draw = |runs_on: [f32; 4], contrast: Contrast| {
            let shown = crate::gpu::texture(
                &mut renderer,
                "optical_rim",
                (SIZE.cast_signed(), SIZE.cast_signed()),
            )
            .expect("target");
            let params = glass::Params {
                rimmed: 1.0,
                scale: 1.0,
                bezel: 14.0,
                bend: 0.0,
                runs_on,
                ..pane_params(
                    (size, size).into(),
                    (0.0, 0.0),
                    (size, size),
                    ([16.0; 4], 0.0),
                    contrast,
                    0.5,
                    1.0,
                )
            };
            crate::scene::pass(
                &mut renderer,
                &glass::SHADER,
                &params,
                Some(&behind),
                &shown,
            )
            .expect("draws");
            let mut at = |x: u32, y: u32| -> [u8; 4] {
                let px = renderer
                    .read(
                        &shown,
                        Region {
                            x,
                            y,
                            width: 1,
                            height: 1,
                        },
                    )
                    .and_then(|r| r.rgba())
                    .expect("reads");
                [px[0], px[1], px[2], px[3]]
            };
            (at(64, 0), at(0, 64), at(64, 64))
        };
        let (top, edge, center) = draw([0.0; 4], Contrast::Dark);
        assert!(
            top[1] > center[1] + 10 && top[1] > edge[1] + 8,
            "top rim should catch specular light: top={top:?}, edge={edge:?}, center={center:?}"
        );
        let (_, light_outer, light_center) = draw([0.0; 4], Contrast::Light);
        assert!(
            light_outer[1] < light_center[1],
            "light glass outer grazing bevel should separate cleanly: outer={light_outer:?}, center={light_center:?}"
        );
        let (attached_top, _, attached_center) = draw([1.0, 0.0, 0.0, 0.0], Contrast::Dark);
        assert!(
            attached_top[1].abs_diff(attached_center[1]) <= 2,
            "attached top edge should suppress rim: top={attached_top:?}, center={attached_center:?}"
        );
    }

    #[test]
    fn rimmed_reach_covers_edge_spill_at_low_refraction() {
        let mut renderer = renderer();
        let blur = crate::gpu::texture(&mut renderer, "reach", (200, 200)).expect("texture");
        let shape = placed(200.0, 16.0, 1.0);
        let elements = Pane {
            id: Id::new(),
            inside_id: Id::new(),
            blur,
            history: Rc::new(History::default()),
            area: Rectangle::from_size((200, 200).into()),
            shape,
            contrast: Contrast::Dark,
            clarity: 0.5,
            refraction: 0.05,
            bend: Bend::Inward,
            white: 1.0,
            rimmed: true,
            behind: None,
        }
        .elements();
        assert!(
            elements[0].reach >= 25,
            "expected reach to cover bezel + 4px spill, got {}",
            elements[0].reach
        );
    }
}
