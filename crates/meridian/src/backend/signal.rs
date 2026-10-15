//! What a display is sent for HDR: what its EDID says it takes, the
//! connector's `Colorspace` and `HDR_OUTPUT_METADATA` that switch it to HDR10,
//! and the CRTC's LUT that turns what is drawn, gamma 2.2 from the display's
//! black to its peak, into the PQ signal, night light and all.

use libdisplay_info::info::Info;
use meridian_kms::{Connector, Crtc, Device};

use crate::color::pq_encoded;

/// A display's HDR as its EDID tells it, in cd/m².
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HdrInfo {
    pub peak: f64,
    /// Whether the EDID reports the peak (false when assumed).
    pub peak_said: bool,
    pub frame_average: f64,
    pub black: f64,
    primaries: Option<[(f64, f64); 4]>,
}

/// A peak for a display that takes PQ but says no peak, as most HDR
/// monitors sold reach at least.
const UNSAID_PEAK: f64 = 400.0;

/// What the EDID a connector's display sent says, if it sent one.
pub fn display_info(device: &Device, connector: &Connector) -> Option<Info> {
    Info::parse_edid(&device.edid(connector)?).ok()
}

/// Its HDR, where the EDID lists the PQ curve and the connector can be
/// switched to BT.2020 with HDR metadata.
pub fn hdr_info(info: &Info, connector: &Connector) -> Option<HdrInfo> {
    let hdr = info.hdr_static_metadata();
    if !hdr.pq {
        return None;
    }
    connector.props.get("HDR_OUTPUT_METADATA")?;
    connector
        .props
        .get("Colorspace")?
        .enum_value("BT2020_RGB")?;
    let said = |value: f32| (value > 0.0).then_some(f64::from(value));
    let said_peak = said(hdr.desired_content_max_luminance);
    let peak = said_peak.unwrap_or(UNSAID_PEAK);
    let colors = info.default_color_primaries();
    let primaries = colors.has_primaries.then(|| {
        let [red, green, blue] = colors.primary.map(|xy| (f64::from(xy.x), f64::from(xy.y)));
        let white = (
            f64::from(colors.default_white.x),
            f64::from(colors.default_white.y),
        );
        [red, green, blue, white]
    });
    Some(HdrInfo {
        peak,
        peak_said: said_peak.is_some(),
        frame_average: said(hdr.desired_content_max_frame_avg_luminance).unwrap_or(peak),
        black: said(hdr.desired_content_min_luminance).unwrap_or(0.0),
        primaries,
    })
}

/// Whether the connector was signaled as HDR10 when read, as whoever had
/// it last may have left it.
pub fn signalled(connector: &Connector) -> bool {
    let Some(colorspace) = connector.props.get("Colorspace") else {
        return false;
    };
    colorspace.enum_value("BT2020_RGB") == Some(colorspace.value)
        && connector
            .props
            .value("HDR_OUTPUT_METADATA")
            .is_some_and(|blob| blob != 0)
}

/// The `Colorspace` that signals HDR10, or SDR.
pub fn colorspace(connector: &Connector, hdr: bool) -> Option<u64> {
    connector
        .props
        .get("Colorspace")?
        .enum_value(if hdr { "BT2020_RGB" } else { "Default" })
}

/// `hdr_output_metadata` of `drm_mode.h`, HDMI static metadata type 1.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputMetadata {
    metadata_type: u32,
    eotf: u8,
    descriptor: u8,
    primaries: [[u16; 2]; 3],
    white: [u16; 2],
    max_mastering: u16,
    min_mastering: u16,
    max_cll: u16,
    max_fall: u16,
}

const EOTF_PQ: u8 = 2;

/// The metadata that switches the signal to HDR10 with the levels the
/// EDID gives, whatever peak the picture is drawn up to.
pub fn metadata(info: &HdrInfo) -> OutputMetadata {
    let peak = info.peak;
    let units = |xy: (f64, f64)| [xy.0, xy.1].map(|v| (v * 50_000.0).round() as u16);
    let [red, green, blue, white] = info.primaries.unwrap_or([
        (0.708, 0.292),
        (0.170, 0.797),
        (0.131, 0.046),
        (0.3127, 0.3290),
    ]);
    let nits = |value: f64| value.round().clamp(0.0, f64::from(u16::MAX)) as u16;
    OutputMetadata {
        metadata_type: 0,
        eotf: EOTF_PQ,
        descriptor: 0,
        primaries: [units(red), units(green), units(blue)],
        white: units(white),
        max_mastering: nits(peak),
        min_mastering: (info.black * 10_000.0).round().min(f64::from(u16::MAX)) as u16,
        // A max_cll above what the display keeps up over a frame dims some
        // displays' backlight below SDR.
        max_cll: nits(info.frame_average.min(peak)),
        max_fall: nits(info.frame_average.min(peak)),
    }
}

/// The entries of a LUT the size of `crtc`'s `GAMMA_LUT` taking what is
/// drawn, gamma 2.2 from `black` to `peak` in cd/m², to the PQ signal, each
/// channel scaled by `gains` in light. A LUT of the legacy ramps' size, as
/// night light sets, would have amdgpu take the picture as sRGB before it;
/// one of the CRTC's own size is fed what is drawn as it is.
pub fn pq_lut(crtc: &Crtc, (black, peak): (f64, f64), gains: [f64; 3]) -> Option<Vec<u8>> {
    let size = usize::try_from(crtc.props.value("GAMMA_LUT_SIZE")?).ok()?;
    if size < 2 {
        return None;
    }
    let mut entries = Vec::with_capacity(size * 8);
    for index in 0..size {
        let drawn = index as f64 / (size - 1) as f64;
        let light = black + (peak - black) * drawn.powf(2.2);
        let rgb = gains.map(|gain| (pq_encoded(light * gain / 10_000.0) * 65535.0).round() as u16);
        put_entry(&mut entries, rgb);
    }
    Some(entries)
}

/// The entries of a LUT of gamma ramps, red, green and blue of a size.
pub fn ramps_lut([red, green, blue]: &[Vec<u16>; 3]) -> Vec<u8> {
    let mut entries = Vec::with_capacity(red.len() * 8);
    for ((&red, &green), &blue) in red.iter().zip(green).zip(blue) {
        put_entry(&mut entries, [red, green, blue]);
    }
    entries
}

fn put_entry(entries: &mut Vec<u8>, rgb: [u16; 3]) {
    for value in [rgb[0], rgb[1], rgb[2], 0] {
        entries.extend_from_slice(&value.to_ne_bytes());
    }
}
