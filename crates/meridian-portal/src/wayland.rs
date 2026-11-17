//! The portal's own connection to the compositor, for what GTK's does not
//! do: knowing the outputs and windows, copying pictures of them, emulating
//! input and sharing the clipboard. Its events are read on the main loop as
//! they come.

use std::{
    cell::RefCell,
    collections::HashMap,
    io,
    os::fd::{AsFd, AsRawFd},
    rc::Rc,
};

use futures_channel::mpsc;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::WaylandError,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_output::{self, WlOutput},
        wl_pointer::WlPointer,
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_shm::WlShm,
        wl_shm_pool::WlShmPool,
    },
};
use wayland_protocols::{
    ext::{
        data_control::v1::client::{
            ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
            ext_data_control_manager_v1::ExtDataControlManagerV1,
            ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
            ext_data_control_source_v1::{self, ExtDataControlSourceV1},
        },
        foreign_toplevel_list::v1::client::{
            ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
            ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
        },
        image_capture_source::v1::client::{
            ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
            ext_image_capture_source_v1::ExtImageCaptureSourceV1,
            ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        },
        image_copy_capture::v1::client::{
            ext_image_copy_capture_cursor_session_v1::{self, ExtImageCopyCaptureCursorSessionV1},
            ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
            ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
            ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
        },
    },
    wp::linux_dmabuf::zv1::client::{
        zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    },
    xdg::xdg_output::zv1::client::{
        zxdg_output_manager_v1::ZxdgOutputManagerV1,
        zxdg_output_v1::{self, ZxdgOutputV1},
    },
};

use crate::protocols::{
    eis::{
        meridian_eis_session_v1::{self, MeridianEisSessionV1},
        meridian_eis_v1::MeridianEisV1,
    },
    input_capture::{
        meridian_input_capture_session_v1::{self, MeridianInputCaptureSessionV1},
        meridian_input_capture_v1::{Capability as CaptureCapability, MeridianInputCaptureV1},
    },
    layout::meridian_layout_v1::{self, MeridianLayoutV1},
    shortcuts::{
        meridian_shortcut_v1::{self, MeridianShortcutV1},
        meridian_shortcuts_v1::MeridianShortcutsV1,
    },
};

/// Where an output sits in the layout, in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone)]
pub struct Output {
    global: u32,
    pub proxy: WlOutput,
    logical: ZxdgOutputV1,
    pub name: String,
    pub description: String,
    pub area: Area,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Window {
    /// Stays the same for the life of the window, unlike its title.
    pub identifier: String,
    pub title: String,
    pub app_id: String,
}

struct Toplevel {
    handle: ExtForeignToplevelHandleV1,
    pending: Window,
    current: Window,
}

pub struct State {
    xdg_outputs: ZxdgOutputManagerV1,
    outputs: Vec<Output>,
    toplevels: Vec<Toplevel>,
    pointing: bool,
    mobile: String,
    offers: HashMap<ExtDataControlOfferV1, Vec<String>>,
}

/// What the portal binds of the compositor's globals.
pub struct Globals {
    pub shm: WlShm,
    pub dmabuf: Option<ZwpLinuxDmabufV1>,
    pub copy: ExtImageCopyCaptureManagerV1,
    pub output_sources: ExtOutputImageCaptureSourceManagerV1,
    window_sources: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    pub seat: Option<WlSeat>,
    pub eis: Option<MeridianEisV1>,
    pub data_control: Option<ExtDataControlManagerV1>,
    shortcuts: Option<MeridianShortcutsV1>,
    input_capture: Option<MeridianInputCaptureV1>,
}

pub struct Wayland {
    connection: Connection,
    queue: RefCell<EventQueue<State>>,
    state: RefCell<State>,
    pub globals: Globals,
    pointer: RefCell<Option<WlPointer>>,
    watch: RefCell<Option<glib::SourceId>>,
    outputs_changed: RefCell<Vec<Box<dyn Fn()>>>,
}

#[derive(Debug)]
pub enum Error {
    NoDisplay,
    Missing(&'static str),
    Lost,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoDisplay => f.write_str("there is no Wayland display"),
            Self::Missing(global) => write!(f, "the compositor offers no {global}"),
            Self::Lost => f.write_str("the connection to the compositor is lost"),
        }
    }
}

