//! The card of the GPU the tests run on, read as it is: another session
//! holds it, so nothing is committed.

use std::{
    fs::File,
    os::fd::{AsFd, OwnedFd},
    path::PathBuf,
};

use meridian_kms::{
    Device, DmabufPlane, Format, MOD_INVALID, Swapchain,
    drm::control::{Device as _, PlaneType},
};

const XR24: u32 = u32::from_le_bytes(*b"XR24");

fn card_path() -> PathBuf {
    let mut cards: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
        .expect("/dev/dri")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.starts_with("card") && name[4..].chars().all(|c| c.is_ascii_digit())
            })
        })
        .collect();
    cards.sort();
    cards.into_iter().next().expect("a card node")
}

fn device() -> (Device, String) {
    let path = card_path();
    let file = File::options()
        .read(true)
        .write(true)
        .open(&path)
        .expect("the card opens");
    let name = path
        .file_name()
        .expect("a file name")
        .to_string_lossy()
        .into_owned();
    (
        Device::new(OwnedFd::from(file)).expect("atomic mode setting"),
        name,
    )
}

#[test]
fn every_crtc_has_a_primary_plane_that_scans_out_xrgb() {
    let (device, _) = device();
    let objects = device.objects().expect("the card reads");
    assert!(!objects.crtcs.is_empty(), "a CRTC");
    for crtc in &objects.crtcs {
        let primary = objects
            .planes
            .iter()
            .find(|plane| plane.kind == PlaneType::Primary && plane.shows_on(crtc))
            .unwrap_or_else(|| panic!("a primary plane for CRTC {}", crtc.index));
        assert!(
            primary.formats.iter().any(|format| format.fourcc == XR24),
            "the primary plane of CRTC {} takes XRGB8888",
            crtc.index
        );
    }
}

#[test]
fn a_card_with_modifiers_lists_them_for_its_planes() {
    let (device, _) = device();
    if !device.caps().modifiers {
        return;
    }
    let objects = device.objects().expect("the card reads");
    for plane in &objects.planes {
        assert!(
            plane
                .formats
                .iter()
                .all(|format| format.modifier != MOD_INVALID),
            "plane {:?} lists real modifiers from IN_FORMATS",
            plane.handle
        );
        assert!(plane.formats.is_sorted(), "formats are searchable");
    }
    let linear = Format {
        fourcc: XR24,
        modifier: 0,
    };
    assert!(
        objects.planes.iter().any(|plane| plane.takes(linear)),
        "some plane scans out linear XRGB8888"
    );
}

#[test]
fn connectors_are_named_as_sysfs_names_them_and_connected_ones_list_modes() {
    let (device, card) = device();
    let objects = device.objects().expect("the card reads");
    assert!(!objects.connectors.is_empty(), "a connector");
    for connector in &objects.connectors {
        let sysfs = PathBuf::from(format!("/sys/class/drm/{card}-{}", connector.name));
        assert!(sysfs.exists(), "{} is in sysfs", sysfs.display());
        let status = std::fs::read_to_string(sysfs.join("status")).expect("its status");
        assert_eq!(
            connector.connected,
            status.trim() == "connected",
            "{} is connected as sysfs says",
            connector.name
        );
        if connector.connected {
            assert!(
                !connector.modes.is_empty(),
                "{} lists modes",
                connector.name
            );
            assert_ne!(
                connector.possible_crtcs, 0,
                "{} can be driven",
                connector.name
            );
            assert!(
                device.edid(connector).is_some(),
                "{} sent an EDID",
                connector.name
            );
        }
    }
}

