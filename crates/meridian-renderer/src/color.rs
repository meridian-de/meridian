//! Color spaces surfaces are drawn in, and how the GPU converts between
//! them: named primaries and transfer functions, luminances, and the
//! matrices from one set of primaries to another.

use glam::{DMat3, DVec3};

/// A point in CIE 1931 xy.
pub type Chromaticity = (f64, f64);

/// Where red, green, blue and white are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Primaries {
    pub red: Chromaticity,
    pub green: Chromaticity,
    pub blue: Chromaticity,
    pub white: Chromaticity,
}

const D65: Chromaticity = (0.3127, 0.3290);

/// BT.709, which sRGB shares.
pub const SRGB: Primaries = Primaries {
    red: (0.64, 0.33),
    green: (0.30, 0.60),
    blue: (0.15, 0.06),
    white: D65,
};

/// The named primaries, as color-management-v1 numbers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedPrimaries {
    Srgb,
    PalM,
    Pal,
    Ntsc,
    GenericFilm,
    Bt2020,
    DciP3,
    DisplayP3,
    AdobeRgb,
}

impl NamedPrimaries {
    pub const ALL: [Self; 9] = [
        Self::Srgb,
        Self::PalM,
        Self::Pal,
        Self::Ntsc,
        Self::GenericFilm,
        Self::Bt2020,
        Self::DciP3,
        Self::DisplayP3,
        Self::AdobeRgb,
    ];

    pub fn primaries(self) -> Primaries {
        let c = (0.310, 0.316);
        let dci = (0.314, 0.351);
        let (red, green, blue, white) = match self {
            Self::Srgb => return SRGB,
            Self::PalM => ((0.67, 0.33), (0.21, 0.71), (0.14, 0.08), c),
            Self::Pal => ((0.64, 0.33), (0.29, 0.60), (0.15, 0.06), D65),
            Self::Ntsc => ((0.630, 0.340), (0.310, 0.595), (0.155, 0.070), D65),
            Self::GenericFilm => ((0.681, 0.319), (0.243, 0.692), (0.145, 0.049), c),
            Self::Bt2020 => ((0.708, 0.292), (0.170, 0.797), (0.131, 0.046), D65),
            Self::DciP3 => ((0.680, 0.320), (0.265, 0.690), (0.150, 0.060), dci),
            Self::DisplayP3 => ((0.680, 0.320), (0.265, 0.690), (0.150, 0.060), D65),
            Self::AdobeRgb => ((0.64, 0.33), (0.21, 0.71), (0.15, 0.06), D65),
        };
        Primaries {
            red,
            green,
            blue,
            white,
        }
    }
}

/// How pixel values turn into light.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TransferFunction {
    Bt1886,
    Gamma22,
    Gamma28,
    ExtLinear,
    /// The piecewise sRGB curve.
    Srgb,
    St2084Pq,
    CompoundPower24,
    /// A pure power, its exponent from 1 to 10.
    Power(f64),
}

impl TransferFunction {
    /// The primary color volume's minimum and maximum, and reference white,
    /// in cd/m², that the function implies.
    pub fn default_luminances(self) -> Luminances {
        match self {
            Self::Bt1886 => Luminances::new(0.01, 100.0, 100.0),
            Self::St2084Pq => Luminances::new(0.005, 10_000.0, 203.0),
            _ => Luminances::new(0.2, 80.0, 80.0),
        }
    }

    /// The number the shader knows the function by, and its exponent where it
    /// has one.
    pub fn code(self) -> (f32, f32) {
        match self {
            Self::Bt1886 => (1.0, 2.4),
            Self::Gamma22 => (2.0, 2.2),
            Self::Gamma28 => (3.0, 2.8),
            Self::ExtLinear => (5.0, 1.0),
            Self::Srgb => (9.0, 2.4),
            Self::St2084Pq => (11.0, 1.0),
            Self::CompoundPower24 => (14.0, 2.4),
            Self::Power(exponent) => (100.0, exponent as f32),
        }
    }
}

/// In cd/m².
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Luminances {
    pub min: f64,
    pub max: f64,
    pub reference: f64,
}

impl Luminances {
    pub const fn new(min: f64, max: f64, reference: f64) -> Self {
        Self {
            min,
            max,
            reference,
        }
    }
}

