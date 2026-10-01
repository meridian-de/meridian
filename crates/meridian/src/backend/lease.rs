//! Displays not for the desktop, as a VR headset's, lent to the client that
//! asks for them over wp-drm-lease: the connector with a CRTC and a primary
//! plane of its own, until the client gives them back.

use smithay::{
    backend::drm::DrmNode,
    reexports::{drm::control::connector, wayland_server::DisplayHandle},
    wayland::drm_lease::{
        DrmLease, DrmLeaseBuilder, DrmLeaseHandler, DrmLeaseRequest, DrmLeaseState, LeaseRejected,
    },
};
use smithay_drm_extras::display_info;
use tracing::{info, warn};

use super::{Backend, tty::Tty};
use crate::{security::unsandboxed, state::State};

/// What of the GPU is lent out.
pub struct Leases {
    state: DrmLeaseState,
    given: Vec<DrmLease>,
}

impl Leases {
    /// Offers the displays of the GPU at `node` to clients outside a
    /// sandbox: a headset hands a client the whole display.
    pub fn new(display: &DisplayHandle, node: &DrmNode) -> Option<Self> {
        DrmLeaseState::new_with_filter::<State, _>(display, node, unsandboxed)
            .inspect_err(|error| warn!("no displays can be lent: {error}"))
            .ok()
            .map(|state| Self {
                state,
                given: Vec::new(),
            })
    }
}

impl Tty {
    pub(super) fn offer(&mut self, connector: &connector::Info, name: String) {
        let Some(leases) = &mut self.leases else {
            return;
        };
        let description = display_info::for_connector(self.outputs.device(), connector.handle())
            .and_then(|info| Some(format!("{} {}", info.make()?, info.model()?)))
            .unwrap_or_else(|| name.clone());
        info!(
            name,
            description, "a display not for the desktop is offered to clients"
        );
        leases
            .state
            .add_connector::<State>(connector.handle(), name, description);
    }

    pub(super) fn withdraw(&mut self, connector: connector::Handle) {
        if let Some(leases) = &mut self.leases {
            leases.state.withdraw_connector(connector);
            leases
                .given
                .retain(|lease| !lease.connectors().any(|&lent| lent == connector));
        }
    }

    pub(super) fn hold_leases(&mut self, held: bool) {
        if let Some(leases) = &mut self.leases {
            if held {
                leases.state.suspend();
            } else {
                leases.state.resume::<State>();
            }
        }
    }
}

impl State {
    fn leasing_tty(&mut self) -> &mut Tty {
        match &mut self.backend {
            Backend::Tty(tty) => tty,
            Backend::Headless(_) | Backend::Nested(_) => {
                unreachable!("displays are lent only from a seat's GPU")
            }
        }
    }
}

impl DrmLeaseHandler for State {
    fn drm_lease_state(&mut self, _node: DrmNode) -> &mut DrmLeaseState {
        &mut self
            .leasing_tty()
            .leases
            .as_mut()
            .expect("displays are lent only once offered")
            .state
    }

    fn lease_request(
        &mut self,
        _node: DrmNode,
        request: DrmLeaseRequest,
    ) -> Result<DrmLeaseBuilder, LeaseRejected> {
        let tty = self.leasing_tty();
        let device = tty.outputs.device();
        let mut builder = DrmLeaseBuilder::new(device);
        for connector in request.connectors {
            let crtc = tty
                .scanner
                .crtcs()
                .find(|(info, _)| info.handle() == connector)
                .map(|(_, crtc)| crtc)
                .ok_or_else(LeaseRejected::default)?;
            let planes = device.planes(&crtc).map_err(LeaseRejected::with_cause)?;
            let (plane, claim) = planes
                .primary
                .iter()
                .find_map(|plane| Some((plane.handle, device.claim_plane(plane.handle, crtc)?)))
                .ok_or_else(LeaseRejected::default)?;
            builder.add_connector(connector);
            builder.add_crtc(crtc);
            builder.add_plane(plane, claim);
        }
        Ok(builder)
    }

    fn new_active_lease(&mut self, _node: DrmNode, lease: DrmLease) {
        if let Some(leases) = &mut self.leasing_tty().leases {
            leases.given.push(lease);
        }
    }

    fn lease_destroyed(&mut self, _node: DrmNode, lease_id: u32) {
        if let Some(leases) = &mut self.leasing_tty().leases {
            leases.given.retain(|lease| lease.id() != lease_id);
        }
    }
}
