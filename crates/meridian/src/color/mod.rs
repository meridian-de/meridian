//! Color spaces surfaces are drawn in, and how the GPU converts between
//! them: named primaries and transfer functions, luminances, and the
//! matrices from one set of primaries to another.

pub mod management;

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
}

/// What every output shows, and what a surface that says nothing is taken
/// to be in: sRGB primaries on a display of gamma 2.2.
pub const OUTPUT: Description = Description {
    transfer: TransferFunction::Gamma22,
    primaries: SRGB,
    named: Some(NamedPrimaries::Srgb),
    luminances: Luminances::new(0.2, 80.0, 80.0),
};

/// What the shader needs to draw a surface of one description on an output
/// of another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Conversion {
    /// The source's transfer function, as the shader numbers it, and its
    /// exponent.
    pub transfer: (f32, f32),
    /// Minimum, maximum and reference white luminances of the source.
    pub source: [f32; 3],
    /// From the source's linear RGB to the output's, column by column.
    pub matrix: [f32; 9],
    /// Minimum, maximum and reference white luminances of the output.
    pub output: [f32; 3],
}

impl Conversion {
    /// None when there is nothing to convert.
    pub fn between(from: &Description, to: &Description) -> Option<Self> {
        if from == to {
            return None;
        }
        let luminances = |l: &Luminances| [l.min as f32, l.max as f32, l.reference as f32];
        Some(Self {
            transfer: from.transfer.code(),
            source: luminances(&from.luminances),
            matrix: rgb_to_rgb(&from.primaries, &to.primaries)
                .as_mat3()
                .to_cols_array(),
            output: luminances(&to.luminances),
        })
    }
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
}
