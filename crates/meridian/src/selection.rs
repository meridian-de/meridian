//! The clipboard and the primary selection: what holds each, the clients
//! told of it, and the data handed from one to another. Drags are in
//! `drag.rs`; the protocols clients reach both by are in the others.

mod control;
mod data_device;
pub mod drag;
mod primary;

use std::{
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::{Arc, Mutex},
};

use wayland_protocols::{
    ext::data_control::v1::server::ext_data_control_source_v1::ExtDataControlSourceV1,
    wp::primary_selection::zv1::server::{
        zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
        zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
    },
};
use wayland_protocols_wlr::data_control::v1::server::zwlr_data_control_source_v1::ZwlrDataControlSourceV1;
use wayland_server::{
    DisplayHandle, Resource,
    backend::ClientId,
    protocol::{
        wl_data_device::WlDataDevice, wl_data_device_manager::DndAction,
        wl_data_source::WlDataSource,
    },
};

use crate::{state::State, xwayland::wm::Selection};

/// The most types a source is taken in, from a client or an X11 app. Each
/// is relayed to the client with the keyboard, to every clipboard manager
/// and to X11 apps on every change, and real sources offer a few dozen.
pub const MOST_TYPES: usize = 256;

pub fn create_globals(display: &DisplayHandle) {
    data_device::create_global(display);
    primary::create_global(display);
    control::create_globals(display);
}

/// What holds a selection: a client's source, set through one of the
/// protocols, or an X11 app, read through the window manager.
#[derive(Debug, Clone, PartialEq)]
pub enum Holder {
    Data(WlDataSource),
    Primary(ZwpPrimarySelectionSourceV1),
    Ext(ExtDataControlSourceV1),
    Wlr(ZwlrDataControlSourceV1),
    X11,
}

impl Holder {
    fn cancel(&self) {
        match self {
            Self::Data(source) => source.cancelled(),
            Self::Primary(source) => source.cancelled(),
            Self::Ext(source) => source.cancelled(),
            Self::Wlr(source) => source.cancelled(),
            Self::X11 => {}
        }
    }
}

struct Held {
    holder: Holder,
    mime_types: Arc<[String]>,
}

/// A selection, and the generation its offers are good for: a new one is
/// taken with every change, so an offer of one replaced reads nothing.
#[derive(Default)]
struct Slot {
    held: Option<Held>,
    generation: u64,
}

#[derive(Default)]
pub struct Selections {
    clipboard: Slot,
    primary: Slot,
    generations: u64,
    focus: Option<ClientId>,
    data_devices: Vec<WlDataDevice>,
    primary_devices: Vec<ZwpPrimarySelectionDeviceV1>,
    controls: Vec<control::Device>,
    pub(crate) drags: drag::Drags,
}

impl Selections {
    fn slot(&self, selection: Selection) -> &Slot {
        match selection {
            Selection::Clipboard => &self.clipboard,
            Selection::Primary => &self.primary,
        }
    }

    fn slot_mut(&mut self, selection: Selection) -> &mut Slot {
        match selection {
            Selection::Clipboard => &mut self.clipboard,
            Selection::Primary => &mut self.primary,
        }
    }

    fn focused(&self, resource: &impl Resource) -> bool {
        self.focus.as_ref().is_some_and(|focus| {
            resource
                .client()
                .is_some_and(|client| client.id() == *focus)
        })
    }

    fn broadcast(&self, display: &DisplayHandle, selection: Selection) {
        let slot = self.slot(selection);
        match selection {
            Selection::Clipboard => {
                for device in self.data_devices.iter().filter(|d| self.focused(*d)) {
                    data_device::offer_selection(display, device, slot);
                }
            }
            Selection::Primary => {
                for device in self.primary_devices.iter().filter(|d| self.focused(*d)) {
                    primary::offer_selection(display, device, slot);
                }
            }
        }
        for device in &self.controls {
            device.offer_selection(display, selection, slot);
        }
    }

    /// The types `selection` offers while a client's source holds it.
    pub fn client_mime_types(&self, selection: Selection) -> Option<Vec<String>> {
        self.slot(selection)
            .held
            .as_ref()
            .filter(|held| held.holder != Holder::X11)
            .map(|held| held.mime_types.to_vec())
    }
}

/// An offer of a selection, good while the selection is the one it was
/// made for.
#[derive(Debug)]
pub struct SelectionOffer {
    selection: Selection,
    generation: u64,
    mime_types: Arc<[String]>,
}

impl SelectionOffer {
    fn of(selection: Selection, slot: &Slot) -> Option<Self> {
        let held = slot.held.as_ref()?;
        Some(Self {
            selection,
            generation: slot.generation,
            mime_types: Arc::clone(&held.mime_types),
        })
    }
}

