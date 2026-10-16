//! zwp-primary-selection: what was last selected, pasted with a middle
//! click, for the client with the keyboard.

use std::sync::Arc;

use smithay::{
    reexports::{
        wayland_protocols::wp::primary_selection::zv1::server::{
            zwp_primary_selection_device_manager_v1::{self, ZwpPrimarySelectionDeviceManagerV1},
            zwp_primary_selection_device_v1::{self, ZwpPrimarySelectionDeviceV1},
            zwp_primary_selection_offer_v1::{self, ZwpPrimarySelectionOfferV1},
            zwp_primary_selection_source_v1::{self, ZwpPrimarySelectionSourceV1},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::{Holder, Offered, SelectionOffer, Slot};
use crate::{seat::serials, state::State, xwayland::wm::Selection};

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpPrimarySelectionDeviceManagerV1, _>(1, ManagerGlobal);
}

/// Tells `device` of the primary selection, or that it is empty.
pub fn offer_selection(display: &DisplayHandle, device: &ZwpPrimarySelectionDeviceV1, slot: &Slot) {
    let offer = SelectionOffer::of(Selection::Primary, slot).and_then(|offer| {
        let mime_types = Arc::clone(&offer.mime_types);
        let client = device.client()?;
        let resource = client
            .create_resource::<ZwpPrimarySelectionOfferV1, _, State>(
                display,
                device.version(),
                offer,
            )
            .ok()?;
        device.data_offer(&resource);
        for mime_type in mime_types.iter() {
            resource.offer(mime_type.clone());
        }
        Some(resource)
    });
    device.selection(offer.as_ref());
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ZwpPrimarySelectionDeviceManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpPrimarySelectionDeviceManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<ZwpPrimarySelectionDeviceManagerV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpPrimarySelectionDeviceManagerV1,
        request: zwp_primary_selection_device_manager_v1::Request,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            zwp_primary_selection_device_manager_v1::Request::CreateSource { id } => {
                data_init.init(id, Offered::default());
            }
            zwp_primary_selection_device_manager_v1::Request::GetDevice { id, seat: _ } => {
                let device = data_init.init(id, PrimaryDevice);
                let selections = &mut state.selections;
                if selections.focused(&device) {
                    offer_selection(display, &device, &selections.primary);
                }
                selections.primary_devices.push(device);
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct PrimaryDevice;

impl Dispatch2<ZwpPrimarySelectionDeviceV1, State> for PrimaryDevice {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwpPrimarySelectionDeviceV1,
        request: zwp_primary_selection_device_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let zwp_primary_selection_device_v1::Request::SetSelection { source, serial } = request {
            // Only the client with the keyboard, for input it was sent.
            if !state.selections.focused(resource) || !serials::sent(resource, serial.into()) {
                if let Some(source) = source {
                    source.cancelled();
                }
                return;
            }
            // Used before, against the protocol: clients do it, so it is let
            // be.
            let source = source.map(|source| {
                let (mime_types, _) = source
                    .data::<Offered>()
                    .expect("a primary source's types")
                    .use_up();
                (Holder::Primary(source), mime_types)
            });
            state.client_set_selection(Selection::Primary, source);
        }
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &ZwpPrimarySelectionDeviceV1,
    ) {
        state
            .selections
            .primary_devices
            .retain(|device| device != resource);
    }
}

impl Dispatch2<ZwpPrimarySelectionSourceV1, State> for Offered {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpPrimarySelectionSourceV1,
        request: zwp_primary_selection_source_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let zwp_primary_selection_source_v1::Request::Offer { mime_type } = request {
            self.add(mime_type);
        }
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &ZwpPrimarySelectionSourceV1,
    ) {
        state.source_gone(&Holder::Primary(resource.clone()));
    }
}

impl Dispatch2<ZwpPrimarySelectionOfferV1, State> for SelectionOffer {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpPrimarySelectionOfferV1,
        request: zwp_primary_selection_offer_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let zwp_primary_selection_offer_v1::Request::Receive { mime_type, fd } = request {
            state.receive_selection(self, mime_type, fd);
        }
    }
}
