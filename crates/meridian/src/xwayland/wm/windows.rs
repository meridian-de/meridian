//! Managing X11 windows: each shown one framed in a window of the
//! manager's, as X11 apps expect of a window manager, told where it is,
//! and listed for the apps that look.

use std::collections::HashMap;

use x11rb::{
    connection::Connection as _,
    protocol::{
        render::{ConnectionExt as _, CreatePictureAux, PictType},
        xproto::{
            Atom, AtomEnum, CONFIGURE_NOTIFY_EVENT, ChangeWindowAttributesAux, ClientMessageEvent,
            ColormapAlloc, ConfigureNotifyEvent, ConfigureRequestEvent, ConfigureWindowAux,
            ConnectionExt as _, CreateGCAux, CreateNotifyEvent, CreateWindowAux, EventMask,
            FocusInEvent, FocusOutEvent, ImageFormat, InputFocus, MapNotifyEvent, NotifyDetail,
            NotifyMode, PropMode, PropertyNotifyEvent, StackMode, Visualid, Window as XWindow,
            WindowClass,
        },
    },
    wrapper::ConnectionExt as _,
};

use super::{
    Change, Edge, Failed, Geometry, Handled, States, Wm, WmEvent,
    properties::{self, Field, Focusing, Properties, answer},
};

const WITHDRAWN: u32 = 0;
const NORMAL: u32 = 1;
const REMOVE: u32 = 0;
const ADD: u32 = 1;
const TOGGLE: u32 = 2;
/// `_NET_WM_MOVERESIZE`'s move, after its eight edges.
const MOVE: u32 = 8;
pub(super) fn client_events() -> EventMask {
    EventMask::PROPERTY_CHANGE | EventMask::FOCUS_CHANGE
}

struct Client {
    override_redirect: bool,
    frame: Option<XWindow>,
    geometry: Geometry,
    properties: Properties,
    focusing: Focusing,
    net_state: Vec<Atom>,
}

#[derive(Default)]
pub struct Windows {
    clients: HashMap<XWindow, Client>,
    frames: HashMap<XWindow, XWindow>,
    listed: Vec<XWindow>,
    stacking: Vec<XWindow>,
    pub(super) focused: Option<XWindow>,
    colormaps: HashMap<Visualid, u32>,
}

impl Windows {
    fn client_of(&self, window: XWindow) -> Option<XWindow> {
        if self.clients.contains_key(&window) {
            Some(window)
        } else {
            self.frames.get(&window).copied()
        }
    }

    pub fn is_frame(&self, window: XWindow) -> bool {
        self.frames.contains_key(&window)
    }

    pub fn is_client(&self, window: XWindow) -> bool {
        self.clients.contains_key(&window)
    }
}

impl Wm {
    pub(super) fn created(&mut self, event: &CreateNotifyEvent) -> Handled {
        let window = event.window;
        if event.parent != self.root() || self.is_own(window) || self.windows.is_frame(window) {
            return Ok(());
        }
        let Some(attributes) = answer(self.conn.get_window_attributes(window)?)? else {
            return Ok(());
        };
        if attributes.class != WindowClass::INPUT_OUTPUT {
            return Ok(());
        }
        self.conn.change_window_attributes(
            window,
            &ChangeWindowAttributesAux::new().event_mask(client_events()),
        )?;
        let pid = properties::ask_pid(&self.conn, window);
        let mut client = Client {
            override_redirect: event.override_redirect,
            frame: None,
            geometry: Geometry {
                x: event.x.into(),
                y: event.y.into(),
                width: event.width.into(),
                height: event.height.into(),
            },
            properties: Properties::default(),
            focusing: Focusing::default(),
            net_state: Vec::new(),
        };
        properties::read(
            &self.conn,
            &self.atoms,
            window,
            &Field::ALL,
            &mut client.properties,
            &mut client.focusing,
        )?;
        let icon = properties::read_icon(&self.conn, &self.atoms, window)?;
        // A server without X-Resource leaves the client's own say.
        let pid = match pid {
            Ok(cookie) => answer(cookie)?.as_ref().and_then(properties::pid_of),
            Err(_) => None,
        };
        self.tell(WmEvent::Created {
            window,
            override_redirect: client.override_redirect,
            geometry: client.geometry,
            properties: Box::new(client.properties.clone()),
        });
        if icon.is_some() {
            self.tell(WmEvent::Icon(window, icon));
        }
        if let Some(pid) = pid {
            self.tell(WmEvent::Pid(window, pid));
        }
        self.windows.clients.insert(window, client);
        Ok(())
    }

