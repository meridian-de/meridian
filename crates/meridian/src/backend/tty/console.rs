//! The displays as the console showed them, handed back as Meridian ends,
//! and what the card's driver is asked as the session takes it.

use std::os::{
    fd::{AsFd, AsRawFd, RawFd},
    unix::fs::{FileTypeExt, MetadataExt},
};

use meridian_kms::{
    Commit, Device, Objects, Request,
    drm::control::{Mode, RawResourceHandle, crtc, property},
};
use tracing::{info, warn};

const CONNECTOR_STATE: &[&str] = &["CRTC_ID", "Colorspace", "HDR_OUTPUT_METADATA"];
const CRTC_STATE: &[&str] = &["ACTIVE", "VRR_ENABLED"];
const PLANE_STATE: &[&str] = &[
    "FB_ID", "CRTC_ID", "SRC_X", "SRC_Y", "SRC_W", "SRC_H", "CRTC_X", "CRTC_Y", "CRTC_W", "CRTC_H",
];

const AMDGPU_SCHED: libc::c_ulong = 0x4010_6455;
const PROCESS_PRIORITY_OVERRIDE: u32 = 1;
const PRIORITY_HIGH: u32 = 512;

#[derive(Default)]
pub(super) struct Console {
    values: Vec<(RawResourceHandle, property::Handle, property::RawValue)>,
    /// Each CRTC's `MODE_ID` and the mode it showed. The console's blob of
    /// it goes once a frame of ours replaces it, so a new one is made.
    modes: Vec<(crtc::Handle, property::Handle, Option<Mode>)>,
}

impl Console {
    /// The displays as `objects` read them.
    pub fn of(objects: &Objects) -> Self {
        let mut console = Self::default();
        let mut take = |object: RawResourceHandle, props: &meridian_kms::Props, names: &[&str]| {
            for prop in props
                .iter()
                .filter(|prop| names.contains(&prop.name.as_str()))
            {
                console.values.push((object, prop.handle, prop.value));
            }
        };
        for connector in &objects.connectors {
            take(connector.handle.into(), &connector.props, CONNECTOR_STATE);
        }
        for crtc in &objects.crtcs {
            take(crtc.handle.into(), &crtc.props, CRTC_STATE);
        }
        for plane in &objects.planes {
            take(plane.handle.into(), &plane.props, PLANE_STATE);
        }
        for crtc in &objects.crtcs {
            if let Some(mode_id) = crtc.props.handle("MODE_ID") {
                console.modes.push((crtc.handle, mode_id, crtc.mode));
            }
        }
        console
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Shows the displays as the console did; whether the card took it.
    pub fn hand_back(&self, device: &Device) -> bool {
        let mut request = Request::new();
        for &(object, property, value) in &self.values {
            request.set_raw(object, property, value);
        }
        let mut blobs = Vec::new();
        for &(crtc, property, mode) in &self.modes {
            match mode.map(|mode| device.blob_of(&mode)) {
                Some(Ok(blob)) => {
                    request.set_raw(crtc.into(), property, blob.id());
                    blobs.push(blob);
                }
                Some(Err(error)) => warn!("no mode for the console's {crtc:?}: {error}"),
                None => request.set_raw(crtc.into(), property, 0),
            }
        }
        let modeset = Commit {
            modeset: true,
            ..Commit::default()
        };
        match device.commit(&request, modeset) {
            Ok(()) => true,
            Err(error) => {
                warn!("the console did not get the displays back: {error}");
                false
            }
        }
    }
}

pub(super) fn draw_first(device: &Device, render: libc::dev_t) {
    if device.driver().as_deref() != Some("amdgpu") {
        return;
    }
    let card = device.card().as_fd().as_raw_fd();
    let open = rustix::fs::fstat(device.card())
        .map_err(std::io::Error::from)
        .and_then(|card| Ok([open_on(render)?, open_on(card.st_rdev)?].concat()));
    let open = match open {
        Ok(open) => open,
        Err(error) => {
            warn!("drawing waits behind apps on the GPU: {error}");
            return;
        }
    };
    let mut raised = 0;
    for fd in open {
        match raise(card, fd) {
            Ok(()) => raised += 1,
            Err(error) => warn!("drawing waits behind apps on the GPU: {error}"),
        }
    }
    if raised > 0 {
        info!("drawing goes ahead of apps on the GPU");
    } else {
        warn!("drawing waits behind apps on the GPU: the renderer's node is not open");
    }
}

fn open_on(node: libc::dev_t) -> std::io::Result<Vec<RawFd>> {
    let mut open = Vec::new();
    for entry in std::fs::read_dir("/proc/self/fd")?.flatten() {
        let Some(fd) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        let Ok(metadata) = std::fs::metadata(entry.path()) else {
            continue;
        };
        if metadata.file_type().is_char_device() && metadata.rdev() == node {
            open.push(fd);
        }
    }
    Ok(open)
}

#[expect(unsafe_code, reason = "the priority is raised by ioctl")]
fn raise(card: RawFd, fd: RawFd) -> std::io::Result<()> {
    let mut sched = [
        PROCESS_PRIORITY_OVERRIDE,
        fd.unsigned_abs(),
        PRIORITY_HIGH,
        0,
    ];
    // SAFETY: AMDGPU_SCHED reads a `struct drm_amdgpu_sched_in`, four 32-bit
    // fields, from `sched`, on a descriptor open for the card.
    if unsafe { libc::ioctl(card, AMDGPU_SCHED, &raw mut sched) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    #[test]
    fn the_renderers_own_descriptors_of_its_node_are_found() {
        let node = std::fs::read_dir("/dev/dri")
            .expect("/dev/dri")
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("renderD"))
            })
            .min()
            .expect("a render node");
        let rdev = std::fs::metadata(&node).expect("the node stats").rdev();
        let before = open_on(rdev).expect("the descriptors read");
        let renderer = crate::renderer::open(rdev, false).expect("Vulkan on the node");
        let after = open_on(rdev).expect("the descriptors read");
        assert!(
            after.iter().any(|fd| !before.contains(fd)),
            "the renderer opened the node itself: {before:?} then {after:?}"
        );
        drop(renderer);
    }
}
