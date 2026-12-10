use std::{
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

use wayland_client::{QueueHandle, protocol::wl_buffer::WlBuffer};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};

use super::Released;
use crate::display::Heard;

pub(super) const MAX_DMABUF_PLANES: usize = 4;

/// YUV-to-RGB color matrix used when sampling multi-plane YUV dmabufs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum YuvMatrix {
    #[default]
    Bt709,
    Bt601,
    Bt2020,
}

impl YuvMatrix {
    pub(super) const fn wire(self) -> u32 {
        match self {
            Self::Bt709 => 0,
            Self::Bt601 => 1,
            Self::Bt2020 => 2,
        }
    }
}

/// Color matrix and range for sampling YUV dmabufs (ignored for RGB formats).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ColorEncoding {
    pub matrix: YuvMatrix,
    pub full_range: bool,
}

impl ColorEncoding {
    /// Creates a YUV color encoding with `matrix` and `full_range`.
    #[must_use]
    pub const fn new(matrix: YuvMatrix, full_range: bool) -> Self {
        Self { matrix, full_range }
    }
    /// Limited-range BT.709 (standard HD video recordings).
    pub const LIMITED_BT709: Self = Self {
        matrix: YuvMatrix::Bt709,
        full_range: false,
    };
    /// Full-range BT.601 (typical JPEG / camera sensor YUV output).
    pub const FULL_BT601: Self = Self {
        matrix: YuvMatrix::Bt601,
        full_range: true,
    };
    /// Full-range BT.709 (full-range camera / capture YUV output).
    pub const FULL_BT709: Self = Self {
        matrix: YuvMatrix::Bt709,
        full_range: true,
    };
    /// Limited-range BT.2020 (HDR / 10-bit video).
    pub const LIMITED_BT2020: Self = Self {
        matrix: YuvMatrix::Bt2020,
        full_range: false,
    };
}

/// One plane of a borrowed [`Dmabuf`].
#[derive(Debug, Clone, Copy)]
pub struct DmabufPlane<'a> {
    pub fd: BorrowedFd<'a>,
    pub offset: u32,
    pub stride: u32,
}

/// One plane of an owned [`OwnedDmabuf`] sent across threads via [`super::FramePusher`].
#[derive(Debug)]
pub struct OwnedDmabufPlane {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

/// Owned multi-plane GPU dmabuf (`1..=4` planes) that can be sent from
/// background capture or decode threads to a [`super::FrameSink`] via [`super::FramePusher`].
#[derive(Debug)]
#[must_use]
#[non_exhaustive]
pub struct OwnedDmabuf {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: Vec<OwnedDmabufPlane>,
    pub encoding: ColorEncoding,
}

impl OwnedDmabuf {
    /// Creates an owned dmabuf descriptor with default [`ColorEncoding`].
    pub fn new(
        width: u32,
        height: u32,
        fourcc: u32,
        modifier: u64,
        planes: Vec<OwnedDmabufPlane>,
    ) -> Self {
        Self {
            width,
            height,
            fourcc,
            modifier,
            planes,
            encoding: ColorEncoding::default(),
        }
    }

    /// Sets the YUV [`ColorEncoding`] used when sampling multi-plane YUV buffers.
    pub fn encoding(mut self, encoding: ColorEncoding) -> Self {
        self.encoding = encoding;
        self
    }

    pub(super) fn borrowed_planes(&self) -> Vec<DmabufPlane<'_>> {
        self.planes
            .iter()
            .map(|plane| DmabufPlane {
                fd: plane.fd.as_fd(),
                offset: plane.offset,
                stride: plane.stride,
            })
            .collect()
    }
}

/// A 1..=4 plane buffer on the GPU: a DRM fourcc and modifier, plane
/// descriptors, and optional YUV color encoding.
#[derive(Debug, Clone, Copy)]
#[must_use]
#[non_exhaustive]
pub struct Dmabuf<'a> {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: &'a [DmabufPlane<'a>],
    pub encoding: ColorEncoding,
}