    pub(super) fn map_requested(&mut self, window: XWindow) -> Handled {
        let Some(client) = self.windows.clients.get(&window) else {
            self.conn.map_window(window)?;
            return Ok(());
        };
        if client.frame.is_some() {
            return Ok(());
        }
        let geometry = self.conn.get_geometry(window)?;
        let attributes = self.conn.get_window_attributes(window)?;
        let net_state = self.conn.get_property(
            false,
            window,
            self.atoms._NET_WM_STATE,
            AtomEnum::ATOM,
            0,
            64,
        )?;
        let (Some(geometry), Some(attributes)) = (answer(geometry)?, answer(attributes)?) else {
            return Ok(());
        };
        let net_state: Vec<Atom> = answer(net_state)?
            .and_then(|reply| Some(reply.value32()?.collect()))
            .unwrap_or_default();
        let colormap = self.colormap_for(attributes.visual)?;
        let frame = self.conn.generate_id()?;
        let root = self.root();
        let framed = self.grabbed(|wm| {
            let created = wm.conn.create_window(
                geometry.depth,
                frame,
                root,
                geometry.x,
                geometry.y,
                geometry.width,
                geometry.height,
                0,
                WindowClass::INPUT_OUTPUT,
                attributes.visual,
                &CreateWindowAux::new()
                    .event_mask(
                        EventMask::SUBSTRUCTURE_NOTIFY
                            | EventMask::SUBSTRUCTURE_REDIRECT
                            | EventMask::PROPERTY_CHANGE,
                    )
                    .colormap(colormap)
                    .background_pixmap(x11rb::NONE)
                    .border_pixel(0),
            )?;
            let reparented = wm.conn.reparent_window(window, frame, 0, 0)?;
            let mapped = wm.conn.map_window(window)?;
            // What these cause is the manager's own doing; the server
            // being grabbed, no other client's events share their numbers.
            for sequence in [created, reparented, mapped].map(|cookie| cookie.sequence_number()) {
                wm.ignore_events_of(sequence);
            }
            Ok(())
        });
        framed?;
        let states = self.states_in(&net_state);
        let client = self
            .windows
            .clients
            .get_mut(&window)
            .expect("the client was found above");
        client.frame = Some(frame);
        client.override_redirect = false;
        client.net_state = net_state;
        client.geometry = Geometry {
            x: geometry.x.into(),
            y: geometry.y.into(),
            width: geometry.width.into(),
            height: geometry.height.into(),
        };
        self.windows.frames.insert(frame, window);
        self.tell(WmEvent::MapRequest { window, states });
        Ok(())
    }

    pub(super) fn mapped(&mut self, event: &MapNotifyEvent) -> Handled {
        if event.event != self.root() {
            return Ok(());
        }
        if let Some(&window) = self.windows.frames.get(&event.window) {
            if !self.windows.listed.contains(&window) {
                self.windows.listed.push(window);
                self.windows.stacking.push(window);
                self.write_lists()?;
            }
            return Ok(());
        }
        if event.override_redirect
            && let Some(client) = self.windows.clients.get_mut(&event.window)
        {
            client.override_redirect = true;
            self.tell(WmEvent::OverrideMapped(event.window));
        }
        Ok(())
    }