impl Wayland {
    pub fn connect() -> Result<Rc<Self>, Error> {
        let connection = Connection::connect_to_env().map_err(|_| Error::NoDisplay)?;
        let (list, mut queue) =
            registry_queue_init::<State>(&connection).map_err(|_| Error::Lost)?;
        let handle = queue.handle();
        let globals = Globals::bind(&list, &handle)?;
        let mut state = State {
            xdg_outputs: list
                .bind(&handle, 2..=3, ())
                .map_err(|_| Error::Missing("zxdg_output_manager_v1"))?,
            outputs: Vec::new(),
            toplevels: Vec::new(),
            pointing: false,
            mobile: String::new(),
            offers: HashMap::new(),
        };
        // Its windows come in on their own once it is bound.
        let _: Option<ExtForeignToplevelListV1> = list.bind(&handle, 1..=1, ()).ok();
        // So is the display in the Mobile layout.
        let _: Option<MeridianLayoutV1> = list.bind(&handle, 1..=1, ()).ok();
        for global in list.contents().clone_list() {
            if global.interface == WlOutput::interface().name {
                state.add_output(list.registry(), global.name, global.version, &handle);
            }
        }
        // Once to hear from the outputs and windows, once more for what
        // describes them.
        for _ in 0..2 {
            queue.roundtrip(&mut state).map_err(|_| Error::Lost)?;
        }
        let wayland = Rc::new(Self {
            connection,
            queue: RefCell::new(queue),
            state: RefCell::new(state),
            globals,
            pointer: RefCell::default(),
            watch: RefCell::default(),
            outputs_changed: RefCell::default(),
        });
        let fd = wayland.connection.as_fd().as_raw_fd();
        let weak = Rc::downgrade(&wayland);
        let watch = glib_unix::unix_fd_add_local(
            fd,
            glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
            move |_, _| {
                let Some(wayland) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                match wayland.dispatch() {
                    Ok(()) => glib::ControlFlow::Continue,
                    Err(error) => {
                        tracing::warn!("{error}");
                        // Gone with the break, not to be removed again.
                        wayland.watch.take();
                        glib::ControlFlow::Break
                    }
                }
            },
        );
        wayland.watch.replace(Some(watch));
        Ok(wayland)
    }

    pub fn handle(&self) -> QueueHandle<State> {
        self.queue.borrow().handle()
    }

    /// Sends what was asked so far.
    pub fn flush(&self) {
        let _ = self.connection.flush();
    }

    pub fn outputs(&self) -> Vec<Output> {
        self.state.borrow().outputs.clone()
    }

    /// The name of the display in the Mobile layout, if one is.
    pub fn mobile_output(&self) -> Option<String> {
        Some(self.state.borrow().mobile.clone()).filter(|name| !name.is_empty())
    }

    /// Calls `changed` each time displays come or go, are named, or one
    /// goes into the Mobile layout or out of it.
    pub fn on_outputs_changed(&self, changed: impl Fn() + 'static) {
        self.outputs_changed.borrow_mut().push(Box::new(changed));
    }

    fn output_names(&self) -> Vec<String> {
        let state = self.state.borrow();
        state
            .outputs
            .iter()
            .map(|output| output.name.clone())
            .collect()
    }

    /// The windows as they were last described; none when the compositor
    /// cannot copy them.
    pub fn windows(&self) -> Vec<Window> {
        if self.globals.window_sources.is_none() {
            return Vec::new();
        }
        self.state
            .borrow()
            .toplevels
            .iter()
            .filter(|toplevel| !toplevel.current.identifier.is_empty())
            .map(|toplevel| toplevel.current.clone())
            .collect()
    }

    /// What names the output called `name` to copy it, if it is still
    /// there.
    pub fn output_source(&self, name: &str) -> Option<ExtImageCaptureSourceV1> {
        let state = self.state.borrow();
        let output = state.outputs.iter().find(|output| output.name == name)?;
        Some(
            self.globals
                .output_sources
                .create_source(&output.proxy, &self.handle(), ()),
        )
    }

    /// What names the window `identifier` to copy it, if it is still open.
    pub fn window_source(&self, identifier: &str) -> Option<ExtImageCaptureSourceV1> {
        let manager = self.globals.window_sources.as_ref()?;
        let state = self.state.borrow();
        let toplevel = state
            .toplevels
            .iter()
            .find(|toplevel| toplevel.current.identifier == identifier)?;
        Some(manager.create_source(&toplevel.handle, &self.handle(), ()))
    }

    /// The seat's pointer, for following it over a source; none when the
    /// seat has none.
    pub fn pointer(&self) -> Option<WlPointer> {
        if !self.state.borrow().pointing {
            return None;
        }
        let seat = self.globals.seat.as_ref()?;
        Some(
            self.pointer
                .borrow_mut()
                .get_or_insert_with(|| seat.get_pointer(&self.handle(), ()))
                .clone(),
        )
    }