/// What a surface's pixel values mean.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Description {
    pub transfer: TransferFunction,
    pub primaries: Primaries,
    /// The named primaries, when they were named.
    pub named: Option<NamedPrimaries>,
    pub luminances: Luminances,
    /// The brightest the content gets, in cd/m², where it says: its
    /// `max_cll`, else its mastering display's peak.
    pub peak: Option<f64>,
}

impl Description {
    /// What a display in HDR is drawn in: BT.2020 primaries, gamma 2.2 from
    /// its black to its peak, SDR white at `sdr_white`. The CRTC's LUT turns
    /// that into the PQ signal.
    pub fn hdr(black: f64, peak: f64, sdr_white: f64) -> Self {
        Self {
            transfer: TransferFunction::Gamma22,
            primaries: NamedPrimaries::Bt2020.primaries(),
            named: Some(NamedPrimaries::Bt2020),
            luminances: Luminances::new(black, peak, sdr_white),
            peak: None,
        }
    }
}

/// What an output in SDR shows, and what a surface that says nothing is
/// taken to be in: sRGB primaries on a display of gamma 2.2.
pub const OUTPUT: Description = Description {
    transfer: TransferFunction::Gamma22,
    primaries: SRGB,
    named: Some(NamedPrimaries::Srgb),
    luminances: Luminances::new(0.2, 80.0, 80.0),
    peak: None,
};

/// What the shader needs to draw a surface of one description on an output
/// of another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Conversion {
    /// The source's transfer function, as the shader numbers it, and its
    /// exponent.
    pub transfer: (f32, f32),
    /// Minimum, maximum and reference white luminances of the source. For
    /// PQ, whose light is absolute, the maximum is the content's peak
    /// instead, which highlights are eased from.
    pub source: [f32; 3],
    /// From the source's linear RGB to the output's, column by column.
    pub matrix: [f32; 9],
    /// Minimum, maximum and reference white luminances of the output.
    pub output: [f32; 3],
}

impl Conversion {
    /// The matrix as three columns, as shaders take it.
    pub fn to_output(self) -> [[f32; 3]; 3] {
        let [m0, m1, m2, m3, m4, m5, m6, m7, m8] = self.matrix;
        [[m0, m1, m2], [m3, m4, m5], [m6, m7, m8]]
    }

    /// None when there is nothing to convert.
    pub fn between(from: &Description, to: &Description) -> Option<Self> {
        if from == to {
            return None;
        }
        let luminances = |l: &Luminances| [l.min as f32, l.max as f32, l.reference as f32];
        let mut source = luminances(&from.luminances);
        if from.transfer == TransferFunction::St2084Pq {
            source[1] = from.peak.unwrap_or(from.luminances.max) as f32;
        }
        Some(Self {
            transfer: from.transfer.code(),
            source,
            matrix: rgb_to_rgb(&from.primaries, &to.primaries)
                .as_mat3()
                .to_cols_array(),
            output: luminances(&to.luminances),
        })
    }
}

impl Conversion {
    /// A premultiplied color converted as the shader converts it, for what
    /// is drawn as a solid color instead of sampled from a texture.
    pub fn apply(&self, color: [f32; 4]) -> [f32; 4] {
        let alpha = color[3];
        if alpha <= 0.0 {
            return color;
        }
        let [low, high, reference] = self.source.map(f64::from);
        let [out_low, out_high, out_reference] = self.output.map(f64::from);
        let encoded = DVec3::new(
            f64::from(color[0] / alpha),
            f64::from(color[1] / alpha),
            f64::from(color[2] / alpha),
        );
        let light = self.light(encoded, low, high);
        let relative = (light - DVec3::splat(low)) / (reference - low);
        let white = (out_reference - out_low) / (out_high - out_low);
        let matrix = DMat3::from_cols_array(&self.matrix.map(f64::from));
        let shown = (matrix * relative * white).max(DVec3::ZERO);
        let brightest = (high - low) / (reference - low) * white;
        let shown = eased(shown, brightest, white);
        let shown = shown.clamp(DVec3::ZERO, DVec3::ONE).powf(1.0 / 2.2) * f64::from(alpha);
        [shown.x as f32, shown.y as f32, shown.z as f32, alpha]
    }