    pub(super) fn configure_requested(&mut self, event: &ConfigureRequestEvent) -> Handled {
        use x11rb::protocol::xproto::ConfigWindow;
        let asked = u16::from(event.value_mask);
        let has = |field: ConfigWindow| asked & u16::from(field) != 0;
        let framed = self
            .windows
            .clients
            .get(&event.window)
            .and_then(|client| Some((client.frame?, client.geometry)));
        let Some((_, geometry)) = framed else {
            // A window not shown is configured as it asks.
            let mut aux = ConfigureWindowAux::from_configure_request(event);
            aux.sibling = None;
            aux.stack_mode = None;
            self.conn.configure_window(event.window, &aux)?;
            return Ok(());
        };
        // Answered at once with where it is, as ICCCM 4.1.5 has a manager
        // do for a request it does not grant; where it goes is the loop's
        // to say, and told it as a real configure.
        self.tell_place(event.window, geometry)?;
        self.tell(WmEvent::ConfigureRequest {
            window: event.window,
            x: has(ConfigWindow::X).then_some(event.x.into()),
            y: has(ConfigWindow::Y).then_some(event.y.into()),
            width: has(ConfigWindow::WIDTH).then_some(event.width.into()),
            height: has(ConfigWindow::HEIGHT).then_some(event.height.into()),
        });
        Ok(())
    }

    pub(super) fn configured(&mut self, event: &ConfigureNotifyEvent) {
        if event.event != self.root() {
            return;
        }
        let Some(client) = self.windows.clients.get_mut(&event.window) else {
            return;
        };
        if client.frame.is_some() {
            return;
        }
        client.geometry = Geometry {
            x: event.x.into(),
            y: event.y.into(),
            width: event.width.into(),
            height: event.height.into(),
        };
        let geometry = client.geometry;
        self.tell(WmEvent::Placed {
            window: event.window,
            geometry,
        });
    }

    pub(super) fn unmapped(&mut self, window: XWindow, event: XWindow) -> Handled {
        let root = self.root();
        let Some(client) = self.windows.clients.get_mut(&window) else {
            return Ok(());
        };
        let Some(frame) = client.frame else {
            if client.override_redirect && event == root {
                self.tell(WmEvent::Unmapped(window));
            }
            return Ok(());
        };
        if event != frame {
            return Ok(());
        }
        client.frame = None;
        let geometry = client.geometry;
        self.windows.frames.remove(&frame);
        self.windows.listed.retain(|&listed| listed != window);
        self.windows.stacking.retain(|&stacked| stacked != window);
        if self.windows.focused == Some(window) {
            self.windows.focused = None;
        }
        let atoms = self.atoms;
        let unframed = self.grabbed(|wm| {
            wm.write_lists()?;
            let reparented = wm.conn.reparent_window(
                window,
                root,
                i16::try_from(geometry.x).unwrap_or_default(),
                i16::try_from(geometry.y).unwrap_or_default(),
            )?;
            let destroyed = wm.conn.destroy_window(frame)?;
            let sequences = [reparented, destroyed].map(|cookie| cookie.sequence_number());
            for sequence in sequences {
                wm.ignore_events_of(sequence);
            }
            wm.conn.change_property32(
                PropMode::REPLACE,
                window,
                atoms.WM_STATE,
                atoms.WM_STATE,
                &[WITHDRAWN, x11rb::NONE],
            )?;
            Ok(())
        });
        unframed?;
        self.tell(WmEvent::Unmapped(window));
        Ok(())
    }

    pub(super) fn destroyed(&mut self, window: XWindow) -> Handled {
        self.selections.window_destroyed(window);
        let Some(client) = self.windows.clients.remove(&window) else {
            return Ok(());
        };
        if let Some(frame) = client.frame {
            self.windows.frames.remove(&frame);
            self.windows.listed.retain(|&listed| listed != window);
            self.windows.stacking.retain(|&stacked| stacked != window);
            self.write_lists()?;
            self.conn.destroy_window(frame)?;
        }
        if self.windows.focused == Some(window) {
            self.windows.focused = None;
        }
        self.tell(WmEvent::Destroyed(window));
        Ok(())
    }

