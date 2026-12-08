use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, anyhow};
use libdisplay_info::info::Info;
use meridian_kms::{
    self as kms, Connector, Crtc, Objects, Plane,
    drm::{
        control::{ModeTypeFlags, PlaneType, connector, crtc, plane},
        node::{DrmNode, NodeType},
    },
};
use tracing::{info, warn};

use super::super::signal;
use super::{
    TEN_BIT_FORMATS, Tty,
    color::adopt,
    committer::Committer,
    fourccs_for,
    lease::Lendable,
    overlay::{AssignedZpos, Overlay, Zpos, choose_zpos},
    screen::{Screen, ScreenHdr},
};
use crate::{
    geometry::Transform,
    outputs::{Mode, Output, PhysicalProperties},
};

impl Tty {
    fn connect(&mut self, objects: &Objects, connector: &Connector, crtc: &Crtc) -> Option<Output> {
        let name = connector.name.clone();
        if connector.non_desktop() {
            info!(
                name,
                "a display not for the desktop is left for clients to lease"
            );
            return None;
        }
        let plane = self.primary_plane(objects, crtc)?;
        let modes = &connector.modes;
        let shown = (connector.crtc == Some(crtc.handle))
            .then_some(crtc.mode)
            .flatten();
        let preferred = modes
            .iter()
            .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
            .or_else(|| modes.first())
            .copied()?;
        // The shown mode itself, since a listed twin can differ in flags
        // enough to need a modeset.
        let initial = shown
            .filter(|&shown| {
                modes
                    .iter()
                    .any(|&mode| Mode::from(mode) == Mode::from(shown))
            })
            .unwrap_or(preferred);
        let info = signal::display_info(&self.device, connector);
        let (make, product, serial) = info
            .as_ref()
            .map(|info| (info.make(), info.model(), info.serial()))
            .unwrap_or_default();
        let named = |text: Option<String>| text.unwrap_or_else(|| "Unknown".to_owned());
        let (width, height) = connector.size.unwrap_or((0, 0));
        let output = Output::new(
            name,
            PhysicalProperties {
                size: (width.cast_signed(), height.cast_signed()).into(),
                subpixel: connector.subpixel.into(),
                make: named(make),
                model: named(product),
                serial_number: named(serial),
            },
        );
        for &mode in modes {
            output.add_mode(mode.into());
        }
        output.set_preferred(preferred.into());
        output.change_current_state(Some(initial.into()), Some(Transform::Normal), None, None);
        let left_lit = objects
            .planes
            .iter()
            .filter(|lit| {
                lit.handle != plane.handle
                    && lit.crtc == Some(crtc.handle)
                    && lit.framebuffer.is_some()
            })
            .cloned()
            .collect();
        let mut screen = Screen::new(
            output.clone(),
            (connector.clone(), crtc.clone(), plane),
            left_lit,
            initial,
            longest_wait(info.as_ref()),
            self.committer(crtc),
        );
        let takes_ten = info.as_ref().is_some_and(takes_ten_bits);
        let ask = self.session.is_active();
        if let Err(error) =
            screen.make_swapchain(&self.device, &mut self.gpu, fourccs_for(takes_ten), ask)
        {
            warn!("{} cannot be driven: {error:#}", output.name());
            return None;
        }
        screen.ten_bit = (takes_ten
            && screen
                .fourcc()
                .is_some_and(|fourcc| TEN_BIT_FORMATS[..2].contains(&fourcc)))
        .then_some(true);
        screen.hdr = screen
            .ten_bit
            .and(info.as_ref())
            .and_then(|info| signal::hdr_info(info, connector))
            .map(|info| ScreenHdr {
                info,
                peak: None,
                on: false,
                picture: 1.0,
            });
        screen.scanout = self
            .gpu
            .scanout_feedback(self.card, &screen.plane_formats());
        if let Some(plane) = cursor_plane(objects, crtc, &self.screens) {
            screen.take_cursor_plane(&self.device, &mut self.gpu, plane);
        }
        // One each, for every display to have one where the card has few.
        if let Some((plane, zpos)) = overlay_plane(objects, crtc, &screen, &self.screens) {
            screen.overlays.push(Overlay::new(plane, zpos));
        }
        adopt(&mut screen, self.sdr_white, self.warmth);
        self.screens.push(screen);
        Some(output)
    }

    fn committer(&self, crtc: &Crtc) -> Committer {
        Committer::new(
            Arc::clone(self.device.card()),
            crtc.handle,
            self.failed.clone(),
        )
    }