/// The types a client's source offers, fixed once it is used, and the
/// drag actions of a data device's.
#[derive(Debug, Default)]
pub struct Offered(Mutex<Offering>);

#[derive(Debug, Default)]
struct Offering {
    mime_types: Vec<String>,
    used: bool,
    actions: Option<DndAction>,
}

impl Offered {
    fn lock(&self) -> std::sync::MutexGuard<'_, Offering> {
        self.0.lock().expect("a source's offered types")
    }

    fn add(&self, mime_type: String) -> bool {
        let mut offering = self.lock();
        if !offering.used
            && offering.mime_types.len() < MOST_TYPES
            && !offering.mime_types.contains(&mime_type)
        {
            offering.mime_types.push(mime_type);
        }
        !offering.used
    }

    fn use_up(&self) -> (Arc<[String]>, bool) {
        let mut offering = self.lock();
        let used = std::mem::replace(&mut offering.used, true);
        (offering.mime_types.as_slice().into(), used)
    }
}

impl State {
    fn client_set_selection(
        &mut self,
        selection: Selection,
        source: Option<(Holder, Arc<[String]>)>,
    ) {
        let mime_types = source.as_ref().map(|(_, mime_types)| mime_types.to_vec());
        self.set_selection(
            selection,
            source.map(|(holder, mime_types)| Held { holder, mime_types }),
        );
        self.offer_selection_to_x11(selection, mime_types);
    }

    fn set_selection(&mut self, selection: Selection, held: Option<Held>) {
        let selections = &mut self.selections;
        selections.generations += 1;
        let generation = selections.generations;
        let slot = selections.slot_mut(selection);
        slot.generation = generation;
        let old = std::mem::replace(&mut slot.held, held);
        if let Some(old) = old
            && slot
                .held
                .as_ref()
                .is_none_or(|new| new.holder != old.holder)
        {
            old.holder.cancel();
        }
        self.selections.broadcast(&self.display, selection);
    }

    pub(crate) fn x11_set_selection(&mut self, selection: Selection, mime_types: Vec<String>) {
        self.set_selection(
            selection,
            Some(Held {
                holder: Holder::X11,
                mime_types: mime_types.into(),
            }),
        );
    }

    pub(crate) fn x11_clear_selection(&mut self, selection: Selection) {
        let slot = self.selections.slot(selection);
        if slot
            .held
            .as_ref()
            .is_some_and(|held| held.holder == Holder::X11)
        {
            self.set_selection(selection, None);
        }
    }

    pub(crate) fn send_selection_to_x11(
        &mut self,
        selection: Selection,
        mime_type: String,
        fd: BorrowedFd<'_>,
    ) {
        let slot = self.selections.slot(selection);
        if let Some(held) = &slot.held
            && held.holder != Holder::X11
            && held.mime_types.contains(&mime_type)
        {
            send(&held.holder, mime_type, fd);
        }
    }

    pub(crate) fn selection_focus(&mut self, client: Option<ClientId>) {
        if self.selections.focus == client {
            return;
        }
        self.selections.focus = client;
        let selections = &self.selections;
        for device in selections
            .data_devices
            .iter()
            .filter(|d| selections.focused(*d))
        {
            data_device::offer_selection(&self.display, device, &selections.clipboard);
        }
        for device in selections
            .primary_devices
            .iter()
            .filter(|d| selections.focused(*d))
        {
            primary::offer_selection(&self.display, device, &selections.primary);
        }
    }

    fn source_gone(&mut self, holder: &Holder) {
        for selection in [Selection::Clipboard, Selection::Primary] {
            let slot = self.selections.slot(selection);
            if slot
                .held
                .as_ref()
                .is_some_and(|held| held.holder == *holder)
            {
                self.client_set_selection(selection, None);
            }
        }
    }

    fn receive_selection(&mut self, offer: &SelectionOffer, mime_type: String, fd: OwnedFd) {
        let slot = self.selections.slot(offer.selection);
        if slot.generation != offer.generation || !offer.mime_types.contains(&mime_type) {
            return;
        }
        let Some(held) = &slot.held else {
            return;
        };
        match &held.holder {
            Holder::X11 => self.read_x11_selection(offer.selection, mime_type, fd),
            holder => send(holder, mime_type, fd.as_fd()),
        }
    }
}

fn send(holder: &Holder, mime_type: String, fd: BorrowedFd<'_>) {
    match holder {
        Holder::Data(source) => source.send(mime_type, fd),
        Holder::Primary(source) => source.send(mime_type, fd),
        Holder::Ext(source) => source.send(mime_type, fd),
        Holder::Wlr(source) => source.send(mime_type, fd),
        Holder::X11 => {}
    }
}