    pub(super) fn property_changed(&mut self, event: &PropertyNotifyEvent) -> Handled {
        self.selections
            .property_changed(&self.conn, &self.atoms, event)?;
        let window = event.window;
        if !self.windows.is_client(window) {
            return Ok(());
        }
        if event.atom == self.atoms._NET_WM_ICON {
            let icon = properties::read_icon(&self.conn, &self.atoms, window)?;
            self.tell(WmEvent::Icon(window, icon));
            return Ok(());
        }
        let Some(field) = Field::of(event.atom, &self.atoms) else {
            return Ok(());
        };
        let client = self
            .windows
            .clients
            .get_mut(&window)
            .expect("checked above");
        let had = client.properties.clone();
        properties::read(
            &self.conn,
            &self.atoms,
            window,
            &[field],
            &mut client.properties,
            &mut client.focusing,
        )?;
        if client.properties != had {
            let properties = Box::new(client.properties.clone());
            self.tell(WmEvent::Properties { window, properties });
        }
        Ok(())
    }

    pub(super) fn client_message(&mut self, event: &ClientMessageEvent) {
        let atoms = self.atoms;
        let Some(window) = self.windows.client_of(event.window) else {
            return;
        };
        let data = event.data.as_data32();
        match event.type_ {
            kind if kind == atoms.WL_SURFACE_SERIAL => {
                let serial = u64::from(data[0]) | (u64::from(data[1]) << 32);
                self.tell(WmEvent::SurfaceSerial { window, serial });
            }
            kind if kind == atoms.WM_CHANGE_STATE => {
                const ICONIC: u32 = 3;
                if data[0] == ICONIC {
                    self.tell(WmEvent::Minimize(window));
                }
            }
            kind if kind == atoms._NET_WM_STATE => {
                let change = match data[0] {
                    REMOVE => Change::Remove,
                    ADD => Change::Add,
                    TOGGLE => Change::Toggle,
                    _ => return,
                };
                let named = self.states_named(data[1], data[2]);
                if named.is_empty() {
                    return;
                }
                let current = self
                    .windows
                    .clients
                    .get(&window)
                    .map(|client| self.states_in(&client.net_state))
                    .unwrap_or_default();
                let states = match change {
                    Change::Remove => States::empty(),
                    Change::Add => named,
                    Change::Toggle => current.symmetric_difference(named) & named,
                };
                self.tell(WmEvent::StateRequest {
                    window,
                    states,
                    mask: named,
                });
            }
            kind if kind == atoms._NET_WM_MOVERESIZE => {
                let edge = match data[2] {
                    0 => Some(Edge::TopLeft),
                    1 => Some(Edge::Top),
                    2 => Some(Edge::TopRight),
                    3 => Some(Edge::Right),
                    4 => Some(Edge::BottomRight),
                    5 => Some(Edge::Bottom),
                    6 => Some(Edge::BottomLeft),
                    7 => Some(Edge::Left),
                    MOVE => None,
                    // Moves and resizes by keyboard, and canceling one.
                    _ => return,
                };
                self.tell(WmEvent::MoveResize { window, edge });
            }
            kind if kind == atoms._NET_ACTIVE_WINDOW => {
                let active = self.windows.client_of(data[2]);
                self.tell(WmEvent::Activate { window, active });
            }
            _ => {}
        }
    }

    pub(super) fn focused_in(&mut self, event: &FocusInEvent) -> Handled {
        if matches!(event.mode, NotifyMode::GRAB | NotifyMode::UNGRAB)
            || event.detail == NotifyDetail::POINTER
            || !self.windows.is_client(event.event)
        {
            return Ok(());
        }
        self.set_active(event.event)
    }

    pub(super) fn focused_out(&mut self, event: &FocusOutEvent) -> Handled {
        if event.detail != NotifyDetail::NONE || !self.windows.is_client(event.event) {
            return Ok(());
        }
        self.set_active(x11rb::NONE)
    }