    fn disconnect(&mut self, index: usize) -> Output {
        let mut screen = self.screens.remove(index);
        // Its CRTC is let go of before the framebuffers it shows go.
        if self.session.is_active()
            && let Err(error) = screen.turn_off(&self.device)
        {
            warn!("{} did not turn off: {error}", screen.output.name());
        }
        for capture in screen.captures {
            capture.fail("the output is gone");
        }
        screen.output
    }

    pub(super) fn scan(&mut self) -> (Vec<Output>, Vec<Output>) {
        let mut objects = match self.device.objects() {
            Ok(objects) => objects,
            Err(error) => {
                warn!("cannot list the displays: {error}");
                return (Vec::new(), Vec::new());
            }
        };
        let mut unplugged = Vec::new();
        let mut index = 0;
        while index < self.screens.len() {
            let handle = self.screens[index].connector.handle;
            let connected = objects
                .connectors
                .iter()
                .any(|connector| connector.handle == handle && connector.connected);
            if connected {
                index += 1;
            } else {
                unplugged.push(self.disconnect(index));
            }
        }
        self.lend_out(&objects);
        for connector in &mut objects.connectors {
            let driven = self
                .screens
                .iter()
                .any(|screen| screen.connector.handle == connector.handle);
            if !connector.connected || connector.non_desktop() || driven {
                continue;
            }
            match self.device.probe_modes(connector.handle) {
                Ok(modes) if !modes.is_empty() => connector.modes = modes,
                Ok(_) => {}
                Err(error) => warn!("{} keeps the modes last probed: {error}", connector.name),
            }
        }
        let undriven: Vec<&Connector> = objects
            .connectors
            .iter()
            .filter(|connector| {
                connector.connected
                    && !connector.non_desktop()
                    && !self
                        .screens
                        .iter()
                        .any(|screen| screen.connector.handle == connector.handle)
            })
            .collect();
        let lent: Vec<crtc::Handle> = self
            .leases
            .given()
            .iter()
            .flat_map(|given| given.crtcs.iter().copied())
            .collect();
        let taken = self
            .screens
            .iter()
            .map(|screen| &screen.crtc)
            .chain(
                objects
                    .crtcs
                    .iter()
                    .filter(|crtc| lent.contains(&crtc.handle)),
            )
            .fold(0, |taken, crtc| taken | crtc.bit());
        let with_plane = objects
            .crtcs
            .iter()
            .filter(|crtc| self.primary_plane(&objects, crtc).is_some())
            .fold(0, |crtcs, crtc| crtcs | crtc.bit());
        let possible: Vec<u32> = undriven
            .iter()
            .map(|connector| connector.possible_crtcs & with_plane)
            .collect();
        let current: Vec<Option<usize>> = undriven
            .iter()
            .map(|connector| {
                let crtc = connector.crtc?;
                objects.crtcs.iter().position(|known| known.handle == crtc)
            })
            .collect();
        let mut plugged = Vec::new();
        for (connector, crtc) in kms::pair(&possible, &current, taken) {
            plugged.extend(self.connect(&objects, undriven[connector], &objects.crtcs[crtc]));
        }
        (plugged, unplugged)
    }

    fn lend_out(&mut self, objects: &Objects) {
        let gone: Vec<connector::Handle> = self
            .leases
            .given()
            .iter()
            .flat_map(|given| given.connectors.iter().copied())
            .filter(|handle| {
                !objects
                    .connectors
                    .iter()
                    .any(|connector| connector.handle == *handle && connector.connected)
            })
            .collect();
        self.leases.revoke(self.device.card(), &gone);
        let lendable: Vec<Lendable> = objects
            .connectors
            .iter()
            .filter(|connector| {
                self.session.is_active()
                    && connector.connected
                    && connector.non_desktop()
                    && !self
                        .leases
                        .given()
                        .iter()
                        .any(|given| given.connectors.contains(&connector.handle))
            })
            .map(|connector| Lendable {
                connector: connector.handle,
                name: connector.name.clone(),
                description: signal::display_info(&self.device, connector)
                    .and_then(|info| Some(format!("{} {}", info.make()?, info.model()?)))
                    .unwrap_or_else(|| connector.name.clone()),
            })
            .collect();
        self.leases.offer(&lendable);
    }

    fn primary_plane(&self, objects: &Objects, crtc: &Crtc) -> Option<Plane> {
        objects
            .planes
            .iter()
            .find(|plane| {
                plane.kind == PlaneType::Primary
                    && plane.shows_on(crtc)
                    && !self
                        .screens
                        .iter()
                        .any(|screen| screen.plane.handle == plane.handle)
                    && !self
                        .leases
                        .given()
                        .iter()
                        .any(|given| given.planes.contains(&plane.handle))
            })
            .cloned()
    }

