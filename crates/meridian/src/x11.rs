//! X11 apps, through Xwayland, which Meridian runs and is the window manager
//! of. Meridian holds the display and its sockets for the session and starts
//! Xwayland on them when an X11 client first connects; Xwayland ends by
//! itself a while after its last client, and the next starts it again. X11
//! windows are Meridian's windows; their menus and tooltips are drawn over
//! them where they put themselves.
//!
//! X11 apps scale themselves: Xwayland draws at the largest output's scale,
//! told to them as Xft/DPI, and Meridian shows its buffers pixel for pixel.

use std::{
    collections::HashMap,
    fs,
    os::fd::{AsFd, OwnedFd},
    path::Path,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use calloop::{Interest, Mode, PostAction, RegistrationToken, channel, generic::Generic};
use tracing::{info, warn};
use wayland_protocols::xdg::shell::server::xdg_toplevel;
use wayland_server::{Client, Resource, protocol::wl_surface::WlSurface};
use x11rb::protocol::xproto::Window as XWindow;

use crate::{
    compositor::{self, RegionAttributes, SurfaceAttributes},
    control::{Image, WindowChange},
    cursor::CursorIcon,
    geometry::{Logical, Point, Size},
    outputs::Output,
    render::SurfaceHit,
    scene,
    seat::pointer::PointerGrab,
    serial::Serial,
    settings::Desktop,
    shell::output_area,
    state::{ClientState, Shell, State},
    window::{Window, WindowId},
    xwayland::{
        Opaque, Shared, X11Window,
        server::{self, Authority, Display, Readiness, Server},
        wm::{self, Asked, Edge, Geometry, Selection, Setting, States, WindowType, WmEvent},
    },
};

const DPI: f64 = 96.0;
/// How long Xwayland runs for before it is started again when it ends. No
/// longer than it stays idle, so one that ended for having no clients left
/// is never taken for one that fails.
const RESTARTED_AFTER: Duration = server::IDLE;

/// The X11 display Meridian holds for the session, `DISPLAY` naming it.
pub struct X11Display {
    display: Display,
    sockets: Vec<OwnedFd>,
    authority: Authority,
    waiting: Vec<RegistrationToken>,
}

impl X11Display {
    /// The display's name, as `DISPLAY` has it.
    pub fn name(&self) -> String {
        self.display.name()
    }

    /// The Xauthority file holding its cookie, as `XAUTHORITY` names it.
    pub fn authority(&self) -> &Path {
        self.authority.path()
    }
}

pub struct Xwayland {
    server: Server,
    client: Client,
    shared: Rc<Shared>,
    starting: Option<RegistrationToken>,
    hearing: Option<RegistrationToken>,
    windows: HashMap<XWindow, X11Window>,
    surfaces_by_serial: HashMap<u64, WlSurface>,
    windows_by_serial: HashMap<u64, XWindow>,
    last_serial: u64,
    started: Instant,
    /// The icon each X11 window set itself, as Wine gives a program's
    /// windows the one in its executable.
    pub icons: HashMap<XWindow, Arc<Image>>,
}

impl State {
    /// Takes a free X11 display and makes its cookie, both named in the
    /// environment of what is started from now on, for Xwayland to start on
    /// once a client connects.
    pub fn open_x11(&mut self) {
        let (display, sockets) = match Display::take(None) {
            Ok(taken) => taken,
            Err(error) => {
                warn!("no X11 apps: {error}");
                return;
            }
        };
        let runtime = self
            .environment
            .iter()
            .rev()
            .find(|(name, _)| name == "XDG_RUNTIME_DIR")
            .map(|(_, runtime)| runtime.clone())
            .or_else(|| meridian_dirs::runtime_dir().map(Into::into));
        let Some(runtime) = runtime else {
            warn!("no X11 apps: no runtime directory for the display's cookie");
            return;
        };
        let authority =
            match Authority::write(&Path::new(&runtime).join("meridian"), display.number) {
                Ok(authority) => authority,
                Err(error) => {
                    warn!("no X11 apps: the display's cookie is not written: {error}");
                    return;
                }
            };
        self.environment
            .push(("DISPLAY".into(), display.name().into()));
        self.environment
            .push(("XAUTHORITY".into(), authority.path().into()));
        self.x11_display = Some(X11Display {
            display,
            sockets,
            authority,
            waiting: Vec::new(),
        });
        self.wait_for_x11();
    }

    fn wait_for_x11(&mut self) {
        let Some(held) = &mut self.x11_display else {
            return;
        };
        for socket in &held.sockets {
            let watched = socket.try_clone().and_then(|socket| {
                self.loop_handle
                    .insert_source(
                        Generic::new(socket, Interest::READ, Mode::Level),
                        |_, _, state| {
                            state.loop_handle.insert_idle(State::start_xwayland);
                            Ok(PostAction::Disable)
                        },
                    )
                    .map_err(|error| error.error.into())
            });
            match watched {
                Ok(token) => held.waiting.push(token),
                Err(error) => warn!("X11 clients are not heard: {error}"),
            }
        }
    }

    fn close_x11(&mut self) {
        if let Some(held) = self.x11_display.take() {
            for token in held.waiting {
                self.loop_handle.remove(token);
            }
        }
    }

    fn start_xwayland(&mut self) {
        let Some(held) = &mut self.x11_display else {
            return;
        };
        if self.x11.is_some() {
            return;
        }
        for token in held.waiting.drain(..) {
            self.loop_handle.remove(token);
        }
        let started = Server::start(
            self.spawner.as_ref(),
            &held.display,
            &held.sockets,
            &held.authority,
        )
        .and_then(|(server, wayland)| {
            let watched = server
                .ready_fd()
                .map(|fd| fd.try_clone_to_owned())
                .transpose()?;
            Ok((server, wayland, watched))
        });
        let (server, wayland, watched) = match started {
            Ok(started) => started,
            Err(error) => {
                warn!("no X11 apps: Xwayland does not start: {error}");
                self.close_x11();
                return;
            }
        };
        if let Some(pid) = server.pid()
            && self.priority.is_some()
        {
            let address =
                crate::session::bus_address(&self.environment, crate::session::BusType::Session);
            std::thread::spawn(move || {
                if let Some(bus) = crate::session::bus(address.as_deref()) {
                    crate::session::put_in_slice_scope(
                        &bus,
                        "session.slice",
                        &format!("meridian-xwayland-{pid}.scope"),
                        pid,
                    );
                }
            });
        }
        let data = ClientState {
            xwayland: true,
            ..ClientState::default()
        };
        let client = match self.display.insert_client(wayland, Arc::new(data)) {
            Ok(client) => client,
            Err(error) => {
                warn!("no X11 apps: Xwayland is not taken as a client: {error}");
                self.close_x11();
                return;
            }
        };
        let starting = watched.map(|fd| {
            self.loop_handle.insert_source(
                Generic::new(fd, Interest::READ, Mode::Level),
                |_, _, state| Ok(state.xwayland_readiness()),
            )
        });
        let starting = match starting.transpose() {
            Ok(starting) => starting,
            Err(error) => {
                warn!("no X11 apps: {error}");
                self.close_x11();
                return;
            }
        };
        self.x11 = Some(Xwayland {
            server,
            client,
            shared: Rc::new(Shared::new()),
            starting,
            hearing: None,
            windows: HashMap::new(),
            surfaces_by_serial: HashMap::new(),
            windows_by_serial: HashMap::new(),
            last_serial: 0,
            started: Instant::now(),
            icons: HashMap::new(),
        });
        self.scale_x11();
    }

    fn xwayland_readiness(&mut self) -> PostAction {
        let Some(x11) = &mut self.x11 else {
            return PostAction::Remove;
        };
        match x11.server.readiness() {
            Readiness::Waiting => PostAction::Continue,
            Readiness::Ready(stream) => {
                x11.starting = None;
                self.xwayland_ready(stream);
                PostAction::Remove
            }
            Readiness::Failed => {
                warn!("no X11 apps: Xwayland ended as it started");
                x11.starting = None;
                self.x11 = None;
                self.close_x11();
                PostAction::Remove
            }
        }
    }

    fn xwayland_ready(&mut self, stream: std::os::unix::net::UnixStream) {
        let (told, heard) = channel::channel();
        let hearing = self
            .loop_handle
            .insert_source(heard, |event, (), state: &mut State| {
                if let channel::Event::Msg(heard) = event {
                    state.heard_from_x11(heard);
                }
            });
        let Some(x11) = &mut self.x11 else {
            return;
        };
        let hearing = match hearing {
            Ok(hearing) => hearing,
            Err(error) => {
                warn!("no X11 apps: {error}");
                return;
            }
        };
        x11.hearing = Some(hearing);
        let scale = x11.shared.scale();
        let (theme, size) = self.shell.cursor.theme();
        let mut first: Vec<Asked> = cursor(theme, size, scale).into_iter().collect();
        first.push(xsettings(scale, &self.shell.desktop));
        // What was copied before it ran.
        for selection in [Selection::Clipboard, Selection::Primary] {
            if let Some(mime_types) = self.selections.client_mime_types(selection) {
                first.push(Asked::Own {
                    selection,
                    mime_types: Some(mime_types),
                });
            }
        }
        let link = match wm::start(stream, first, told) {
            Ok(link) => link,
            Err(error) => {
                warn!("no X11 apps: cannot manage Xwayland's windows: {error}");
                return;
            }
        };
        x11.shared.connect(link);
        if let Some(held) = &self.x11_display {
            info!("X11 apps on {}", held.name());
        }
        let focused = self.keyboard_focus();
        self.focus_x11(focused.as_ref());
    }

    pub(crate) fn tell_x11(&mut self) {
        self.scale_x11();
        for window in &self.shell.windows {
            window.tell_place();
        }
    }

    fn scale_x11(&mut self) {
        let scale = self
            .shell
            .outputs
            .iter()
            .map(Output::current_scale)
            .fold(1.0, f64::max);
        let Some(x11) = &mut self.x11 else {
            return;
        };
        if x11.shared.scale().total_cmp(&scale).is_eq() {
            return;
        }
        // Windows keep their place in the layout, their size in the
        // server's pixels following the scale.
        let places: Vec<_> = x11
            .windows
            .values()
            .filter(|window| !window.is_override_redirect())
            .map(|window| (window.clone(), window.last_configure()))
            .collect();
        x11.shared.set_scale(scale);
        for (window, place) in places {
            window.keep_place(place);
        }
        if let Some(data) = x11.client.get_data::<ClientState>() {
            data.compositor.set_client_scale(scale);
        }
        // Outputs are told anew at the scale their X11 server sees them.
        for output in &self.shell.outputs {
            output.change_current_state(None, None, None, None);
        }
        let (theme, size) = self.shell.cursor.theme();
        if let Some(cursor) = cursor(theme, size, scale) {
            x11.shared.ask(cursor);
        }
        x11.shared.ask(xsettings(scale, &self.shell.desktop));
        for window in &self.shell.windows {
            if window.x11().is_some() {
                window.configure_anyway();
            }
        }
    }

    pub(crate) fn tell_x11_look(&self) {
        if let Some(x11) = &self.x11 {
            x11.shared
                .ask(xsettings(x11.shared.scale(), &self.shell.desktop));
        }
    }

    pub(crate) fn focus_x11(&mut self, focused: Option<&WlSurface>) {
        let window = focused
            .and_then(|surface| self.shell.window_by_surface(surface))
            .and_then(Window::x11)
            .map(X11Window::window_id);
        if let Some(x11) = &self.x11 {
            x11.shared.ask(Asked::Focus(window));
        }
    }

    pub(crate) fn app_pid(&self, window: &Window) -> Option<i32> {
        if let Some(x11) = window.x11() {
            return x11.pid();
        }
        let client = window.wl_surface().client()?;
        Some(client.get_credentials(&self.display).ok()?.pid)
    }

    pub(crate) fn tell_x11_menus_drawn(&mut self, taking: &[Output]) {
        if self.x11.is_none() {
            return;
        }
        for output in taking {
            let area = output_area(output);
            let menus: Vec<WlSurface> = self
                .shell
                .x11_menus
                .iter()
                .filter(|menu| area.contains(menu.last_configure().loc))
                .filter_map(X11Window::wl_surface)
                .collect();
            if menus.is_empty() {
                continue;
            }
            let time = self.callback_time(output);
            for menu in &menus {
                scene::frame_done(menu, time);
            }
        }
    }

    fn add_x11_window(&mut self, x11: X11Window, surface: &WlSurface) {
        if self.shell.window_by_surface(surface).is_some() {
            return;
        }
        let id = self.shell.next_window_id();
        Self::watch_window(id, surface);
        self.shell.x11_menus.retain(|menu| *menu != x11);
        let filled = self.x11_filled_output(&x11);
        let (fullscreen, maximized) = (x11.is_fullscreen(), x11.is_maximized());
        let parent = self.x11_parent(&x11);
        let wants_frame = !x11.frameless() && !x11.is_override_redirect();
        let workspace = self.current_workspace();
        let mut window = Window::new_x11(id, x11, surface.clone(), workspace);
        window.x11_parent = parent;
        window.wants_frame = wants_frame;
        window.corner_scale = self.shell.desktop.look.corner_scale;
        self.shell.windows.push(window);
        // States it set itself before it was shown, as a game opening
        // fullscreen does, are preserved on map.
        if let Some(output) = filled {
            self.set_fullscreen_on(id, true, Some(&output));
        } else if fullscreen {
            self.set_fullscreen(id, true);
        } else if maximized {
            self.set_maximized(id, true);
        }
        self.open(id);
        // What it drew before it had a window of Meridian's.
        self.toplevel_committed(surface);
    }

    fn x11_filled_output(&self, x11: &X11Window) -> Option<Output> {
        if !x11.is_override_redirect() {
            return None;
        }
        let place = x11.last_configure();
        self.shell
            .outputs
            .iter()
            .find(|output| output_area(output) == place)
            .cloned()
    }

    fn x11_window(&self, x11: &X11Window) -> Option<WindowId> {
        self.shell
            .windows
            .iter()
            .find(|window| window.x11() == Some(x11))
            .map(|window| window.id)
    }

    fn x11_parent(&self, x11: &X11Window) -> Option<WlSurface> {
        let parent_id = x11.transient_for()?;
        if parent_id == x11.window_id() {
            return None;
        }
        let surface = self
            .shell
            .windows
            .iter()
            .find(|window| {
                window
                    .x11()
                    .is_some_and(|other| other.window_id() == parent_id)
            })
            .map(|window| window.wl_surface().clone())?;
        if self.x11_parent_would_loop(x11.window_id(), &surface) {
            return None;
        }
        Some(surface)
    }

    fn x11_parent_would_loop(&self, child: XWindow, parent: &WlSurface) -> bool {
        let mut at = Some(parent.clone());
        for _ in 0..self.shell.windows.len() {
            let Some(surface) = at else {
                return false;
            };
            let Some(window) = self.shell.window_by_surface(&surface) else {
                return false;
            };
            if window.x11().is_some_and(|other| other.window_id() == child) {
                return true;
            }
            at = window.parent();
        }
        at.is_some()
    }

    fn x11_grab(&self, x11: &X11Window) -> Option<WindowId> {
        let pointer = &self.seat.pointer;
        if !matches!(pointer.grab(), Some(PointerGrab::Click(_))) || pointer.pressed().is_empty() {
            return None;
        }
        self.x11_window(x11)
    }

    fn xwayland_ended(&mut self) {
        let Some(x11) = self.x11.take() else {
            return;
        };
        let soon = x11.started.elapsed() < RESTARTED_AFTER;
        for token in [x11.starting, x11.hearing].into_iter().flatten() {
            self.loop_handle.remove(token);
        }
        self.shell.x11_menus.clear();
        drop(x11);
        // What its apps copied and dragged went with them.
        for selection in [Selection::Clipboard, Selection::Primary] {
            self.x11_clear_selection(selection);
        }
        self.x11_drag_gone();
        self.x11_drag_target_gone();
        if soon {
            warn!("no X11 apps: Xwayland ended soon after it started");
            self.close_x11();
            return;
        }
        info!("Xwayland ended; the next X11 client starts it again");
        self.wait_for_x11();
    }

    fn known_x11(&self, window: XWindow) -> Option<X11Window> {
        self.x11.as_ref()?.windows.get(&window).cloned()
    }

    fn heard_from_x11(&mut self, heard: WmEvent) {
        match heard {
            WmEvent::Created {
                window,
                override_redirect,
                geometry,
                properties,
            } => {
                if let Some(x11) = &mut self.x11 {
                    let created = X11Window::new(
                        window,
                        &x11.shared,
                        override_redirect,
                        geometry,
                        properties,
                    );
                    x11.windows.insert(window, created);
                }
            }
            WmEvent::MapRequest { window, states } => {
                if let Some(x11) = self.known_x11(window) {
                    x11.set_override_redirect(false);
                    x11.set_client_states(states);
                    x11.map();
                }
            }
            WmEvent::OverrideMapped(window) => {
                if let Some(x11) = self.known_x11(window) {
                    x11.set_override_redirect(true);
                    if self.x11_window(&x11).is_none() && !self.shell.x11_menus.contains(&x11) {
                        self.shell.x11_menus.push(x11);
                    }
                }
            }
            WmEvent::Unmapped(window) => self.x11_unmapped(window),
            WmEvent::Destroyed(window) => {
                self.x11_unmapped(window);
                if let Some(x11) = &mut self.x11 {
                    x11.windows.remove(&window);
                    x11.icons.remove(&window);
                }
            }
            WmEvent::ConfigureRequest {
                window,
                x,
                y,
                width,
                height,
            } => self.x11_configure_request(window, x, y, width, height),
            WmEvent::Placed { window, geometry } => self.x11_placed(window, geometry),
            WmEvent::Properties { window, properties } => {
                if let Some(x11) = self.known_x11(window) {
                    let had = x11.set_properties(properties);
                    self.x11_properties_changed(&x11, &had);
                }
            }
            WmEvent::StateRequest {
                window,
                states,
                mask,
            } => self.x11_state_request(window, states, mask),
            WmEvent::Minimize(window) => {
                if let Some(id) = self.known_x11(window).and_then(|x11| self.x11_window(&x11)) {
                    self.set_minimized(id, true);
                }
            }
            WmEvent::MoveResize { window, edge } => self.x11_move_resize(window, edge),
            WmEvent::Activate { window, active } => self.x11_activate(window, active),
            WmEvent::SurfaceSerial { window, serial } => self.x11_serial_heard(window, serial),
            WmEvent::Icon(window, image) => {
                if let Some(x11) = &mut self.x11 {
                    match image {
                        Some(image) => x11.icons.insert(window, Arc::new(image)),
                        None => x11.icons.remove(&window),
                    };
                }
            }
            WmEvent::Pid(window, pid) => self.x11_pid_found(window, pid),
            WmEvent::Offered(selection, mime_types) => {
                self.x11_set_selection(selection, mime_types);
            }
            WmEvent::Cleared(selection) => self.x11_clear_selection(selection),
            WmEvent::Wanted {
                selection,
                mime_type,
                fd,
            } => self.send_selection_to_x11(selection, mime_type, fd.as_fd()),
            WmEvent::DragStarted => self.x11_drag_started(),
            WmEvent::DragGone => self.x11_drag_gone(),
            WmEvent::DragOffered {
                mime_types,
                actions,
            } => self.x11_drag_offered(mime_types, &actions),
            WmEvent::DragActions(actions) => self.x11_drag_actions(&actions),
            WmEvent::DragStatus { accepted, action } => self.x11_drag_status(accepted, action),
            WmEvent::DragFinished { accepted, action } => self.x11_drag_finished(accepted, action),
            WmEvent::DragWanted { mime_type, fd } => self.x11_drag_wanted(mime_type, fd),
            // Not from within its own window manager's events.
            WmEvent::Gone => {
                self.loop_handle.insert_idle(State::xwayland_ended);
            }
        }
    }

    fn x11_unmapped(&mut self, window: XWindow) {
        let Some(x11) = self.known_x11(window) else {
            return;
        };
        self.shell.x11_menus.retain(|menu| *menu != x11);
        let surface = self
            .x11_window(&x11)
            .and_then(|id| self.shell.window(id))
            .map(|shown| shown.wl_surface().clone());
        if let Some(surface) = surface {
            self.remove_window(&surface);
        }
        if let Some((surface, hook)) = x11.set_surface(None, None) {
            compositor::remove_pre_commit_hook(&surface, hook);
        }
        if let Some(xwayland) = &mut self.x11 {
            xwayland
                .windows_by_serial
                .retain(|_, paired| *paired != window);
        }
    }

    fn x11_configure_request(
        &mut self,
        window: XWindow,
        x: Option<i32>,
        y: Option<i32>,
        width: Option<u32>,
        height: Option<u32>,
    ) {
        let Some(x11) = self.known_x11(window) else {
            return;
        };
        let scale = self.x11.as_ref().map_or(1.0, |x11| x11.shared.scale());
        let logical = |value: i32| (f64::from(value) / scale).round() as i32;
        let (x, y) = (x.map(logical), y.map(logical));
        let (width, height) = (
            width.map(|width| logical(width.cast_signed())),
            height.map(|height| logical(height.cast_signed())),
        );
        let Some(id) = self.x11_window(&x11) else {
            // Not shown yet: it starts as it asks.
            let mut geometry = x11.last_configure();
            geometry.loc = Point::from((x.unwrap_or(geometry.loc.x), y.unwrap_or(geometry.loc.y)));
            geometry.size = Size::from((
                width.unwrap_or(geometry.size.w),
                height.unwrap_or(geometry.size.h),
            ));
            x11.configure(geometry);
            return;
        };
        // A floating window takes the size it asks for; where windows go,
        // and the size of any other, is Meridian's to say.
        let Some(shown) = self.shell.window(id) else {
            return;
        };
        let floating = !shown.fitted() && !shown.fullscreen();
        if floating && (width.is_some() || height.is_some()) {
            let had = shown.asked_size().unwrap_or(shown.geometry().size);
            shown.ask_size(Some(Size::from((
                width.unwrap_or(had.w),
                height.unwrap_or(had.h),
            ))));
        }
        shown.configure_anyway();
    }

    fn x11_placed(&mut self, window: XWindow, geometry: Geometry) {
        let Some(x11) = self.known_x11(window) else {
            return;
        };
        x11.set_geometry(geometry);
        if !x11.is_override_redirect() {
            return;
        }
        let filled = self.x11_filled_output(&x11);
        match (self.x11_window(&x11), filled) {
            (None, Some(_)) => {
                if let Some(surface) = x11.wl_surface() {
                    self.add_x11_window(x11, &surface);
                }
            }
            (Some(id), None) => {
                let surface = self
                    .shell
                    .window(id)
                    .map(|shown| shown.wl_surface().clone());
                if let Some(surface) = surface {
                    self.remove_window(&surface);
                }
                self.shell.x11_menus.push(x11);
            }
            (Some(id), Some(output)) => {
                let moved = self
                    .shell
                    .window(id)
                    .is_some_and(|shown| shown.fullscreen_on.as_ref() != Some(&output));
                if moved {
                    self.set_fullscreen_on(id, true, Some(&output));
                }
            }
            (None, None) => {}
        }
    }

    fn x11_properties_changed(&mut self, x11: &X11Window, had: &wm::Properties) {
        let Some(id) = self.x11_window(x11) else {
            return;
        };
        if x11.title() != had.title && self.shell.window(id).is_some_and(|window| window.mapped) {
            self.notify(WindowChange::Title, id);
        }
        if x11.frameless() != had.frameless
            && let Some(shown) = self.shell.window_mut(id)
        {
            shown.wants_frame = !x11.frameless();
            self.apply_titlebar_rule(id);
        }
        if x11.transient_for() != had.transient_for {
            let parent = self.x11_parent(x11);
            if let Some(shown) = self.shell.window_mut(id) {
                shown.x11_parent = parent;
            }
        }
    }

    fn x11_state_request(&mut self, window: XWindow, states: States, mask: States) {
        let Some(x11) = self.known_x11(window) else {
            return;
        };
        // A dialog's own say on whether it is modal is taken as it is.
        if mask.contains(States::MODAL) {
            x11.set_states(states, States::MODAL);
        }
        let Some(id) = self.x11_window(&x11) else {
            return;
        };
        if mask.contains(States::MAXIMIZED) {
            self.set_maximized(id, states.contains(States::MAXIMIZED));
        }
        if mask.contains(States::FULLSCREEN) {
            self.set_fullscreen(id, states.contains(States::FULLSCREEN));
        }
        if mask.contains(States::DEMANDS_ATTENTION) && states.contains(States::DEMANDS_ATTENTION) {
            self.want_attention(id);
        }
    }

    fn x11_move_resize(&mut self, window: XWindow, edge: Option<Edge>) {
        let Some(id) = self.known_x11(window).and_then(|x11| self.x11_grab(&x11)) else {
            return;
        };
        let Some(edge) = edge else {
            self.start_move(id, Serial::next(), self.shell.pointer);
            return;
        };
        let edge = match edge {
            Edge::Top => xdg_toplevel::ResizeEdge::Top,
            Edge::Bottom => xdg_toplevel::ResizeEdge::Bottom,
            Edge::Left => xdg_toplevel::ResizeEdge::Left,
            Edge::TopLeft => xdg_toplevel::ResizeEdge::TopLeft,
            Edge::BottomLeft => xdg_toplevel::ResizeEdge::BottomLeft,
            Edge::Right => xdg_toplevel::ResizeEdge::Right,
            Edge::TopRight => xdg_toplevel::ResizeEdge::TopRight,
            Edge::BottomRight => xdg_toplevel::ResizeEdge::BottomRight,
        };
        self.start_resize(id, edge.into(), Serial::next(), self.shell.pointer);
    }

    fn x11_activate(&mut self, window: XWindow, active: Option<XWindow>) {
        let Some(id) = self.known_x11(window).and_then(|x11| self.x11_window(&x11)) else {
            return;
        };
        let from_focused = active.is_some_and(|active| {
            self.focused()
                .and_then(|id| self.shell.window(id))
                .and_then(Window::x11)
                .is_some_and(|focused| focused.window_id() == active)
        });
        if from_focused || self.take_layer_grant() {
            self.activate_window(id);
        } else {
            self.want_attention(id);
        }
    }

    fn x11_serial_heard(&mut self, window: XWindow, serial: u64) {
        let Some(xwayland) = &mut self.x11 else {
            return;
        };
        xwayland
            .surfaces_by_serial
            .retain(|_, surface| surface.is_alive());
        match xwayland.surfaces_by_serial.remove(&serial) {
            Some(surface) => self.x11_matched(window, &surface),
            None => {
                xwayland.windows_by_serial.insert(serial, window);
            }
        }
    }

    /// A surface of Xwayland's was given `serial`: matched now if the
    /// window manager heard it first. False when it is not above the last
    /// one given, as every serial must be.
    pub(crate) fn x11_serial_committed(&mut self, surface: &WlSurface, serial: u64) -> bool {
        let Some(xwayland) = &mut self.x11 else {
            return true;
        };
        if serial <= xwayland.last_serial {
            return false;
        }
        xwayland.last_serial = serial;
        match xwayland.windows_by_serial.remove(&serial) {
            Some(window) => self.x11_matched(window, surface),
            None => {
                xwayland.surfaces_by_serial.insert(serial, surface.clone());
            }
        }
        true
    }

    fn x11_matched(&mut self, window: XWindow, surface: &WlSurface) {
        let Some(x11) = self.known_x11(window) else {
            return;
        };
        let hook = compositor::add_pre_commit_hook(surface, move |state, surface| {
            state.lay_x11_opaque_region(window, surface);
        });
        if let Some((before, hook)) = x11.set_surface(Some(surface.clone()), Some(hook)) {
            compositor::remove_pre_commit_hook(&before, hook);
        }
        if !x11.is_override_redirect() || self.x11_filled_output(&x11).is_some() {
            self.add_x11_window(x11, surface);
        }
    }

    fn lay_x11_opaque_region(&self, window: XWindow, surface: &WlSurface) {
        let Some(x11) = self.known_x11(window) else {
            return;
        };
        let region = match x11.opaque_region() {
            Opaque::Lay(rects) => Some(RegionAttributes::from_rects(rects)),
            Opaque::Clear => None,
            Opaque::Leave => return,
        };
        compositor::with_states(surface, |states| {
            states
                .cached_state
                .get::<SurfaceAttributes>()
                .pending()
                .opaque_region = region;
        });
    }

    fn x11_pid_found(&mut self, window: XWindow, pid: i32) {
        let Some(x11) = self.known_x11(window) else {
            return;
        };
        if !x11.set_found_pid(pid) {
            return;
        }
        if let Some(id) = self.x11_window(&x11)
            && self.focused() == Some(id)
        {
            self.prioritize(Some(id));
        }
    }

    pub(crate) fn offer_selection_to_x11(
        &mut self,
        selection: Selection,
        mime_types: Option<Vec<String>>,
    ) {
        if let Some(x11) = &self.x11 {
            x11.shared.ask(Asked::Own {
                selection,
                mime_types,
            });
        }
    }

    pub(crate) fn x11_shared(&self) -> Option<Rc<Shared>> {
        self.x11.as_ref().map(|x11| Rc::clone(&x11.shared))
    }

    pub(crate) fn x11_window_of_surface(
        &self,
        surface: &WlSurface,
    ) -> Option<(XWindow, Rc<Shared>)> {
        let x11 = self.x11.as_ref()?;
        let window = x11
            .windows
            .values()
            .find(|window| window.wl_surface().as_ref() == Some(surface))?;
        Some((window.window_id(), Rc::clone(&x11.shared)))
    }

    pub(crate) fn x11_root_point(&self, point: Point<f64, Logical>) -> Option<(i16, i16)> {
        let scale = self.x11.as_ref()?.shared.scale();
        let at = |value: f64| {
            let value = (value * scale)
                .round()
                .clamp(f64::from(i16::MIN), f64::from(i16::MAX));
            value as i16
        };
        Some((at(point.x), at(point.y)))
    }

    pub(crate) fn read_x11_selection(
        &mut self,
        selection: Selection,
        mime_type: String,
        fd: OwnedFd,
    ) {
        if let Some(x11) = &self.x11 {
            x11.shared.ask(Asked::Read {
                selection,
                mime_type,
                fd,
            });
        }
    }
}

impl Shell {
    /// The X11 menu or tooltip at `point`, topmost first. A dragged icon
    /// is never there, so what is under it gets the drop.
    pub fn x11_menu_under(&self, point: Point<f64, Logical>) -> Option<SurfaceHit> {
        self.x11_menus
            .iter()
            .rev()
            .filter(|menu| menu.window_type() != Some(WindowType::Dnd))
            .find_map(|menu| {
                let at = menu.last_configure().loc;
                let (surface, origin) = scene::under(&menu.wl_surface()?, point - at.to_f64(), at)?;
                Some((surface, origin.to_f64()))
            })
    }
}

fn cursor(theme: &str, size: u32, scale: f64) -> Option<Asked> {
    let pixels = (f64::from(size) * scale).round() as u32;
    let theme = xcursor::CursorTheme::load(theme);
    let image = std::iter::once(CursorIcon::Default.name())
        .chain(CursorIcon::Default.alt_names().iter().copied())
        .find_map(|name| theme.load_icon(name))
        .and_then(|path| fs::read(path).ok())
        .and_then(|content| xcursor::parser::parse_xcursor(&content))
        .and_then(|images| {
            images
                .into_iter()
                .min_by_key(|image| image.size.abs_diff(pixels))
        })?;
    Some(Asked::Cursor {
        width: u16::try_from(image.width).ok()?,
        height: u16::try_from(image.height).ok()?,
        hotspot: (
            u16::try_from(image.xhot).ok()?,
            u16::try_from(image.yhot).ok()?,
        ),
        // Premultiplied ARGB in this machine's order, as the server takes
        // a cursor's pixels.
        pixels: image.pixels_argb,
    })
}

fn xsettings(scale: f64, desktop: &Desktop) -> Asked {
    use meridian_config::groups::{Antialiasing, Hinting};
    let look = &desktop.look;
    let toolkits = look.toolkits.as_ref();
    let text_scaling = toolkits.map_or(1.0, |toolkits| toolkits.text_scaling);
    // GTK scales its windows by a whole number only, and its text by the
    // rest.
    let whole = scale.floor().max(1.0);
    let dpi = |dpi: f64| Setting::from((dpi * text_scaling * 1024.0).round() as i32);
    let mut settings = vec![
        ("Xft/DPI", dpi(DPI * scale)),
        ("Gdk/WindowScalingFactor", Setting::from(whole as i32)),
        ("Gdk/UnscaledDPI", dpi(DPI * scale / whole)),
        ("Gtk/EnableAnimations", desktop.animations.enabled.into()),
    ];
    if let Some(toolkits) = toolkits {
        let subpixel = toolkits.antialiasing == Antialiasing::Subpixel;
        settings.extend([
            ("Net/ThemeName", toolkits.theme.as_str().into()),
            ("Net/IconThemeName", look.icon_theme.as_str().into()),
            ("Gtk/FontName", toolkits.font.as_str().into()),
            (
                "Xft/Antialias",
                (toolkits.antialiasing != Antialiasing::None).into(),
            ),
            ("Xft/RGBA", if subpixel { "rgb" } else { "none" }.into()),
            ("Xft/Hinting", (toolkits.hinting != Hinting::None).into()),
            (
                "Xft/HintStyle",
                format!("hint{}", toolkits.hinting.name()).as_str().into(),
            ),
            ("Net/SoundThemeName", toolkits.sound_theme.as_str().into()),
            ("Net/EnableEventSounds", toolkits.event_sounds.into()),
            (
                "Gtk/DecorationLayout",
                toolkits.button_layout.as_str().into(),
            ),
        ]);
    }
    if !look.cursor_theme.is_empty() {
        // In the server's pixels, as the root window's cursor is.
        let size = (f64::from(look.cursor_size) * scale).round() as i32;
        settings.extend([
            ("Gtk/CursorThemeName", look.cursor_theme.as_str().into()),
            ("Gtk/CursorThemeSize", size.into()),
        ]);
    }
    Asked::Settings(
        settings
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use meridian_config::groups::{Antialiasing, Hinting};

    use super::xsettings;
    use crate::{
        settings::{Desktop, ToolkitLook},
        xwayland::wm::{Asked, Setting},
    };

    fn told(scale: f64, desktop: &Desktop) -> std::collections::HashMap<String, Setting> {
        let Asked::Settings(settings) = xsettings(scale, desktop) else {
            panic!("settings");
        };
        settings.into_iter().collect()
    }

    #[test]
    fn a_scale_of_one_and_a_half_is_told_as_dpi_and_a_whole_factor() {
        let told = told(1.5, &Desktop::default());
        assert_eq!(told["Xft/DPI"], Setting::Integer(147_456));
        assert_eq!(told["Gdk/WindowScalingFactor"], Setting::Integer(1));
        assert_eq!(told["Gdk/UnscaledDPI"], Setting::Integer(147_456));
        assert!(!told.contains_key("Net/ThemeName"));
    }

    #[test]
    fn the_look_is_told_as_x11_toolkits_name_it() {
        let mut desktop = Desktop::default();
        desktop.animations.enabled = false;
        desktop.look.icon_theme = "Papirus".to_owned();
        desktop.look.cursor_theme = "Adwaita".to_owned();
        desktop.look.cursor_size = 24;
        desktop.look.toolkits = Some(ToolkitLook {
            theme: "Adwaita-dark".to_owned(),
            font: "Sans 11".to_owned(),
            antialiasing: Antialiasing::Subpixel,
            hinting: Hinting::Slight,
            text_scaling: 1.25,
            sound_theme: "freedesktop".to_owned(),
            event_sounds: true,
            button_layout: "close:".to_owned(),
        });
        let told = told(2.0, &desktop);
        let string = |value: &str| Setting::String(value.to_owned());
        assert_eq!(told["Net/ThemeName"], string("Adwaita-dark"));
        assert_eq!(told["Net/IconThemeName"], string("Papirus"));
        assert_eq!(told["Gtk/FontName"], string("Sans 11"));
        assert_eq!(told["Xft/Antialias"], Setting::Integer(1));
        assert_eq!(told["Xft/RGBA"], string("rgb"));
        assert_eq!(told["Xft/Hinting"], Setting::Integer(1));
        assert_eq!(told["Xft/HintStyle"], string("hintslight"));
        assert_eq!(told["Net/SoundThemeName"], string("freedesktop"));
        assert_eq!(told["Net/EnableEventSounds"], Setting::Integer(1));
        assert_eq!(told["Gtk/DecorationLayout"], string("close:"));
        assert_eq!(told["Gtk/EnableAnimations"], Setting::Integer(0));
        assert_eq!(told["Gtk/CursorThemeName"], string("Adwaita"));
        assert_eq!(told["Gtk/CursorThemeSize"], Setting::Integer(48));
        // Text a quarter larger, on windows scaled by two.
        assert_eq!(told["Xft/DPI"], Setting::Integer(245_760));
        assert_eq!(told["Gdk/UnscaledDPI"], Setting::Integer(122_880));
    }
}