    fn set_active(&self, window: XWindow) -> Handled {
        self.conn.change_property32(
            PropMode::REPLACE,
            self.root(),
            self.atoms._NET_ACTIVE_WINDOW,
            AtomEnum::WINDOW,
            &[window],
        )?;
        Ok(())
    }

    pub(super) fn configure(&mut self, window: XWindow, geometry: Geometry) -> Handled {
        let Some(client) = self.windows.clients.get_mut(&window) else {
            return Ok(());
        };
        if client.override_redirect {
            return Ok(());
        }
        client.geometry = geometry;
        let frame = client.frame;
        let placed = ConfigureWindowAux::new()
            .x(geometry.x)
            .y(geometry.y)
            .width(geometry.width.max(1))
            .height(geometry.height.max(1))
            .border_width(0);
        match frame {
            Some(frame) => {
                self.conn.configure_window(frame, &placed)?;
                self.conn.configure_window(
                    window,
                    &ConfigureWindowAux::new()
                        .x(0)
                        .y(0)
                        .width(geometry.width.max(1))
                        .height(geometry.height.max(1))
                        .border_width(0),
                )?;
                self.tell_place(window, geometry)?;
            }
            None => {
                self.conn.configure_window(window, &placed)?;
            }
        }
        Ok(())
    }

