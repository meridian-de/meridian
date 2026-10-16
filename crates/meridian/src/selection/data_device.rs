//! `wl_data_device`: the clipboard for the client with the keyboard, and
//! drags.

use std::sync::Arc;

use smithay::{
    reexports::wayland_server::{
        Client, DataInit, DisplayHandle, New, Resource, WEnum,
        backend::ClientId,
        protocol::{
            wl_data_device::{self, WlDataDevice},
            wl_data_device_manager::{self, DndAction, WlDataDeviceManager},
            wl_data_offer::{self, WlDataOffer},
            wl_data_source::{self, WlDataSource},
        },
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::{Holder, Offered, SelectionOffer, Slot};
use crate::{seat::serials, state::State, xwayland::wm::Selection};

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WlDataDeviceManager, _>(4, ManagerGlobal);
}

/// Tells `device` of the clipboard, or that it is empty.
pub fn offer_selection(display: &DisplayHandle, device: &WlDataDevice, slot: &Slot) {
    let offer = SelectionOffer::of(Selection::Clipboard, slot).and_then(|offer| {
        let mime_types = Arc::clone(&offer.mime_types);
        let client = device.client()?;
        let resource = client
            .create_resource::<WlDataOffer, _, State>(display, device.version(), offer)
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

impl GlobalDispatch2<WlDataDeviceManager, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WlDataDeviceManager>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<WlDataDeviceManager, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &WlDataDeviceManager,
        request: wl_data_device_manager::Request,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_data_device_manager::Request::CreateDataSource { id } => {
                data_init.init(id, Offered::default());
            }
            wl_data_device_manager::Request::GetDataDevice { id, seat: _ } => {
                let device = data_init.init(id, DataDevice);
                let selections = &mut state.selections;
                if selections.focused(&device) {
                    offer_selection(display, &device, &selections.clipboard);
                }
                selections.data_devices.push(device);
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct DataDevice;

impl Dispatch2<WlDataDevice, State> for DataDevice {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WlDataDevice,
        request: wl_data_device::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_data_device::Request::StartDrag {
                source,
                origin,
                icon,
                serial,
            } => state.start_drag(resource, source, &origin, icon, serial.into()),
            wl_data_device::Request::SetSelection { source, serial } => {
                // Only the client with the keyboard, for input it was sent.
                if !state.selections.focused(resource) || !serials::sent(resource, serial.into()) {
                    if let Some(source) = source {
                        source.cancelled();
                    }
                    return;
                }
                let source = match source {
                    Some(source) => {
                        let offered = source.data::<Offered>().expect("a data source's types");
                        if offered.lock().actions.is_some() {
                            source.post_error(
                                wl_data_source::Error::InvalidSource,
                                "a drag's source cannot be the clipboard",
                            );
                            return;
                        }
                        // Used before, against the protocol: clients do it,
                        // so it is let be.
                        let (mime_types, _) = offered.use_up();
                        Some((Holder::Data(source), mime_types))
                    }
                    None => None,
                };
                state.client_set_selection(Selection::Clipboard, source);
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &WlDataDevice) {
        state
            .selections
            .data_devices
            .retain(|device| device != resource);
    }
}

impl Dispatch2<WlDataSource, State> for Offered {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WlDataSource,
        request: wl_data_source::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_data_source::Request::Offer { mime_type } => {
                self.add(mime_type);
            }
            wl_data_source::Request::SetActions { dnd_actions } => {
                let WEnum::Value(actions) = dnd_actions else {
                    resource.post_error(
                        wl_data_source::Error::InvalidActionMask,
                        "unknown drag actions",
                    );
                    return;
                };
                let mut offering = self.lock();
                if offering.used || offering.actions.is_some() {
                    resource.post_error(
                        wl_data_source::Error::InvalidSource,
                        "drag actions are set once, before the drag",
                    );
                    return;
                }
                offering.actions = Some(actions);
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &WlDataSource) {
        state.source_gone(&Holder::Data(resource.clone()));
        state.drag_source_gone(resource);
    }
}

impl Dispatch2<WlDataOffer, State> for SelectionOffer {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WlDataOffer,
        request: wl_data_offer::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_data_offer::Request::Receive { mime_type, fd } => {
                state.receive_selection(self, mime_type, fd);
            }
            wl_data_offer::Request::Finish => resource.post_error(
                wl_data_offer::Error::InvalidFinish,
                "the clipboard is no drag to finish",
            ),
            wl_data_offer::Request::SetActions { .. } => resource.post_error(
                wl_data_offer::Error::InvalidOffer,
                "the clipboard has no drag actions",
            ),
            _ => {}
        }
    }
}

/// The actions a data source offers for a drag: copy alone for one older
/// than drag actions.
pub fn source_actions(source: &WlDataSource) -> DndAction {
    if source.version() < 3 {
        return DndAction::Copy;
    }
    source
        .data::<Offered>()
        .and_then(|offered| offered.lock().actions)
        .unwrap_or(DndAction::empty())
}