    /// Takes the keys of `accelerator` from the session, `sink` told
    /// whether they were and when they are pressed; none when the
    /// compositor cannot take them.
    pub fn bind_shortcut(
        &self,
        accelerator: &str,
        sink: Sink<meridian_shortcut_v1::Event>,
    ) -> Option<MeridianShortcutV1> {
        let shortcut =
            self.globals
                .shortcuts
                .as_ref()?
                .bind(accelerator.to_owned(), &self.handle(), sink);
        self.flush();
        Some(shortcut)
    }

    /// A session taking the keyboard and pointer from the session with
    /// `capabilities`, `sink` told what becomes of it; none when the
    /// compositor cannot take them.
    pub fn capture_session(
        &self,
        capabilities: CaptureCapability,
        sink: Sink<meridian_input_capture_session_v1::Event>,
    ) -> Option<MeridianInputCaptureSessionV1> {
        let session =
            self.globals
                .input_capture
                .as_ref()?
                .create_session(capabilities, &self.handle(), sink);
        self.flush();
        Some(session)
    }

    /// Hands `sink` the answer once the compositor has seen through what
    /// was asked before.
    pub fn sync(&self, sink: Sink<wl_callback::Event>) {
        self.connection.display().sync(&self.handle(), sink);
        self.flush();
    }

    /// The types `offer` was announced with, once.
    pub fn offer_types(&self, offer: &ExtDataControlOfferV1) -> Vec<String> {
        self.state
            .borrow_mut()
            .offers
            .remove(offer)
            .unwrap_or_default()
    }

    fn dispatch(&self) -> Result<(), Error> {
        self.connection.flush().map_err(|_| Error::Lost)?;
        let before = (self.output_names(), self.mobile_output());
        {
            let mut queue = self.queue.borrow_mut();
            if let Some(guard) = queue.prepare_read() {
                match guard.read() {
                    Ok(_) => {}
                    Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => return Err(Error::Lost),
                }
            }
            queue
                .dispatch_pending(&mut self.state.borrow_mut())
                .map_err(|_| Error::Lost)?;
        }
        if (self.output_names(), self.mobile_output()) != before {
            for changed in self.outputs_changed.borrow().iter() {
                changed();
            }
        }
        Ok(())
    }
}

impl Drop for Wayland {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            watch.remove();
        }
    }
}

impl Globals {
    fn bind(list: &GlobalList, handle: &QueueHandle<State>) -> Result<Self, Error> {
        Ok(Self {
            shm: list
                .bind(handle, 1..=1, ())
                .map_err(|_| Error::Missing("wl_shm"))?,
            // Past version 3 it would list its formats in a table no one
            // here reads.
            dmabuf: list.bind(handle, 3..=4, ()).ok(),
            copy: list
                .bind(handle, 1..=1, ())
                .map_err(|_| Error::Missing("ext_image_copy_capture_manager_v1"))?,
            output_sources: list
                .bind(handle, 1..=1, ())
                .map_err(|_| Error::Missing("ext_output_image_capture_source_manager_v1"))?,
            window_sources: list.bind(handle, 1..=1, ()).ok(),
            seat: list.bind(handle, 1..=9, ()).ok(),
            eis: list.bind(handle, 1..=1, ()).ok(),
            data_control: list.bind(handle, 1..=1, ()).ok(),
            shortcuts: list.bind(handle, 1..=1, ()).ok(),
            input_capture: list.bind(handle, 1..=1, ()).ok(),
        })
    }
}

impl State {
    fn add_output(
        &mut self,
        registry: &WlRegistry,
        global: u32,
        version: u32,
        handle: &QueueHandle<State>,
    ) {
        let proxy: WlOutput = registry.bind(global, version.min(4), handle, global);
        let logical = self.xdg_outputs.get_xdg_output(&proxy, handle, global);
        self.outputs.push(Output {
            global,
            proxy,
            logical,
            name: String::new(),
            description: String::new(),
            area: Area::default(),
        });
    }

    fn output(&mut self, global: u32) -> Option<&mut Output> {
        self.outputs
            .iter_mut()
            .find(|output| output.global == global)
    }
}

/// Where an object's events go as they come: to whoever waits for them.
pub struct Sink<E>(Box<dyn Fn(E) + Send + Sync>);

