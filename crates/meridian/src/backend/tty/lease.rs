//! Displays not for the desktop, as a VR headset's, lent to the client that
//! asks for them over wp-drm-lease: the connector with a CRTC and a primary
//! plane of its own, until the client gives them back. Only clients outside
//! a sandbox see the offer, as a lease hands over the display whole.

use std::{
    fs::File,
    os::fd::{AsFd, OwnedFd},
    path::{Path, PathBuf},
    sync::Mutex,
};

use meridian_kms::{
    Card,
    drm::{
        Device as _,
        control::{Device as _, LeaseId, RawResourceHandle, connector, crtc, plane},
    },
};
use smithay::{
    reexports::{
        wayland_protocols::wp::drm_lease::v1::server::{
            wp_drm_lease_connector_v1::{self, WpDrmLeaseConnectorV1},
            wp_drm_lease_device_v1::{self, WpDrmLeaseDeviceV1},
            wp_drm_lease_request_v1::{self, WpDrmLeaseRequestV1},
            wp_drm_lease_v1::{self, WpDrmLeaseV1},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource, Weak, backend::ClientId},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};
use tracing::{info, warn};

use crate::{security::unsandboxed, state::State};

pub(super) struct Leases {
    display: DisplayHandle,
    path: PathBuf,
    devices: Vec<WpDrmLeaseDeviceV1>,
    offers: Vec<Offer>,
    given: Vec<Given>,
}

struct Offer {
    connector: connector::Handle,
    name: String,
    description: String,
    objects: Vec<WpDrmLeaseConnectorV1>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Lendable {
    pub connector: connector::Handle,
    pub name: String,
    pub description: String,
}

pub(super) struct Given {
    lessee: LeaseId,
    pub connectors: Vec<connector::Handle>,
    pub crtcs: Vec<crtc::Handle>,
    pub planes: Vec<plane::Handle>,
    lease: Weak<WpDrmLeaseV1>,
}

impl Leases {
    /// Offers the displays of the card at `path` to clients outside a
    /// sandbox.
    pub fn new(display: &DisplayHandle, path: &Path) -> Self {
        display.create_global::<State, WpDrmLeaseDeviceV1, _>(1, DeviceGlobal);
        Self {
            display: display.clone(),
            path: path.to_owned(),
            devices: Vec::new(),
            offers: Vec::new(),
            given: Vec::new(),
        }
    }

    pub fn given(&self) -> &[Given] {
        &self.given
    }

    /// Offers `lendable` and nothing else: offers not in it are withdrawn,
    /// and clients are told of those new to it.
    pub fn offer(&mut self, lendable: &[Lendable]) {
        let mut changed = false;
        self.offers.retain(|offer| {
            let kept = lendable
                .iter()
                .any(|lendable| lendable.connector == offer.connector);
            if !kept {
                for object in &offer.objects {
                    object.withdrawn();
                }
                changed = true;
            }
            kept
        });
        for lendable in lendable {
            if self
                .offers
                .iter()
                .any(|offer| offer.connector == lendable.connector)
            {
                continue;
            }
            info!(
                name = lendable.name,
                description = lendable.description,
                "a display not for the desktop is offered to clients"
            );
            let mut offer = Offer {
                connector: lendable.connector,
                name: lendable.name.clone(),
                description: lendable.description.clone(),
                objects: Vec::new(),
            };
            for device in &self.devices {
                tell(&self.display, device, &mut offer);
            }
            self.offers.push(offer);
            changed = true;
        }
        if changed {
            for device in &self.devices {
                device.done();
            }
        }
    }

    /// Ends the leases of `card` holding any of `connectors`, taking back
    /// what they hold.
    pub fn revoke(&mut self, card: &Card, connectors: &[connector::Handle]) {
        self.given.retain(|given| {
            let kept = !given
                .connectors
                .iter()
                .any(|connector| connectors.contains(connector));
            if !kept {
                end(card, given);
            }
            kept
        });
    }

    fn given_back(&mut self, card: &Card, lease: &WpDrmLeaseV1) {
        self.given.retain(|given| {
            let kept = given.lease != *lease;
            if !kept {
                end(card, given);
            }
            kept
        });
    }

    fn reader(&self) -> std::io::Result<OwnedFd> {
        let file = File::options().read(true).write(true).open(&self.path)?;
        // Opened while nobody is master, it would be.
        let reader = Reader(file);
        let _ = reader.release_master_lock();
        Ok(OwnedFd::from(reader.0))
    }
}

fn end(card: &Card, given: &Given) {
    // A client that closed its descriptor ended the lease itself.
    if let Err(error) = card.revoke_lease(given.lessee)
        && error.raw_os_error() != Some(libc::ENOENT)
    {
        warn!("a lease of {:?} stays: {error}", given.connectors);
    }
    if let Ok(lease) = given.lease.upgrade() {
        lease.finished();
    }
}

fn tell(display: &DisplayHandle, device: &WpDrmLeaseDeviceV1, offer: &mut Offer) {
    let Some(client) = device.client() else {
        return;
    };
    let Ok(object) = client.create_resource::<WpDrmLeaseConnectorV1, _, State>(
        display,
        device.version(),
        ConnectorData(offer.connector),
    ) else {
        return;
    };
    device.connector(&object);
    object.name(offer.name.clone());
    object.description(offer.description.clone());
    object.connector_id(u32::from(offer.connector));
    object.done();
    offer.objects.push(object);
}

struct Reader(File);

impl AsFd for Reader {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl meridian_kms::drm::Device for Reader {}

impl super::Tty {
    fn lend(&mut self, connectors: &[connector::Handle], lease: &WpDrmLeaseV1) {
        let lent = self.lent_objects(connectors).and_then(|(crtcs, planes)| {
            let objects: Vec<RawResourceHandle> = connectors
                .iter()
                .map(|&handle| handle.into())
                .chain(crtcs.iter().map(|&handle| handle.into()))
                .chain(planes.iter().map(|&handle| handle.into()))
                .collect();
            match self
                .device
                .card()
                .create_lease(&objects, libc::O_CLOEXEC.cast_unsigned())
            {
                Ok((lessee, fd)) => Some((lessee, fd, crtcs, planes)),
                Err(error) => {
                    warn!("{connectors:?} cannot be lent: {error}");
                    None
                }
            }
        });
        let Some((lessee, fd, crtcs, planes)) = lent else {
            lease.finished();
            return;
        };
        info!("{connectors:?} lent to a client");
        lease.lease_fd(fd.as_fd());
        self.leases.given.push(Given {
            lessee,
            connectors: connectors.to_vec(),
            crtcs,
            planes,
            lease: lease.downgrade(),
        });
        let lendable: Vec<Lendable> = self
            .leases
            .offers
            .iter()
            .filter(|offer| !connectors.contains(&offer.connector))
            .map(|offer| Lendable {
                connector: offer.connector,
                name: offer.name.clone(),
                description: offer.description.clone(),
            })
            .collect();
        self.leases.offer(&lendable);
    }

    fn lent_objects(
        &self,
        connectors: &[connector::Handle],
    ) -> Option<(Vec<crtc::Handle>, Vec<plane::Handle>)> {
        let objects = self
            .device
            .objects()
            .inspect_err(|error| warn!("cannot list the displays to lend: {error}"))
            .ok()?;
        let mut free = self.free_crtcs(&objects);
        let (mut crtcs, mut planes) = (Vec::new(), Vec::new());
        for handle in connectors {
            if !self
                .leases
                .offers
                .iter()
                .any(|offer| offer.connector == *handle)
            {
                return None;
            }
            let connector = objects
                .connectors
                .iter()
                .find(|connector| connector.handle == *handle)?;
            let at = free
                .iter()
                .position(|(crtc, _)| connector.possible_crtcs & crtc.bit() != 0)?;
            let (crtc, plane) = free.remove(at);
            free.retain(|(_, other)| *other != plane);
            crtcs.push(crtc.handle);
            planes.push(plane);
        }
        Some((crtcs, planes))
    }
}

#[derive(Debug)]
struct DeviceGlobal;

impl GlobalDispatch2<WpDrmLeaseDeviceV1, State> for DeviceGlobal {
    fn bind(
        &self,
        state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpDrmLeaseDeviceV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let device = data_init.init(resource, DeviceData);
        let Some(tty) = state.tty() else {
            return;
        };
        let leases = &mut tty.leases;
        match leases.reader() {
            Ok(fd) => device.drm_fd(fd.as_fd()),
            Err(error) => warn!("a client cannot read the card: {error}"),
        }
        for offer in &mut leases.offers {
            tell(&leases.display, &device, offer);
        }
        device.done();
        leases.devices.push(device);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct DeviceData;

impl Dispatch2<WpDrmLeaseDeviceV1, State> for DeviceData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WpDrmLeaseDeviceV1,
        request: wp_drm_lease_device_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wp_drm_lease_device_v1::Request::CreateLeaseRequest { id } => {
                data_init.init(id, RequestData::default());
            }
            wp_drm_lease_device_v1::Request::Release => {
                if let Some(tty) = state.tty() {
                    tty.leases.devices.retain(|device| device != resource);
                }
                resource.released();
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &WpDrmLeaseDeviceV1) {
        if let Some(tty) = state.tty() {
            tty.leases.devices.retain(|device| device != resource);
        }
    }
}

#[derive(Debug)]
struct ConnectorData(connector::Handle);

impl Dispatch2<WpDrmLeaseConnectorV1, State> for ConnectorData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpDrmLeaseConnectorV1,
        _request: wp_drm_lease_connector_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &WpDrmLeaseConnectorV1) {
        if let Some(tty) = state.tty() {
            for offer in &mut tty.leases.offers {
                offer.objects.retain(|object| object != resource);
            }
        }
    }
}

#[derive(Debug, Default)]
struct RequestData(Mutex<Vec<connector::Handle>>);

impl Dispatch2<WpDrmLeaseRequestV1, State> for RequestData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WpDrmLeaseRequestV1,
        request: wp_drm_lease_request_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let mut asked = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match request {
            wp_drm_lease_request_v1::Request::RequestConnector { connector } => {
                let Some(ConnectorData(handle)) = connector.data::<ConnectorData>() else {
                    return;
                };
                if asked.contains(handle) {
                    resource.post_error(
                        wp_drm_lease_request_v1::Error::DuplicateConnector,
                        "the connector was asked for already",
                    );
                    return;
                }
                asked.push(*handle);
            }
            wp_drm_lease_request_v1::Request::Submit { id } => {
                if asked.is_empty() {
                    resource.post_error(
                        wp_drm_lease_request_v1::Error::EmptyLease,
                        "a lease of no connector",
                    );
                    return;
                }
                let lease = data_init.init(id, LeaseData);
                match state.tty() {
                    Some(tty) => tty.lend(&asked, &lease),
                    None => lease.finished(),
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct LeaseData;

impl Dispatch2<WpDrmLeaseV1, State> for LeaseData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpDrmLeaseV1,
        _request: wp_drm_lease_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &WpDrmLeaseV1) {
        let Some(tty) = state.tty() else {
            return;
        };
        let card = std::sync::Arc::clone(tty.device.card());
        tty.leases.given_back(&card, resource);
        state.tty_scan();
    }
}