impl<'a> Dmabuf<'a> {
    /// Creates a borrowed dmabuf descriptor with default [`ColorEncoding`].
    pub const fn new(
        width: u32,
        height: u32,
        fourcc: u32,
        modifier: u64,
        planes: &'a [DmabufPlane<'a>],
    ) -> Self {
        Self {
            width,
            height,
            fourcc,
            modifier,
            planes,
            encoding: ColorEncoding::LIMITED_BT709,
        }
    }

    /// Sets the YUV [`ColorEncoding`] used when sampling multi-plane YUV buffers.
    pub const fn encoding(mut self, encoding: ColorEncoding) -> Self {
        self.encoding = encoding;
        self
    }
}

pub(super) fn dmabuf_plane_ids(dmabuf: &OwnedDmabuf) -> Option<Vec<(u64, u64)>> {
    dmabuf
        .planes
        .iter()
        .map(|plane| {
            rustix::fs::fstat(&plane.fd)
                .ok()
                .map(|stat| (stat.st_dev, stat.st_ino))
        })
        .collect()
}

pub(super) fn validate_dmabuf_planes(dmabuf: Dmabuf<'_>) -> io::Result<()> {
    if dmabuf.width == 0 || dmabuf.height == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("empty dmabuf {}x{}", dmabuf.width, dmabuf.height),
        ));
    }
    if dmabuf.planes.is_empty() || dmabuf.planes.len() > MAX_DMABUF_PLANES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "dmabuf plane count {} outside 1..={MAX_DMABUF_PLANES}",
                dmabuf.planes.len()
            ),
        ));
    }
    Ok(())
}

pub(super) fn create_dmabuf_wl_buffer(
    dmabuf_global: &ZwpLinuxDmabufV1,
    handle: &QueueHandle<Heard>,
    dmabuf: Dmabuf<'_>,
    released: Released,
) -> io::Result<WlBuffer> {
    validate_dmabuf_planes(dmabuf)?;
    let width =
        i32::try_from(dmabuf.width).map_err(|_| io::Error::other("dmabuf width out of range"))?;
    let height =
        i32::try_from(dmabuf.height).map_err(|_| io::Error::other("dmabuf height out of range"))?;
    let params = dmabuf_global.create_params(handle, ());
    let mod_hi = (dmabuf.modifier >> 32) as u32;
    let mod_lo = (dmabuf.modifier & 0xffff_ffff) as u32;
    for (index, plane) in dmabuf.planes.iter().enumerate() {
        params.add(
            plane.fd,
            u32::try_from(index).unwrap_or(0),
            plane.offset,
            plane.stride,
            mod_hi,
            mod_lo,
        );
    }
    let buffer = params.create_immed(
        width,
        height,
        dmabuf.fourcc,
        zwp_linux_buffer_params_v1::Flags::empty(),
        handle,
        released,
    );
    params.destroy();
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd;

    use super::{ColorEncoding, Dmabuf, DmabufPlane, validate_dmabuf_planes};

    #[test]
    fn dmabuf_plane_validation_enforces_bounds_and_accepts_multiplane_nv12() {
        let fd = rustix::fs::memfd_create("nv12-test", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
        let one = DmabufPlane {
            fd: fd.as_fd(),
            offset: 0,
            stride: 64,
        };
        let two = [
            one,
            DmabufPlane {
                fd: fd.as_fd(),
                offset: 64 * 32,
                stride: 64,
            },
        ];
        let five = [one, one, one, one, one];

        let valid = Dmabuf {
            width: 64,
            height: 32,
            fourcc: drm_fourcc::DrmFourcc::Nv12 as u32,
            modifier: 0,
            planes: &two,
            encoding: ColorEncoding::FULL_BT601,
        };
        assert!(validate_dmabuf_planes(valid).is_ok());

        let empty_planes = Dmabuf {
            planes: &[],
            ..valid
        };
        assert!(validate_dmabuf_planes(empty_planes).is_err());

        let too_many_planes = Dmabuf {
            planes: &five,
            ..valid
        };
        assert!(validate_dmabuf_planes(too_many_planes).is_err());

        let zero_size = Dmabuf { width: 0, ..valid };
        assert!(validate_dmabuf_planes(zero_size).is_err());
    }
}
