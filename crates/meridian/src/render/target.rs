//! What a display is drawn in, and taking what Meridian draws in SDR into
//! it: for a display in HDR, each element's colors are converted as it is
//! drawn, so that SDR white sits at SDR brightness and nothing needs a pass
//! of its own. In SDR, nothing changes.

use crate::color::{Conversion, Description, OUTPUT};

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

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "used by the display backend, which returns with Meridian's own KMS path"
        )
    )]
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
