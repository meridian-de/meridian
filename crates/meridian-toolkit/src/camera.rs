//! Camera portal access (`org.freedesktop.portal.Camera`) and PipeWire camera
//! capture with direct [`FramePusher`] preview presentation.

use std::{collections::HashMap, os::fd::OwnedFd};

use zbus::zvariant::{OwnedFd as ZbusOwnedFd, Value};

pub use meridian_pipewire::{
    CameraColorMatrix, CameraConfig, CameraDevice, CameraFrame, CameraFrameData, CameraPixelFormat,
    CameraPlane, CameraStream, PipeWireError,
};

use crate::{
    image::{ColorEncoding, FramePusher, OwnedDmabuf, OwnedDmabufPlane, YuvMatrix},
    portal::{self, Answer, PortalError},
};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const CAMERA_INTERFACE: &str = "org.freedesktop.portal.Camera";

#[derive(Debug, thiserror::Error)]
pub enum CameraError {
    #[error(transparent)]
    Portal(#[from] PortalError),
    #[error("camera access was declined by the user")]
    Declined,
    #[error("D-Bus error requesting camera PipeWire remote: {0}")]
    Bus(#[from] zbus::Error),
    #[error(transparent)]
    PipeWire(#[from] PipeWireError),
}

/// How camera access connects to PipeWire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CameraAccess {
    /// Uses `org.freedesktop.portal.Camera` when running in a Flatpak/Snap sandbox
    /// and connects directly to PipeWire when unsandboxed.
    #[default]
    Auto,
    /// Always requests access through `org.freedesktop.portal.Camera`.
    PortalOnly,
    /// Always connects directly to the session PipeWire daemon.
    DirectPipeWire,
}

/// Requests camera permission via `org.freedesktop.portal.Camera::AccessCamera`
/// and opens a PipeWire remote file descriptor via `OpenPipeWireRemote`.
///
/// # Errors
/// When the user declines camera access or the desktop portal is unreachable.
pub async fn request_portal_fd() -> Result<OwnedFd, CameraError> {
    let (answer, _results) = portal::request(
        CAMERA_INTERFACE,
        "AccessCamera",
        HashMap::new(),
        |_parent, options| (options,),
    )
    .await?;
    if answer == Answer::Declined {
        return Err(CameraError::Declined);
    }
    let bus = meridian_loop::bus::session().await?;
    let empty: HashMap<&str, Value<'_>> = HashMap::new();
    let reply = bus
        .call_method(
            Some(PORTAL),
            PORTAL_PATH,
            Some(CAMERA_INTERFACE),
            "OpenPipeWireRemote",
            &(empty,),
        )
        .await?;
    let fd: ZbusOwnedFd = reply.body().deserialize()?;
    Ok(OwnedFd::from(fd))
}

/// Resolves an optional PipeWire remote fd according to `access`.
///
/// # Errors
/// When portal camera access is required and fails or is declined.
pub async fn resolve_pipewire_fd(access: CameraAccess) -> Result<Option<OwnedFd>, CameraError> {
    match access {
        CameraAccess::DirectPipeWire => Ok(None),
        CameraAccess::PortalOnly => Ok(Some(request_portal_fd().await?)),
        CameraAccess::Auto => {
            if portal::sandboxed() {
                Ok(Some(request_portal_fd().await?))
            } else {
                Ok(None)
            }
        }
    }
}

/// Enumerates available PipeWire camera devices using `access`.
///
/// # Errors
/// When portal access is declined or PipeWire enumeration fails.
pub async fn list_cameras(access: CameraAccess) -> Result<Vec<CameraDevice>, CameraError> {
    let fd = resolve_pipewire_fd(access).await?;
    list_cameras_on_fd(fd).await
}

/// Enumerates available PipeWire camera devices over an optional already-resolved
/// portal PipeWire fd (avoiding a second portal prompt when listing then opening).
///
/// # Errors
/// When PipeWire enumeration fails.
pub async fn list_cameras_on_fd(
    portal_fd: Option<OwnedFd>,
) -> Result<Vec<CameraDevice>, CameraError> {
    meridian_loop::off_thread(move || meridian_pipewire::list_cameras(portal_fd))
        .await
        .map_err(|_| PipeWireError::ThreadEnded)?
        .map_err(CameraError::from)
}

/// Opens a PipeWire [`CameraStream`] off the UI main loop using `access` (populating
/// `config.portal_fd` automatically when portal access is used).
///
/// # Errors
/// When portal access is declined or starting the PipeWire camera stream fails.
pub async fn open_camera(
    access: CameraAccess,
    mut config: CameraConfig,
    on_frame: impl FnMut(CameraFrame) + Send + 'static,
) -> Result<CameraStream, CameraError> {
    if config.portal_fd.is_none() {
        config.portal_fd = resolve_pipewire_fd(access).await?;
    }
    meridian_loop::off_thread(move || CameraStream::start(config, on_frame))
        .await
        .map_err(|_| PipeWireError::ThreadEnded)?
        .map_err(CameraError::from)
}

/// Presents one [`CameraFrame`] into a toolkit [`FramePusher`] (zero-copy DMABUF
/// when available, or CPU-converted opaque ARGB8888 pixels for preview `PiP`).
///
/// Returns `false` if the sink has been dropped or the frame could not be converted.
pub fn push_camera_frame(pusher: &FramePusher, frame: CameraFrame) -> bool {
    match frame.data {
        CameraFrameData::Dmabuf {
            fourcc,
            modifier,
            planes,
            color_matrix,
            full_range,
        } => {
            let owned_planes: Vec<OwnedDmabufPlane> = planes
                .into_iter()
                .map(|p| OwnedDmabufPlane {
                    fd: p.fd,
                    offset: p.offset,
                    stride: p.stride,
                })
                .collect();
            let matrix = match color_matrix {
                CameraColorMatrix::Bt601 => YuvMatrix::Bt601,
                CameraColorMatrix::Bt709 => YuvMatrix::Bt709,
                CameraColorMatrix::Bt2020 => YuvMatrix::Bt2020,
            };
            let dmabuf = OwnedDmabuf {
                width: frame.width,
                height: frame.height,
                fourcc,
                modifier,
                planes: owned_planes,
                encoding: ColorEncoding { matrix, full_range },
            };
            pusher.push_dmabuf(dmabuf, None, || {})
        }
        CameraFrameData::Pixels {
            format,
            stride,
            color_matrix,
            full_range,
            bytes,
        } => {
            let Some((out_stride, argb)) = camera_pixels_to_argb8888_with_color(
                format,
                frame.width,
                frame.height,
                stride,
                color_matrix,
                full_range,
                &bytes,
            ) else {
                return false;
            };
            pusher.push_pixels(frame.width, frame.height, out_stride, argb)
        }
    }
}

/// Converts a CPU-mapped camera frame to premultiplied opaque ARGB8888 (`BGRA` in
/// memory) ready for [`FramePusher::push_pixels`], assuming full-range BT.601 for YUV.
pub fn camera_pixels_to_argb8888(
    format: CameraPixelFormat,
    width: u32,
    height: u32,
    stride: u32,
    bytes: &[u8],
) -> Option<(u32, Vec<u8>)> {
    camera_pixels_to_argb8888_with_color(
        format,
        width,
        height,
        stride,
        CameraColorMatrix::Bt601,
        true,
        bytes,
    )
}

/// Converts a CPU-mapped camera frame to premultiplied opaque ARGB8888 (`BGRA` in
/// memory) using the negotiated `color_matrix` and `full_range`.
pub fn camera_pixels_to_argb8888_with_color(
    format: CameraPixelFormat,
    width: u32,
    height: u32,
    stride: u32,
    color_matrix: CameraColorMatrix,
    full_range: bool,
    bytes: &[u8],
) -> Option<(u32, Vec<u8>)> {
    let w = width as usize;
    let h = height as usize;
    let src_stride = stride as usize;
    if w == 0 || h == 0 {
        return None;
    }
    let out_stride = width.checked_mul(4)?;
    let out_len = (out_stride as usize).checked_mul(h)?;
    let mut out = vec![0u8; out_len];
    let coeff = yuv_coeff(color_matrix, full_range);

    match format {
        CameraPixelFormat::Bgra | CameraPixelFormat::Bgrx => {
            if src_stride < w.checked_mul(4)? || bytes.len() < src_stride.checked_mul(h)? {
                return None;
            }
            for row in 0..h {
                let src = &bytes[row * src_stride..row * src_stride + w * 4];
                let dst = &mut out[row * w * 4..(row + 1) * w * 4];
                dst.copy_from_slice(src);
                for px in dst.chunks_exact_mut(4) {
                    px[3] = 0xff;
                }
            }
        }
        CameraPixelFormat::Rgba | CameraPixelFormat::Rgbx => {
            if src_stride < w.checked_mul(4)? || bytes.len() < src_stride.checked_mul(h)? {
                return None;
            }
            for row in 0..h {
                let src = &bytes[row * src_stride..row * src_stride + w * 4];
                let dst = &mut out[row * w * 4..(row + 1) * w * 4];
                for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 0xff;
                }
            }
        }
        CameraPixelFormat::Nv12 => {
            convert_nv12_to_bgrx(w, h, src_stride, bytes, &coeff, &mut out)?;
        }
        CameraPixelFormat::I420 => {
            convert_i420_to_bgrx(w, h, src_stride, bytes, &coeff, &mut out)?;
        }
        CameraPixelFormat::Yuy2 => {
            convert_yuy2_to_bgrx(w, h, src_stride, bytes, &coeff, &mut out)?;
        }
    }
    Some((out_stride, out))
}

fn convert_nv12_to_bgrx(
    w: usize,
    h: usize,
    src_stride: usize,
    bytes: &[u8],
    coeff: &YuvCoeff,
    out: &mut [u8],
) -> Option<()> {
    let y_len = src_stride.checked_mul(h)?;
    let uv_rows = h.div_ceil(2);
    let uv_row_bytes = w.div_ceil(2).checked_mul(2)?;
    if src_stride < w
        || src_stride < uv_row_bytes
        || bytes.len() < y_len.checked_add(src_stride.checked_mul(uv_rows)?)?
    {
        return None;
    }
    let uv = &bytes[y_len..];
    for row in 0..h {
        let y_row = &bytes[row * src_stride..row * src_stride + w];
        let uv_start = (row / 2) * src_stride;
        let uv_row = &uv[uv_start..uv_start + uv_row_bytes];
        let dst = &mut out[row * w * 4..(row + 1) * w * 4];
        for col in 0..w {
            let uv_at = (col / 2) * 2;
            write_yuv_to_bgrx(
                &mut dst[col * 4..col * 4 + 4],
                y_row[col],
                uv_row[uv_at],
                uv_row[uv_at + 1],
                coeff,
            );
        }
    }
    Some(())
}

fn convert_i420_to_bgrx(
    w: usize,
    h: usize,
    src_stride: usize,
    bytes: &[u8],
    coeff: &YuvCoeff,
    out: &mut [u8],
) -> Option<()> {
    let y_len = src_stride.checked_mul(h)?;
    let uv_stride = src_stride.div_ceil(2);
    let uv_rows = h.div_ceil(2);
    let uv_len = uv_stride.checked_mul(uv_rows)?;
    if src_stride < w || bytes.len() < y_len.checked_add(uv_len.checked_mul(2)?)? {
        return None;
    }
    let u_plane = &bytes[y_len..y_len + uv_len];
    let v_plane = &bytes[y_len + uv_len..y_len + uv_len * 2];
    for row in 0..h {
        let y_row = &bytes[row * src_stride..row * src_stride + w];
        let u_row = &u_plane[(row / 2) * uv_stride..];
        let v_row = &v_plane[(row / 2) * uv_stride..];
        let dst = &mut out[row * w * 4..(row + 1) * w * 4];
        for col in 0..w {
            let u = u_row.get(col / 2).copied().unwrap_or(128);
            let v = v_row.get(col / 2).copied().unwrap_or(128);
            write_yuv_to_bgrx(&mut dst[col * 4..col * 4 + 4], y_row[col], u, v, coeff);
        }
    }
    Some(())
}

fn convert_yuy2_to_bgrx(
    w: usize,
    h: usize,
    src_stride: usize,
    bytes: &[u8],
    coeff: &YuvCoeff,
    out: &mut [u8],
) -> Option<()> {
    let min_stride = w.div_ceil(2).checked_mul(4)?;
    if src_stride < min_stride || bytes.len() < src_stride.checked_mul(h)? {
        return None;
    }
    for row in 0..h {
        let src = &bytes[row * src_stride..row * src_stride + min_stride];
        let dst = &mut out[row * w * 4..(row + 1) * w * 4];
        for pair in 0..(w / 2) {
            let s = &src[pair * 4..pair * 4 + 4];
            write_yuv_to_bgrx(&mut dst[pair * 8..pair * 8 + 4], s[0], s[1], s[3], coeff);
            write_yuv_to_bgrx(
                &mut dst[pair * 8 + 4..pair * 8 + 8],
                s[2],
                s[1],
                s[3],
                coeff,
            );
        }
        if !w.is_multiple_of(2) {
            let pair = w / 2;
            let s = &src[pair * 4..pair * 4 + 4];
            write_yuv_to_bgrx(&mut dst[pair * 8..pair * 8 + 4], s[0], s[1], s[3], coeff);
        }
    }
    Some(())
}

struct YuvCoeff {
    y_offset: i32,
    y_scale: i32,
    r_v: i32,
    g_u: i32,
    g_v: i32,
    b_u: i32,
}

fn yuv_coeff(matrix: CameraColorMatrix, full_range: bool) -> YuvCoeff {
    let (y_offset, y_scale) = if full_range { (0, 256) } else { (16, 298) };
    let (r_v, g_u, g_v, b_u) = match (matrix, full_range) {
        (CameraColorMatrix::Bt709, false) => (459, 55, 136, 541),
        (CameraColorMatrix::Bt709, true) => (403, 48, 120, 475),
        (CameraColorMatrix::Bt2020, false) => (430, 48, 166, 548),
        (CameraColorMatrix::Bt2020, true) => (378, 42, 146, 482),
        (CameraColorMatrix::Bt601, false) => (409, 100, 208, 516),
        (CameraColorMatrix::Bt601, true) => (359, 88, 183, 454),
    };
    YuvCoeff {
        y_offset,
        y_scale,
        r_v,
        g_u,
        g_v,
        b_u,
    }
}

fn write_yuv_to_bgrx(dst: &mut [u8], luma: u8, u_chroma: u8, v_chroma: u8, coeff: &YuvCoeff) {
    let base = coeff.y_scale * (i32::from(luma) - coeff.y_offset) + 128;
    let cb = i32::from(u_chroma) - 128;
    let cr = i32::from(v_chroma) - 128;
    let red = ((base + coeff.r_v * cr) >> 8).clamp(0, 255) as u8;
    let green = ((base - coeff.g_u * cb - coeff.g_v * cr) >> 8).clamp(0, 255) as u8;
    let blue = ((base + coeff.b_u * cb) >> 8).clamp(0, 255) as u8;
    dst[0] = blue;
    dst[1] = green;
    dst[2] = red;
    dst[3] = 0xff;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_nv12_rgba_and_yuy2_camera_pixels_to_opaque_argb8888() {
        // 2x2 neutral gray NV12
        let nv12 = [128u8, 128, 128, 128, 128, 128];
        let (stride, bgrx) =
            camera_pixels_to_argb8888(CameraPixelFormat::Nv12, 2, 2, 2, &nv12).expect("nv12");
        assert_eq!(stride, 8);
        assert_eq!(bgrx.len(), 16);
        assert_eq!(&bgrx[0..4], &[128, 128, 128, 255]);

        // 2x1 RGBA -> BGRA opaque
        let rgba = [10u8, 20, 30, 0, 40, 50, 60, 128];
        let (stride, bgrx) =
            camera_pixels_to_argb8888(CameraPixelFormat::Rgba, 2, 1, 8, &rgba).expect("rgba");
        assert_eq!(stride, 8);
        assert_eq!(bgrx, vec![30, 20, 10, 255, 60, 50, 40, 255]);

        // 2x1 YUY2 neutral gray
        let yuy2 = [128u8, 128, 128, 128];
        let (_, bgrx) =
            camera_pixels_to_argb8888(CameraPixelFormat::Yuy2, 2, 1, 4, &yuy2).expect("yuy2");
        assert_eq!(&bgrx[0..8], &[128, 128, 128, 255, 128, 128, 128, 255]);

        // Odd-width 3x2 NV12 (stride 4) preserves chroma on the 3rd column.
        let nv12_odd = [
            128u8, 128, 128, 0, // row 0
            128, 128, 128, 0, // row 1
            128, 200, 128, 200, // uv row 0: high Cr on both columns
        ];
        let (stride, bgrx) = camera_pixels_to_argb8888_with_color(
            CameraPixelFormat::Nv12,
            3,
            2,
            4,
            CameraColorMatrix::Bt601,
            true,
            &nv12_odd,
        )
        .expect("odd nv12");
        assert_eq!(stride, 12);
        // 3rd pixel (col 2) must receive Cr=200 (high red), not neutral gray 128.
        assert!(bgrx[8 + 2] > 180, "expected reddish pixel on odd column");
        assert_eq!(bgrx[8 + 3], 0xff);

        // Odd-width 3x1 YUY2 leaves trailing column opaque.
        let yuy2_odd = [128u8, 128, 128, 128, 200, 128, 0, 128];
        let (_, bgrx) = camera_pixels_to_argb8888(CameraPixelFormat::Yuy2, 3, 1, 8, &yuy2_odd)
            .expect("odd yuy2");
        assert_eq!(bgrx.len(), 12);
        assert_eq!(&bgrx[8..12], &[200, 200, 200, 255]);
    }

    #[test]
    fn respects_limited_vs_full_range_and_color_matrix() {
        // Y=16, U=128, V=128 is pure black in limited range, dark gray in full range.
        let nv12 = [16u8, 16, 16, 16, 128, 128];
        let (_, limited) = camera_pixels_to_argb8888_with_color(
            CameraPixelFormat::Nv12,
            2,
            2,
            2,
            CameraColorMatrix::Bt709,
            false,
            &nv12,
        )
        .expect("limited");
        let (_, full) = camera_pixels_to_argb8888_with_color(
            CameraPixelFormat::Nv12,
            2,
            2,
            2,
            CameraColorMatrix::Bt709,
            true,
            &nv12,
        )
        .expect("full");
        assert_eq!(&limited[0..4], &[0, 0, 0, 255]);
        assert_eq!(&full[0..4], &[16, 16, 16, 255]);
    }
}