impl<E: Send + 'static> Sink<E> {
    pub fn new(hand_on: impl Fn(E) + Send + Sync + 'static) -> Self {
        Self(Box::new(hand_on))
    }

    /// A sink into a channel of their own.
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<E>) {
        let (events, heard) = mpsc::unbounded();
        (
            Self::new(move |event| {
                let _ = events.unbounded_send(event);
            }),
            heard,
        )
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == WlOutput::interface().name => {
                state.add_output(registry, name, version, handle);
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(index) = state
                    .outputs
                    .iter()
                    .position(|output| output.global == name)
                {
                    let output = state.outputs.remove(index);
                    output.logical.destroy();
                    output.proxy.release();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<MeridianLayoutV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &MeridianLayoutV1,
        event: meridian_layout_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let meridian_layout_v1::Event::Mobile { output } = event else {
            return;
        };
        state.mobile = output;
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.output(*global) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => output.name = name,
            wl_output::Event::Description { description } => output.description = description,
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.output(*global) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                output.area.x = x;
                output.area.y = y;
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                output.area.width = width;
                output.area.height = height;
            }
            _ => {}
        }
    }
}

macro_rules! sink_events {
    ($($proxy:ty => $event:ty),* $(,)?) => {$(
        impl Dispatch<$proxy, Sink<$event>> for State {
            fn event(
                _: &mut Self,
                _: &$proxy,
                event: $event,
                sink: &Sink<$event>,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                (sink.0)(event);
            }
        }
    )*};
}

sink_events!(
    ExtImageCopyCaptureSessionV1 => ext_image_copy_capture_session_v1::Event,
    ExtImageCopyCaptureFrameV1 => ext_image_copy_capture_frame_v1::Event,
    ExtImageCopyCaptureCursorSessionV1 => ext_image_copy_capture_cursor_session_v1::Event,
    MeridianEisSessionV1 => meridian_eis_session_v1::Event,
    MeridianShortcutV1 => meridian_shortcut_v1::Event,
    MeridianInputCaptureSessionV1 => meridian_input_capture_session_v1::Event,
    WlCallback => wl_callback::Event,
    ExtDataControlSourceV1 => ext_data_control_source_v1::Event,
);

impl Dispatch<ExtDataControlDeviceV1, Sink<ext_data_control_device_v1::Event>> for State {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        sink: &Sink<ext_data_control_device_v1::Event>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_device_v1::Event::DataOffer { id } = &event {
            state.offers.insert(id.clone(), Vec::new());
        }
        (sink.0)(event);
    }

    wayland_client::event_created_child!(State, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for State {
    fn event(
        state: &mut Self,
        offer: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some(types) = state.offers.get_mut(offer)
        {
            types.push(mime_type);
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            state.toplevels.push(Toplevel {
                handle: toplevel,
                pending: Window::default(),
                current: Window::default(),
            });
        }
    }

    wayland_client::event_created_child!(State, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(index) = state
            .toplevels
            .iter()
            .position(|toplevel| toplevel.handle == *handle)
        else {
            return;
        };
        let toplevel = &mut state.toplevels[index];
        match event {
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                state.toplevels.remove(index).handle.destroy();
            }
            ext_foreign_toplevel_handle_v1::Event::Done => {
                toplevel.current = toplevel.pending.clone();
            }
            ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                toplevel.pending.title = title;
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                toplevel.pending.app_id = app_id;
            }
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                toplevel.pending.identifier = identifier;
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: wayland_client::WEnum::Value(capabilities),
        } = event
        {
            state.pointing = capabilities.contains(wl_seat::Capability::Pointer);
        }
    }
}

wayland_client::delegate_noop!(State: ignore WlPointer);
wayland_client::delegate_noop!(State: ExtForeignToplevelImageCaptureSourceManagerV1);
wayland_client::delegate_noop!(State: ignore WlShm);
wayland_client::delegate_noop!(State: WlShmPool);
wayland_client::delegate_noop!(State: ignore WlBuffer);
wayland_client::delegate_noop!(State: ignore ZwpLinuxDmabufV1);
wayland_client::delegate_noop!(State: ignore ZwpLinuxBufferParamsV1);
wayland_client::delegate_noop!(State: ExtImageCopyCaptureManagerV1);
wayland_client::delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
wayland_client::delegate_noop!(State: ExtImageCaptureSourceV1);
wayland_client::delegate_noop!(State: ZxdgOutputManagerV1);
wayland_client::delegate_noop!(State: MeridianEisV1);
wayland_client::delegate_noop!(State: MeridianShortcutsV1);
wayland_client::delegate_noop!(State: MeridianInputCaptureV1);
wayland_client::delegate_noop!(State: ExtDataControlManagerV1);