    fn tell_place(&self, window: XWindow, geometry: Geometry) -> Handled {
        let clamp = |value: i32| {
            i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX })
        };
        let size = |value: u32| u16::try_from(value.max(1)).unwrap_or(u16::MAX);
        self.conn.send_event(
            false,
            window,
            EventMask::STRUCTURE_NOTIFY,
            ConfigureNotifyEvent {
                response_type: CONFIGURE_NOTIFY_EVENT,
                sequence: 0,
                event: window,
                window,
                above_sibling: x11rb::NONE,
                x: clamp(geometry.x),
                y: clamp(geometry.y),
                width: size(geometry.width),
                height: size(geometry.height),
                border_width: 0,
                override_redirect: false,
            },
        )?;
        Ok(())
    }

    pub(super) fn map(&mut self, window: XWindow) -> Handled {
        let Some(frame) = self
            .windows
            .clients
            .get(&window)
            .and_then(|client| client.frame)
        else {
            return Ok(());
        };
        self.set_states(window, States::empty(), States::HIDDEN)?;
        self.conn.map_window(frame)?;
        self.conn.change_property32(
            PropMode::REPLACE,
            window,
            self.atoms.WM_STATE,
            self.atoms.WM_STATE,
            &[NORMAL, x11rb::NONE],
        )?;
        Ok(())
    }

    pub(super) fn set_states(&mut self, window: XWindow, states: States, mask: States) -> Handled {
        let atoms = self.atoms_of(mask);
        let wanted = self.atoms_of(states & mask);
        let Some(client) = self.windows.clients.get_mut(&window) else {
            return Ok(());
        };
        let had = client.net_state.clone();
        client
            .net_state
            .retain(|atom| !atoms.contains(atom) || wanted.contains(atom));
        for atom in wanted {
            if !client.net_state.contains(&atom) {
                client.net_state.push(atom);
            }
        }
        if client.net_state != had {
            self.conn.change_property32(
                PropMode::REPLACE,
                window,
                self.atoms._NET_WM_STATE,
                AtomEnum::ATOM,
                &client.net_state,
            )?;
        }
        Ok(())
    }

    pub(super) fn focus(&mut self, window: Option<XWindow>) -> Handled {
        let found = window.and_then(|window| {
            let client = self.windows.clients.get(&window)?;
            Some((window, client.focusing))
        });
        let Some((window, focusing)) = found else {
            if self.windows.focused.take().is_some() {
                self.conn
                    .set_input_focus(InputFocus::NONE, x11rb::NONE, x11rb::CURRENT_TIME)?;
            }
            return Ok(());
        };
        if focusing.input {
            self.conn
                .set_input_focus(InputFocus::NONE, window, x11rb::CURRENT_TIME)?;
        }
        if focusing.take_focus {
            let event = ClientMessageEvent::new(
                32,
                window,
                self.atoms.WM_PROTOCOLS,
                [self.atoms.WM_TAKE_FOCUS, x11rb::CURRENT_TIME, 0, 0, 0],
            );
            self.conn
                .send_event(false, window, EventMask::NO_EVENT, event)?;
        }
        self.windows.focused = Some(window);
        self.raise(window)
    }

    fn raise(&mut self, window: XWindow) -> Handled {
        if self.windows.stacking.last() == Some(&window) {
            return Ok(());
        }
        let Some(frame) = self
            .windows
            .clients
            .get(&window)
            .and_then(|client| client.frame)
        else {
            return Ok(());
        };
        self.conn.configure_window(
            frame,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        )?;
        self.windows.stacking.retain(|&stacked| stacked != window);
        self.windows.stacking.push(window);
        self.conn.change_property32(
            PropMode::REPLACE,
            self.root(),
            self.atoms._NET_CLIENT_LIST_STACKING,
            AtomEnum::WINDOW,
            &self.windows.stacking,
        )?;
        Ok(())
    }

    pub(super) fn close(&mut self, window: XWindow) -> Handled {
        let Some(client) = self.windows.clients.get(&window) else {
            return Ok(());
        };
        if client.focusing.delete_window {
            let event = ClientMessageEvent::new(
                32,
                window,
                self.atoms.WM_PROTOCOLS,
                [self.atoms.WM_DELETE_WINDOW, x11rb::CURRENT_TIME, 0, 0, 0],
            );
            self.conn
                .send_event(false, window, EventMask::NO_EVENT, event)?;
        } else {
            self.conn.kill_client(window)?;
        }
        Ok(())
    }

    pub(super) fn set_cursor(
        &mut self,
        pixels: &[u8],
        width: u16,
        height: u16,
        hotspot: (u16, u16),
    ) -> Handled {
        if pixels.len() < usize::from(width) * usize::from(height) * 4 {
            return Err(Failed::Refused("a cursor short of pixels".to_owned()));
        }
        let formats = answer(self.conn.render_query_pict_formats()?)?;
        let format = formats.and_then(|formats| {
            formats
                .formats
                .into_iter()
                .find(|format| {
                    let direct = format.direct;
                    format.type_ == PictType::DIRECT
                        && format.depth == 32
                        && (
                            direct.alpha_shift,
                            direct.red_shift,
                            direct.green_shift,
                            direct.blue_shift,
                        ) == (24, 16, 8, 0)
                })
                .map(|format| format.id)
        });
        let Some(format) = format else {
            return Err(Failed::Refused("no ARGB format for a cursor".to_owned()));
        };
        let root = self.root();
        let pixmap = self.conn.generate_id()?;
        self.conn.create_pixmap(32, pixmap, root, width, height)?;
        let gc = self.conn.generate_id()?;
        self.conn.create_gc(gc, pixmap, &CreateGCAux::new())?;
        self.conn.put_image(
            ImageFormat::Z_PIXMAP,
            pixmap,
            gc,
            width,
            height,
            0,
            0,
            0,
            32,
            pixels,
        )?;
        self.conn.free_gc(gc)?;
        let picture = self.conn.generate_id()?;
        self.conn
            .render_create_picture(picture, pixmap, format, &CreatePictureAux::new())?;
        let cursor = self.conn.generate_id()?;
        self.conn
            .render_create_cursor(cursor, picture, hotspot.0, hotspot.1)?;
        self.conn
            .change_window_attributes(root, &ChangeWindowAttributesAux::new().cursor(cursor))?;
        self.conn.free_cursor(cursor)?;
        self.conn.render_free_picture(picture)?;
        self.conn.free_pixmap(pixmap)?;
        Ok(())
    }

    fn write_lists(&self) -> Handled {
        let root = self.root();
        self.conn.change_property32(
            PropMode::REPLACE,
            root,
            self.atoms._NET_CLIENT_LIST,
            AtomEnum::WINDOW,
            &self.windows.listed,
        )?;
        self.conn.change_property32(
            PropMode::REPLACE,
            root,
            self.atoms._NET_CLIENT_LIST_STACKING,
            AtomEnum::WINDOW,
            &self.windows.stacking,
        )?;
        Ok(())
    }

    /// Runs `requests` with the server grabbed, so that no other client's
    /// requests come between them, and lets it go whatever happens.
    fn grabbed(&mut self, requests: impl FnOnce(&mut Self) -> Handled) -> Handled {
        self.conn.grab_server()?;
        let done = requests(self);
        let released = self.conn.ungrab_server().map(drop).map_err(Failed::from);
        done.and(released)
    }

    fn colormap_for(&mut self, visual: Visualid) -> Result<u32, Failed> {
        if let Some(&colormap) = self.windows.colormaps.get(&visual) {
            return Ok(colormap);
        }
        let colormap = self.conn.generate_id()?;
        self.conn
            .create_colormap(ColormapAlloc::NONE, colormap, self.root(), visual)?;
        self.windows.colormaps.insert(visual, colormap);
        Ok(colormap)
    }

    fn states_in(&self, net_state: &[Atom]) -> States {
        let atoms = &self.atoms;
        let mut states = States::empty();
        let has = |atom: Atom| net_state.contains(&atom);
        states.set(
            States::MAXIMIZED,
            has(atoms._NET_WM_STATE_MAXIMIZED_HORZ) && has(atoms._NET_WM_STATE_MAXIMIZED_VERT),
        );
        states.set(States::FULLSCREEN, has(atoms._NET_WM_STATE_FULLSCREEN));
        states.set(States::HIDDEN, has(atoms._NET_WM_STATE_HIDDEN));
        states.set(States::FOCUSED, has(atoms._NET_WM_STATE_FOCUSED));
        states.set(States::MODAL, has(atoms._NET_WM_STATE_MODAL));
        states.set(
            States::DEMANDS_ATTENTION,
            has(atoms._NET_WM_STATE_DEMANDS_ATTENTION),
        );
        states
    }

    fn states_named(&self, first: Atom, second: Atom) -> States {
        let atoms = &self.atoms;
        let named = [first, second];
        let mut states = States::empty();
        states.set(
            States::MAXIMIZED,
            named.contains(&atoms._NET_WM_STATE_MAXIMIZED_HORZ)
                && named.contains(&atoms._NET_WM_STATE_MAXIMIZED_VERT),
        );
        states.set(
            States::FULLSCREEN,
            named.contains(&atoms._NET_WM_STATE_FULLSCREEN),
        );
        states.set(States::MODAL, named.contains(&atoms._NET_WM_STATE_MODAL));
        states.set(
            States::DEMANDS_ATTENTION,
            named.contains(&atoms._NET_WM_STATE_DEMANDS_ATTENTION),
        );
        states
    }

    fn atoms_of(&self, states: States) -> Vec<Atom> {
        let atoms = &self.atoms;
        let mut named = Vec::new();
        if states.contains(States::MAXIMIZED) {
            named.extend([
                atoms._NET_WM_STATE_MAXIMIZED_HORZ,
                atoms._NET_WM_STATE_MAXIMIZED_VERT,
            ]);
        }
        for (state, atom) in [
            (States::FULLSCREEN, atoms._NET_WM_STATE_FULLSCREEN),
            (States::HIDDEN, atoms._NET_WM_STATE_HIDDEN),
            (States::FOCUSED, atoms._NET_WM_STATE_FOCUSED),
            (States::MODAL, atoms._NET_WM_STATE_MODAL),
            (
                States::DEMANDS_ATTENTION,
                atoms._NET_WM_STATE_DEMANDS_ATTENTION,
            ),
        ] {
            if states.contains(state) {
                named.push(atom);
            }
        }
        named
    }
}
