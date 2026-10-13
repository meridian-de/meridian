//! What a display is sent for HDR: what its EDID says it takes, the
//! connector's `Colorspace` and `HDR_OUTPUT_METADATA` that switch it to HDR10,
//! and the CRTC's LUT that turns what is drawn, gamma 2.2 from the display's
//! black to its peak, into the PQ signal, night light and all.

use std::{io, os::fd::AsFd};

use smithay::{
    backend::drm::DrmDevice,
    reexports::drm::control::{
        AtomicCommitFlags, Device as _, ResourceHandle, atomic::AtomicModeReq, connector, crtc,
        property,
    },
};
use smithay_drm_extras::display_info;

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

/// Its HDR, where the EDID lists the PQ curve and the connector can be
/// switched to BT.2020 with HDR metadata.
pub fn hdr_info(device: &DrmDevice, connector: connector::Handle) -> Option<HdrInfo> {
    let info = display_info::for_connector(device, connector)?;
    let hdr = info.hdr_static_metadata();
    if !hdr.pq {
        return None;
    }
    find(device, connector, "HDR_OUTPUT_METADATA")?;
    let (_, colorspace, _) = find(device, connector, "Colorspace")?;
    enum_value(&colorspace, "BT2020_RGB")?;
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

/// Whether the connector is signaled as HDR10 now, as whoever had it last
/// may have left it.
pub fn signalled(device: &DrmDevice, connector: connector::Handle) -> bool {
    let Some((_, colorspace, now)) = find(device, connector, "Colorspace") else {
        return false;
    };
    enum_value(&colorspace, "BT2020_RGB") == Some(now)
        && find(device, connector, "HDR_OUTPUT_METADATA").is_some_and(|(_, _, blob)| blob != 0)
}

#[repr(C)]
struct OutputMetadata {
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

/// Switches the signal to HDR10 with the levels the EDID gives, whatever
/// peak the picture is drawn up to, or back to SDR. A modeset; nothing is
/// committed when the connector already is so.
pub fn signal(
    device: &DrmDevice,
    connector: connector::Handle,
    hdr: Option<&HdrInfo>,
) -> io::Result<()> {
    let missing = || io::Error::other("the connector has no HDR properties");
    let (colorspace, colorspace_info, colorspace_now) =
        find(device, connector, "Colorspace").ok_or_else(missing)?;
    let (metadata, _, metadata_now) =
        find(device, connector, "HDR_OUTPUT_METADATA").ok_or_else(missing)?;
    let wanted = enum_value(
        &colorspace_info,
        if hdr.is_some() {
            "BT2020_RGB"
        } else {
            "Default"
        },
    )
    .ok_or_else(missing)?;
    let blob = match hdr {
        Some(info) => {
            let peak = info.peak;
            let units = |xy: (f64, f64)| [xy.0, xy.1].map(|v| (v * 50_000.0).round() as u16);
            let [red, green, blue, white] = info.primaries.unwrap_or([
                (0.708, 0.292),
                (0.170, 0.797),
                (0.131, 0.046),
                (0.3127, 0.3290),
            ]);
            let nits = |value: f64| value.round().clamp(0.0, f64::from(u16::MAX)) as u16;
            let blob = device.create_property_blob(&OutputMetadata {
                metadata_type: 0,
                eotf: EOTF_PQ,
                descriptor: 0,
                primaries: [units(red), units(green), units(blue)],
                white: units(white),
                max_mastering: nits(peak),
                min_mastering: (info.black * 10_000.0).round().min(f64::from(u16::MAX)) as u16,
                // A max_cll above what the display keeps up over a frame
                // dims some displays' backlight below SDR.
                max_cll: nits(info.frame_average.min(peak)),
                max_fall: nits(info.frame_average.min(peak)),
            })?;
            Some(blob)
        }
        None => None,
    };
    let blob_id = |blob: Option<property::Value<'_>>| match blob {
        Some(property::Value::Blob(id)) => id,
        _ => 0,
    };
    let contents = |id: u64| {
        (id != 0)
            .then(|| device.get_property_blob(id).ok())
            .flatten()
    };
    let unchanged = colorspace_now == wanted && contents(blob_id(blob)) == contents(metadata_now);
    if unchanged {
        if let Some(property::Value::Blob(id)) = blob {
            let _ = device.destroy_property_blob(id);
        }
        return Ok(());
    }
    let mut request = AtomicModeReq::new();
    request.add_raw_property(connector.into(), colorspace, wanted);
    match blob {
        Some(blob) => request.add_property(connector, metadata, blob),
        None => request.add_raw_property(connector.into(), metadata, 0),
    }
    let committed = device.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, request);
    // The CRTC keeps its own reference.
    if let Some(property::Value::Blob(id)) = blob {
        let _ = device.destroy_property_blob(id);
    }
    committed
}

/// Shows `crtc` through a LUT taking what is drawn, gamma 2.2 from `black`
/// to `peak` in cd/m², to the PQ signal, each channel scaled by `gains` in
/// light. A legacy gamma ramp, as night light sets, would have amdgpu take
/// the picture as sRGB before it; an atomic LUT of the CRTC's own size is
/// fed what is drawn as it is.
pub fn pq_lut(
    device: &DrmDevice,
    crtc: crtc::Handle,
    (black, peak): (f64, f64),
    gains: [f64; 3],
) -> io::Result<()> {
    let missing = || io::Error::other("the CRTC has no GAMMA_LUT");
    let (lut, _, _) = find(device, crtc, "GAMMA_LUT").ok_or_else(missing)?;
    let (_, size_info, size) = find(device, crtc, "GAMMA_LUT_SIZE").ok_or_else(missing)?;
    let size = match size_info.value_type().convert_value(size) {
        property::Value::UnsignedRange(size) => size as usize,
        _ => return Err(missing()),
    };
    if size < 2 {
        return Err(missing());
    }
    let mut entries = Vec::with_capacity(size * 8);
    for index in 0..size {
        let drawn = index as f64 / (size - 1) as f64;
        let light = black + (peak - black) * drawn.powf(2.2);
        let [red, green, blue] =
            gains.map(|gain| (pq_encoded(light * gain / 10_000.0) * 65535.0).round() as u16);
        for value in [red, green, blue, 0] {
            entries.extend_from_slice(&value.to_ne_bytes());
        }
    }
    let blob = drm_ffi::mode::create_property_blob(device.as_fd(), &mut entries)?;
    let mut request = AtomicModeReq::new();
    request.add_raw_property(crtc.into(), lut, u64::from(blob.blob_id));
    let committed = device.atomic_commit(AtomicCommitFlags::empty(), request);
    let _ = device.destroy_property_blob(u64::from(blob.blob_id));
    committed
}

fn find(
    device: &DrmDevice,
    object: impl ResourceHandle,
    name: &str,
) -> Option<(property::Handle, property::Info, property::RawValue)> {
    let properties = device.get_properties(object).ok()?;
    properties.into_iter().find_map(|(handle, value)| {
        let info = device.get_property(handle).ok()?;
        (info.name().to_str() == Ok(name)).then_some((handle, info, value))
    })
}

fn enum_value(info: &property::Info, name: &str) -> Option<property::RawValue> {
    let property::ValueType::Enum(values) = info.value_type() else {
        return None;
    };
    values
        .values()
        .1
        .iter()
        .find(|value| value.name().to_str() == Ok(name))
        .map(property::EnumValue::value)
}