    fn light(&self, encoded: DVec3, low: f64, high: f64) -> DVec3 {
        let (code, power) = (self.transfer.0, f64::from(self.transfer.1));
        let is = |wanted: f32| (code - wanted).abs() < 0.5;
        let each = |f: &dyn Fn(f64) -> f64| DVec3::new(f(encoded.x), f(encoded.y), f(encoded.z));
        if is(11.0) {
            return each(&|e| 10_000.0 * pq(e));
        }
        if is(1.0) {
            let white = high.powf(1.0 / 2.4);
            let black = low.powf(1.0 / 2.4);
            let span = (white - black).max(1e-5);
            let lift = black / span;
            return each(&|e| span.powf(2.4) * (e + lift).max(0.0).powf(2.4));
        }
        let linear = if is(5.0) {
            encoded
        } else if is(9.0) || is(14.0) {
            each(&meridian_accent::srgb_to_linear)
        } else {
            each(&|e| e.max(0.0).powf(power))
        };
        DVec3::splat(low) + linear * (high - low)
    }
}

fn pq(encoded: f64) -> f64 {
    const M1: f64 = 0.159_301_757_812_5;
    const M2: f64 = 78.843_75;
    const C1: f64 = 0.835_937_5;
    const C2: f64 = 18.851_562_5;
    const C3: f64 = 18.6875;
    let p = encoded.clamp(0.0, 1.0).powf(1.0 / M2);
    ((p - C1).max(0.0) / (C2 - C3 * p)).powf(1.0 / M1)
}

/// Light relative to 10000 cd/m², PQ-encoded.
pub fn pq_encoded(light: f64) -> f64 {
    const M1: f64 = 0.159_301_757_812_5;
    const M2: f64 = 78.843_75;
    const C1: f64 = 0.835_937_5;
    const C2: f64 = 18.851_562_5;
    const C3: f64 = 18.6875;
    let y = light.clamp(0.0, 1.0).powf(M1);
    ((C1 + C2 * y) / (1.0 + C3 * y)).powf(M2)
}

/// Light beyond the output's peak, `shown` relative to it, eased into its
/// top: from a knee at or above where reference white sits, along an
/// extended Reinhard shoulder that leaves the knee at full slope and brings
/// the brightest the content gets to the peak, so that highlights keep
/// their steps however bright the content says it gets. Without room above
/// the knee, it is cut at the peak. Hue is kept by scaling all three.
fn eased(shown: DVec3, brightest: f64, white: f64) -> DVec3 {
    let knee = white.max(0.75);
    let top = shown.max_element();
    if brightest <= 1.0 || top <= knee {
        return shown;
    }
    let eased = if knee >= 1.0 {
        1.0
    } else {
        let span = (brightest - knee) / (1.0 - knee);
        let over = (top - knee) / (1.0 - knee);
        let shoulder = over * (1.0 + over / (span * span)) / (1.0 + over);
        knee + (1.0 - knee) * shoulder.min(1.0)
    };
    shown * (eased / top)
}

fn xyz((x, y): Chromaticity) -> DVec3 {
    DVec3::new(x / y, 1.0, (1.0 - x - y) / y)
}

fn rgb_to_xyz(primaries: &Primaries) -> DMat3 {
    let [r, g, b] = [primaries.red, primaries.green, primaries.blue].map(xyz);
    let scale = DMat3::from_cols(r, g, b).inverse() * xyz(primaries.white);
    DMat3::from_cols(r * scale.x, g * scale.y, b * scale.z)
}

fn adapt(from: Chromaticity, to: Chromaticity) -> DMat3 {
    let bradford = DMat3::from_cols_array(&[
        0.8951, -0.7502, 0.0389, 0.2664, 1.7135, -0.0685, -0.1614, 0.0367, 1.0296,
    ]);
    let (source, target) = (bradford * xyz(from), bradford * xyz(to));
    bradford.inverse() * DMat3::from_diagonal(target / source) * bradford
}

