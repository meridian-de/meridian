//! ext-data-control, and wlr-data-control for clipboard managers that
//! predate it: the clipboard and the primary selection read and set
//! without the keyboard, as clipboard managers and the portal do. Only
//! clients outside a sandbox see them.

use std::sync::Arc;

use smithay::{
    reexports::{
        wayland_protocols::ext::data_control::v1::server::{
            ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
            ext_data_control_manager_v1::{self, ExtDataControlManagerV1},
            ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
            ext_data_control_source_v1::{self, ExtDataControlSourceV1},
        },
        wayland_protocols_wlr::data_control::v1::server::{
            zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
            zwlr_data_control_manager_v1::{self, ZwlrDataControlManagerV1},
            zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
            zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::{Holder, Offered, SelectionOffer, Slot};
use crate::{security::unsandboxed, state::State, xwayland::wm::Selection};

pub fn create_globals(display: &DisplayHandle) {
    display.create_global::<State, ExtDataControlManagerV1, _>(1, ManagerGlobal);
    display.create_global::<State, ZwlrDataControlManagerV1, _>(2, ManagerGlobal);
}

#[derive(Debug, Clone, PartialEq)]
pub enum Device {
    Ext(ExtDataControlDeviceV1),
    Wlr(ZwlrDataControlDeviceV1),
}

impl Device {
    /// Tells the device of `selection`, or that it is empty. wlr devices
    /// older than version 2 know no primary selection.
    pub fn offer_selection(&self, display: &DisplayHandle, selection: Selection, slot: &Slot) {
        let offer = || SelectionOffer::of(selection, slot);
        match self {
            Self::Ext(device) => {
                let offer = offer().and_then(|offer| {
                    let mime_types = Arc::clone(&offer.mime_types);
                    let resource = device
                        .client()?
                        .create_resource::<ExtDataControlOfferV1, _, State>(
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
                match selection {
                    Selection::Clipboard => device.selection(offer.as_ref()),
                    Selection::Primary => device.primary_selection(offer.as_ref()),
                }
            }
            Self::Wlr(device) => {
                if selection == Selection::Primary && device.version() < 2 {
                    return;
                }
                let offer = offer().and_then(|offer| {
                    let mime_types = Arc::clone(&offer.mime_types);
                    let resource = device
                        .client()?
                        .create_resource::<ZwlrDataControlOfferV1, _, State>(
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
                match selection {
                    Selection::Clipboard => device.selection(offer.as_ref()),
                    Selection::Primary => device.primary_selection(offer.as_ref()),
                }
            }
        }
    }
}

impl State {
    fn control_device_bound(&mut self, device: Device) {
        for selection in [Selection::Clipboard, Selection::Primary] {
            device.offer_selection(&self.display, selection, self.selections.slot(selection));
        }
        self.selections.controls.push(device);
    }
}

fn used_up(source: &impl Resource) -> Option<Arc<[String]>> {
    let (mime_types, used) = source
        .data::<Offered>()
        .expect("a data control source's types")
        .use_up();
    (!used).then_some(mime_types)
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ExtDataControlManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ExtDataControlManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

impl GlobalDispatch2<ZwlrDataControlManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrDataControlManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<ExtDataControlManagerV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ExtDataControlManagerV1,
        request: ext_data_control_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            ext_data_control_manager_v1::Request::CreateDataSource { id } => {
                data_init.init(id, Offered::default());
            }
            ext_data_control_manager_v1::Request::GetDataDevice { id, seat: _ } => {
                let device = data_init.init(id, ControlDevice);
                state.control_device_bound(Device::Ext(device));
            }
            _ => {}
        }
    }
}

impl Dispatch2<ZwlrDataControlManagerV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwlrDataControlManagerV1,
        request: zwlr_data_control_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            zwlr_data_control_manager_v1::Request::CreateDataSource { id } => {
                data_init.init(id, Offered::default());
            }
            zwlr_data_control_manager_v1::Request::GetDataDevice { id, seat: _ } => {
                let device = data_init.init(id, ControlDevice);
                state.control_device_bound(Device::Wlr(device));
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct ControlDevice;

impl Dispatch2<ExtDataControlDeviceV1, State> for ControlDevice {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ExtDataControlDeviceV1,
        request: ext_data_control_device_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let (selection, source) = match request {
            ext_data_control_device_v1::Request::SetSelection { source } => {
                (Selection::Clipboard, source)
            }
            ext_data_control_device_v1::Request::SetPrimarySelection { source } => {
                (Selection::Primary, source)
            }
            _ => return,
        };
        let source = match source {
            Some(source) => {
                let Some(mime_types) = used_up(&source) else {
                    resource.post_error(
                        ext_data_control_device_v1::Error::UsedSource,
                        "the source was used before",
                    );
                    return;
                };
                Some((Holder::Ext(source), mime_types))
            }
            None => None,
        };
        state.client_set_selection(selection, source);
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ExtDataControlDeviceV1) {
        let gone = Device::Ext(resource.clone());
        state.selections.controls.retain(|device| *device != gone);
    }
}

impl Dispatch2<ZwlrDataControlDeviceV1, State> for ControlDevice {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrDataControlDeviceV1,
        request: zwlr_data_control_device_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let (selection, source) = match request {
            zwlr_data_control_device_v1::Request::SetSelection { source } => {
                (Selection::Clipboard, source)
            }
            zwlr_data_control_device_v1::Request::SetPrimarySelection { source } => {
                (Selection::Primary, source)
            }
            _ => return,
        };
        let source = match source {
            Some(source) => {
                let Some(mime_types) = used_up(&source) else {
                    resource.post_error(
                        zwlr_data_control_device_v1::Error::UsedSource,
                        "the source was used before",
                    );
                    return;
                };
                Some((Holder::Wlr(source), mime_types))
            }
            None => None,
        };
        state.client_set_selection(selection, source);
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrDataControlDeviceV1) {
        let gone = Device::Wlr(resource.clone());
        state.selections.controls.retain(|device| *device != gone);
    }
}

impl Dispatch2<ExtDataControlSourceV1, State> for Offered {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &ExtDataControlSourceV1,
        request: ext_data_control_source_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_data_control_source_v1::Request::Offer { mime_type } = request
            && !self.add(mime_type)
        {
            resource.post_error(
                ext_data_control_source_v1::Error::InvalidOffer,
                "types are offered before the source is used",
            );
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ExtDataControlSourceV1) {
        state.source_gone(&Holder::Ext(resource.clone()));
    }
}

impl Dispatch2<ZwlrDataControlSourceV1, State> for Offered {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &ZwlrDataControlSourceV1,
        request: zwlr_data_control_source_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let zwlr_data_control_source_v1::Request::Offer { mime_type } = request
            && !self.add(mime_type)
        {
            resource.post_error(
                zwlr_data_control_source_v1::Error::InvalidOffer,
                "types are offered before the source is used",
            );
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrDataControlSourceV1) {
        state.source_gone(&Holder::Wlr(resource.clone()));
    }
}

impl Dispatch2<ExtDataControlOfferV1, State> for SelectionOffer {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ExtDataControlOfferV1,
        request: ext_data_control_offer_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_data_control_offer_v1::Request::Receive { mime_type, fd } = request {
            state.receive_selection(self, mime_type, fd);
        }
    }
}

impl Dispatch2<ZwlrDataControlOfferV1, State> for SelectionOffer {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwlrDataControlOfferV1,
        request: zwlr_data_control_offer_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let zwlr_data_control_offer_v1::Request::Receive { mime_type, fd } = request {
            state.receive_selection(self, mime_type, fd);
        }
    }
}