#[test]
fn a_swapchain_of_the_primary_planes_modifiers_gets_framebuffers_and_counts_ages() {
    let (device, _) = device();
    let objects = device.objects().expect("the card reads");
    let primary = objects
        .planes
        .iter()
        .find(|plane| plane.kind == PlaneType::Primary)
        .expect("a primary plane");
    let modifiers: Vec<u64> = primary
        .formats
        .iter()
        .filter(|format| format.fourcc == XR24)
        .map(|format| format.modifier)
        .collect();
    let mut swapchain = Swapchain::new(&device, (640, 480), XR24, Some(&modifiers))
        .expect("buffers made and framebuffers for them");
    assert_eq!(swapchain.format().fourcc, XR24);
    assert!(
        primary.takes(swapchain.format()),
        "made with a modifier the plane takes"
    );
    assert!(!swapchain.slot(0).planes().expect("exported").is_empty());

    let (first, age) = swapchain.acquire().expect("a free buffer");
    assert_eq!(age, 0, "a new buffer holds nothing");
    swapchain.queue(first);
    swapchain.shown();
    let (second, _) = swapchain.acquire().expect("a free buffer");
    assert_ne!(second, first, "the buffer shown is not drawn into");
    swapchain.queue(second);
    swapchain.shown();
    let (third, age) = swapchain.acquire().expect("the first is free again");
    assert_eq!(third, first, "the free buffer with the newest frame");
    assert_eq!(age, 2, "the first holds the frame before last");
    swapchain.queue_kept(third);
    swapchain.shown();
    let (fourth, age) = swapchain.acquire().expect("the second is free again");
    assert_eq!(fourth, second);
    assert_eq!(
        age, 1,
        "a buffer shown again as it was is no frame of its own"
    );
}

#[test]
fn a_dmabuf_made_elsewhere_gets_a_framebuffer_taken_away_once_dropped() {
    let (device, _) = device();
    let swapchain = Swapchain::new(&device, (320, 200), XR24, None)
        .expect("buffers made to stand for a client's");
    let exported = swapchain.slot(0).planes().expect("exported");
    let planes: Vec<DmabufPlane<'_>> = exported
        .iter()
        .map(|plane| DmabufPlane {
            fd: plane.fd.as_fd(),
            offset: plane.offset,
            stride: plane.stride,
        })
        .collect();
    let format = swapchain.format();
    let framebuffer = device
        .framebuffer((320, 200), XR24, format.modifier, &planes)
        .expect("a framebuffer of the dmabuf");
    let handle = framebuffer.handle();
    assert_ne!(
        handle,
        swapchain.slot(0).framebuffer(),
        "a framebuffer of its own"
    );
    let info = device
        .card()
        .get_framebuffer(handle)
        .expect("the card knows it");
    assert_eq!(info.size(), (320, 200));
    drop(framebuffer);
    assert!(
        device.card().get_framebuffer(handle).is_err(),
        "taken away with it"
    );
    assert!(
        device
            .framebuffer(
                (320, 200),
                u32::from_le_bytes(*b"????"),
                format.modifier,
                &planes
            )
            .is_err(),
        "a fourcc no card knows is refused"
    );
}

#[test]
fn a_dmabuf_taken_in_leaves_the_handle_held_on_the_card_alone() {
    let (device, _) = device();
    let swapchain = Swapchain::new(&device, (320, 200), XR24, None)
        .expect("buffers made to stand for a client's");
    let exported = swapchain.slot(0).planes().expect("exported");
    let planes: Vec<DmabufPlane<'_>> = exported
        .iter()
        .map(|plane| DmabufPlane {
            fd: plane.fd.as_fd(),
            offset: plane.offset,
            stride: plane.stride,
        })
        .collect();
    // Held as the GPU drivers hold the buffers they draw.
    let held = device
        .card()
        .prime_fd_to_buffer(planes[0].fd)
        .expect("a handle of the buffer");
    let framebuffer = device
        .framebuffer((320, 200), XR24, swapchain.format().modifier, &planes)
        .expect("a framebuffer of the dmabuf");
    drop(framebuffer);
    device
        .card()
        .close_buffer(held)
        .expect("the handle held is still there");
}

#[test]
fn the_formats_a_plane_flips_to_at_once_are_among_those_it_shows() {
    let (device, name) = device();
    let objects = device.objects().expect("the card reads");
    for plane in &objects.planes {
        let Some(at_once) = &plane.async_formats else {
            continue;
        };
        for &format in at_once {
            assert!(
                plane.takes(format),
                "{name}: plane {:?} flips at once to {format:?}, which it does not show",
                plane.handle
            );
            assert!(plane.flips_at_once(format));
        }
    }
}