    pub(super) fn free_crtcs<'a>(&self, objects: &'a Objects) -> Vec<(&'a Crtc, plane::Handle)> {
        objects
            .crtcs
            .iter()
            .filter(|crtc| {
                !self
                    .screens
                    .iter()
                    .any(|screen| screen.crtc.handle == crtc.handle)
                    && !self
                        .leases
                        .given()
                        .iter()
                        .any(|given| given.crtcs.contains(&crtc.handle))
            })
            .filter_map(|crtc| Some((crtc, self.primary_plane(objects, crtc)?.handle)))
            .collect()
    }
}

fn cursor_plane(objects: &Objects, crtc: &Crtc, screens: &[Screen]) -> Option<Plane> {
    objects
        .planes
        .iter()
        .find(|plane| {
            plane.kind == PlaneType::Cursor
                && plane.shows_on(crtc)
                && !screens.iter().any(|screen| {
                    screen
                        .cursor
                        .as_ref()
                        .is_some_and(|cursor| cursor.plane.handle == plane.handle)
                })
        })
        .cloned()
}

fn overlay_plane(
    objects: &Objects,
    crtc: &Crtc,
    screen: &Screen,
    screens: &[Screen],
) -> Option<(Plane, AssignedZpos)> {
    let primary_zpos = Zpos::of(&screen.plane)?;
    let cursor_zpos = screen.cursor.as_ref().and_then(|c| Zpos::of(&c.plane));
    let index = screen.overlays.len() as u64;
    objects.planes.iter().find_map(|plane| {
        if plane.kind != PlaneType::Overlay || !plane.shows_on(crtc) {
            return None;
        }
        let taken = screens.iter().any(|seen| {
            seen.overlays
                .iter()
                .any(|overlay| overlay.plane.handle == plane.handle)
        });
        if taken {
            return None;
        }
        let zpos = choose_zpos(Zpos::of(plane)?, primary_zpos, cursor_zpos, index)?;
        Some((plane.clone(), zpos))
    })
}

pub(super) fn gpu_path(seat: &str) -> anyhow::Result<PathBuf> {
    let cards = seat_cards(seat).context("looking for the seat's GPUs")?;
    let boots = |card: &udev::Device| {
        card.parent_with_subsystem("pci")
            .ok()
            .flatten()
            .and_then(|pci| pci.attribute_value("boot_vga").map(|boot| boot == "1"))
            .unwrap_or(false)
    };
    if let Some(path) = cards
        .iter()
        .filter(|card| boots(card))
        .find_map(udev::Device::devnode)
    {
        return Ok(path.to_owned());
    }
    let mut paths: Vec<PathBuf> = cards
        .iter()
        .filter_map(|card| card.devnode().map(Path::to_owned))
        .collect();
    paths.sort();
    let primary = |path: &&PathBuf| {
        DrmNode::from_path(path)
            .ok()
            .filter(|node| node.ty() == NodeType::Primary)
    };
    paths
        .iter()
        .filter_map(|path| Some((path, primary(&path)?)))
        .find(|(_, node)| {
            node.node_with_type(NodeType::Render)
                .is_some_and(|render| render.is_ok())
        })
        .map(|(path, _)| path)
        .or_else(|| paths.iter().find(|path| primary(path).is_some()))
        .cloned()
        .ok_or_else(|| anyhow!("the seat {seat} has no GPU"))
}

fn seat_cards(seat: &str) -> std::io::Result<Vec<udev::Device>> {
    let mut enumerator = udev::Enumerator::new()?;
    enumerator.match_subsystem("drm")?;
    enumerator.match_sysname("card[0-9]*")?;
    Ok(enumerator
        .scan_devices()?
        .filter(|card| {
            card.property_value("ID_SEAT")
                .map_or(seat == "seat0", |id| id == seat)
        })
        .collect())
}

/// One period at the display's lowest VRR rate from its EDID plus 2 Hz of
/// margin, at most 1/30 s.
fn longest_wait(info: Option<&Info>) -> Duration {
    let lowest = info.and_then(|info| {
        info.edid()?
            .display_descriptors()
            .iter()
            .find_map(libdisplay_info::edid::DisplayDescriptorRef::range_limits)
            .map(|limits| limits.min_vert_rate_hz)
    });
    let hertz = lowest
        .filter(|&hertz| hertz > 0)
        .map_or(30, |hertz| (hertz + 2).max(30));
    Duration::from_secs(1) / hertz.cast_unsigned()
}

fn takes_ten_bits(info: &Info) -> bool {
    info.edid()
        .and_then(|edid| edid.video_input_digital()?.color_bit_depth)
        .is_some_and(|bits| bits >= 10)
}