fn rgb_to_rgb(from: &Primaries, to: &Primaries) -> DMat3 {
    rgb_to_xyz(to).inverse() * adapt(from.white, to.white) * rgb_to_xyz(from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-3
    }

    fn white_stays_white(matrix: DMat3) -> bool {
        (matrix * DVec3::ONE)
            .to_array()
            .iter()
            .all(|&channel| close(channel, 1.0))
    }

    #[test]
    fn a_surface_in_the_outputs_own_space_is_left_alone() {
        assert_eq!(Conversion::between(&OUTPUT, &OUTPUT), None);
    }

    #[test]
    fn bt2020_green_is_out_of_srgb_and_white_stays_white() {
        let matrix = rgb_to_rgb(&NamedPrimaries::Bt2020.primaries(), &SRGB);
        let green = matrix * DVec3::Y;
        assert!(
            close(green.x, -0.5876) && close(green.y, 1.1329),
            "{green:?}"
        );
        assert!(white_stays_white(matrix));
    }

    #[test]
    fn a_different_white_is_adapted_to() {
        let matrix = rgb_to_rgb(&NamedPrimaries::DciP3.primaries(), &SRGB);
        assert!(white_stays_white(matrix));
    }

    #[test]
    fn matrices_reach_the_shader_column_by_column() {
        let from = Description {
            primaries: NamedPrimaries::Bt2020.primaries(),
            ..OUTPUT
        };
        let conversion = Conversion::between(&from, &OUTPUT).unwrap();
        let matrix = rgb_to_rgb(&from.primaries, &SRGB);
        assert!(close(f64::from(conversion.matrix[1]), matrix.x_axis.y));
        assert!(close(f64::from(conversion.matrix[3]), matrix.y_axis.x));
    }

    #[test]
    fn highlights_keep_their_steps_on_a_dim_hdr_display() {
        // A 427 cd/m² display, SDR white at 203, content up to 10000.
        let (peak, white) = (427.0, 203.0 / 427.0);
        let brightest = 10_000.0 / 203.0 * white;
        let shown = |nits: f64| eased(DVec3::splat(nits / peak), brightest, white).x * peak;
        let steps = [300.0, 400.0, 600.0, 1000.0, 10_000.0].map(shown);
        assert!(close(steps[0], 300.0), "{steps:?}");
        assert!(
            steps.windows(2).all(|pair| pair[1] - pair[0] > 10.0),
            "{steps:?}"
        );
        assert!(close(steps[4], peak), "{steps:?}");
    }

    #[test]
    fn without_room_above_reference_white_light_is_cut_at_the_peak() {
        let shown = eased(DVec3::new(2.0, 1.0, 0.5), 10.0, 1.0);
        assert!(close(shown.x, 1.0) && close(shown.y, 0.5), "{shown:?}");
    }

    fn pq_conversion() -> Conversion {
        let source = Description {
            transfer: TransferFunction::St2084Pq,
            primaries: NamedPrimaries::Bt2020.primaries(),
            named: Some(NamedPrimaries::Bt2020),
            luminances: TransferFunction::St2084Pq.default_luminances(),
            peak: Some(10_000.0),
        };
        Conversion::between(&source, &OUTPUT).expect("PQ conversion")
    }

    #[test]
    fn pq_clamps_out_of_range_inputs() {
        assert!(close(pq(0.0), 0.0));
        assert!(close(pq(1.0), 1.0));
        for encoded in [1.9922_f64, 2.0, 100.0] {
            let light = pq(encoded);
            assert!(
                light.is_finite() && close(light, 1.0),
                "pq({encoded}) = {light}"
            );
        }
        let conversion = pq_conversion();
        let converted = conversion.apply([1.0, 1.0, 1.0, 0.5]);
        assert!(
            converted.iter().all(|channel| channel.is_finite()),
            "non-finite converted PQ color: {converted:?}"
        );
        assert!(close(f64::from(converted[0]), 0.5), "{converted:?}");
    }

    fn read_fp16_4x4(
        renderer: &mut meridian_vulkan::Renderer,
        texture: &meridian_vulkan::Texture,
    ) -> Vec<[f32; 4]> {
        renderer
            .read_halves(
                texture,
                meridian_vulkan::Region {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                },
            )
            .expect("readback")
            .halves()
            .expect("half floats")
    }

    #[test]
    fn pq_shader_clamps_out_of_range_fp16_texels() {
        use drm_fourcc::DrmFourcc;
        use glam::Mat3;
        use meridian_vulkan::Standard;

        use crate::gpu::programs::rounded_texture_converted;

        let mut gpu = crate::gpu::testing::Gpu::any().expect("a GPU");
        let source_tex = crate::gpu::texture_of(
            &mut gpu.renderer,
            "pq-source",
            DrmFourcc::Abgr16161616f,
            (4, 4),
        )
        .expect("FP16 source texture");
        let target_tex = crate::gpu::texture_of(
            &mut gpu.renderer,
            "pq-target",
            DrmFourcc::Abgr16161616f,
            (4, 4),
        )
        .expect("FP16 target texture");

        let to_clip = [[0.5, 0.0], [0.0, 0.5], [-1.0, -1.0]];
        let rects = [[0.0, 0.0, 4.0, 4.0]];
        let mut fill = gpu.renderer.frame(&source_tex, (4, 4)).expect("fill frame");
        fill.solid(to_clip, &rects, [1.0, 1.0, 1.0, 0.5], false);
        fill.finish().expect("fill finish");

        let conversion = pq_conversion();
        let params = rounded_texture_converted::Params {
            to_shape: Mat3::IDENTITY.to_cols_array_2d(),
            shape_size: [-1.0, -1.0],
            radii: [0.0; 4],
            fade: [0.0; 4],
            tf: conversion.transfer.0,
            tf_power: conversion.transfer.1,
            source_lum: conversion.source,
            output_lum: conversion.output,
            to_output: conversion.to_output(),
        };
        let standard = Standard {
            matrix: to_clip,
            tex_matrix: [[0.25, 0.0], [0.0, 0.25], [0.0, 0.0]],
            alpha: 1.0,
            ..Standard::default()
        };
        let mut draw = gpu.renderer.frame(&target_tex, (4, 4)).expect("draw frame");
        draw.effect(
            &rounded_texture_converted::SHADER,
            &params,
            Some(&source_tex),
            standard,
            &rects,
            false,
        )
        .expect("PQ draw");
        draw.finish().expect("draw finish");

        for pixel in read_fp16_4x4(&mut gpu.renderer, &target_tex) {
            assert!(
                pixel.iter().all(|channel| channel.is_finite()),
                "non-finite PQ shader pixel: {pixel:?}"
            );
            assert!(
                (pixel[0] - 0.5).abs() < 0.02,
                "expected clamped white at half alpha, got {pixel:?}"
            );
        }
    }

    #[test]
    fn colr_sector_center_produces_finite_color() {
        use drm_fourcc::DrmFourcc;
        use meridian_vulkan::Standard;

        use crate::gpu::programs::colr_fill;

        let mut gpu = crate::gpu::testing::Gpu::any().expect("a GPU");
        let clips = crate::gpu::texture(&mut gpu.renderer, "sector-clips", (4, 4)).expect("clips");
        let target = crate::gpu::texture_of(
            &mut gpu.renderer,
            "sector-target",
            DrmFourcc::Abgr16161616f,
            (4, 4),
        )
        .expect("FP16 target");

        let mut colors = [[0.0; 4]; 32];
        colors[0] = [1.0, 0.0, 0.0, 1.0];
        colors[1] = [0.0, 0.0, 1.0, 1.0];
        let mut offsets = [[0.0; 4]; 8];
        offsets[0] = [0.0, 1.0, 0.0, 0.0];
        let params = colr_fill::Params {
            area: [4.0, 4.0],
            origin: [0.0, 0.0],
            clipped: [4.0, 4.0],
            clip_count: 0.0,
            kind: 3.0,
            extend: 0.0,
            across: [1.0, 0.0, 0.0, 0.0],
            down: [0.0, 1.0, 0.0, 0.0],
            geometry: [2.5, 2.5, 0.0, 360.0],
            stop_count: 2.0,
            offsets,
            colors,
            ..colr_fill::Params::default()
        };
        let standard = Standard {
            matrix: [[0.5, 0.0], [0.0, 0.5], [-1.0, -1.0]],
            tex_matrix: [[0.25, 0.0], [0.0, 0.25], [0.0, 0.0]],
            alpha: 1.0,
            ..Standard::default()
        };
        let mut draw = gpu.renderer.frame(&target, (4, 4)).expect("draw frame");
        draw.effect(
            &colr_fill::SHADER,
            &params,
            Some(&clips),
            standard,
            &[[0.0, 0.0, 4.0, 4.0]],
            false,
        )
        .expect("colr_fill draw");
        draw.finish().expect("draw finish");

        let pixels = read_fp16_4x4(&mut gpu.renderer, &target);
        let center = pixels[2 * 4 + 2];
        assert!(
            center.iter().all(|channel| channel.is_finite()),
            "non-finite sector center pixel: {center:?}"
        );
        assert!(
            (center[0] - 1.0).abs() < 0.02 && (center[3] - 1.0).abs() < 0.02,
            "unexpected sector center pixel: {center:?}"
        );
    }
}
