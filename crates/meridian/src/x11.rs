//! X11 apps, through Xwayland, which Meridian runs and is the window manager
//! of. It is started with the session, as it can only be made a client of
//! Meridian's by starting it, and again whenever it ends. X11 windows are
//! Meridian's windows; their menus and tooltips are drawn over them where
//! they put themselves.
//!
//! X11 apps scale themselves: Xwayland draws at the largest output's scale,
//! told to them as Xft/DPI, and Meridian shows its buffers pixel for pixel.

use std::{
    collections::HashMap,
    fs,
    os::{fd::OwnedFd, unix::fs::PermissionsExt, unix::net::UnixStream},
    path::Path,
    process::Stdio,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use smithay::{
    desktop::utils::send_frames_surface_tree,
    input::pointer::CursorIcon,
    output::Output,
    reexports::{
        calloop::{RegistrationToken, channel},
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{Client, Resource, protocol::wl_surface::WlSurface},
    },
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Size},
    wayland::{
        compositor::SurfaceData,
        selection::{
            SelectionTarget,
            data_device::{
                clear_data_device_selection, current_data_device_selection_userdata,
                request_data_device_client_selection, set_data_device_selection,
            },
            primary_selection::{
                clear_primary_selection, current_primary_selection_userdata,
                request_primary_client_selection, set_primary_selection,
            },
        },
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
    xwayland::{
        X11Surface, X11Wm, XWayland, XWaylandClientData, XWaylandEvent, XwmHandler,
        xwm::{Reorder, ResizeEdge, WmInputModel, WmWindowProperty, WmWindowType, XwmId},
    },
};
use tracing::{info, warn};
use x11rb::{
    connection::Connection,
    protocol::{
        res::{ClientIdMask, ClientIdSpec, ConnectionExt as _},
        xproto::{
            AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, InputFocus,
            Window as XWindow,
        },
    },
    rust_connection::RustConnection,
};

use crate::{
    control::{Image, WindowChange},
    render::SurfaceHit,
    scene,
    shell::output_area,
    state::{Shell, State},
    window::{Window, WindowId},
};

const SOCKETS: &str = "/tmp/.X11-unix";
/// The largest of the icons an X11 window sets that is taken.
const LARGEST_ICON: u32 = 256;
const DPI: f64 = 96.0;
/// How long Xwayland runs for before it is started again when it ends.
const RESTARTED_AFTER: Duration = Duration::from_secs(10);

pub struct Xwayland {
    display: u32,
    client: Client,
    starting: RegistrationToken,
    wm: Option<X11Wm>,
    own: Option<Own>,
    focused: Option<XWindow>,
    scale: f64,
    started: Instant,
    /// The icon each X11 window set itself, as Wine gives a program's
    /// windows the one in its executable.
    pub icons: HashMap<XWindow, Arc<Image>>,
}

struct Own {
    connection: Arc<RustConnection>,
    atoms: Atoms,
    reading: mpsc::Sender<Lookup>,
}

#[derive(Clone, Copy)]
struct Atoms {
    protocols: u32,
    take_focus: u32,
    icon: u32,
}

enum Heard {
    Connected(Arc<RustConnection>, Atoms, mpsc::Sender<Lookup>),
    Icon(XWindow, Option<Image>),
    Pid(XWindow, Option<i32>),
}

enum Lookup {
    Icon(XWindow),
    Pid(XWindow),
}

impl Xwayland {
    /// The display's name, as `DISPLAY` has it.
    pub fn name(&self) -> String {
        format!(":{}", self.display)
    }
}

impl State {
    /// Starts Xwayland on a free display, named in the environment of what
    /// is started from now on.
    pub fn open_x11(&mut self) {
        self.start_xwayland(None);
        if let Some(x11) = &self.x11 {
            self.environment.push(("DISPLAY".into(), x11.name().into()));
        }
    }

    fn start_xwayland(&mut self, display: Option<u32>) {
        if let Err(error) = make_sockets_directory() {
            warn!("no X11 apps: {SOCKETS}: {error}");
            return;
        }
        let spawned = XWayland::spawn(
            &self.display,
            display,
            std::iter::empty::<(&str, &str)>(),
            std::iter::empty::<&str>(),
            true,
            Stdio::null(),
            Stdio::null(),
            |_| (),
        );
        let (xwayland, client) = match spawned {
            Ok(spawned) => spawned,
            Err(error) => {
                warn!("no X11 apps: Xwayland does not start: {error}");
                return;
            }
        };
        let display = xwayland.display_number();
        let starting = self
            .loop_handle
            .insert_source(xwayland, |event, (), state| match event {
                XWaylandEvent::Ready { x11_socket, .. } => state.xwayland_ready(x11_socket),
                XWaylandEvent::Error => {
                    warn!("no X11 apps: Xwayland ended as it started");
                    if let Some(x11) = state.x11.take() {
                        state.loop_handle.remove(x11.starting);
                    }
                }
            });
        let starting = match starting {
            Ok(token) => token,
            Err(error) => {
                warn!("no X11 apps: {error}");
                return;
            }
        };
        self.x11 = Some(Xwayland {
            display,
            client,
            starting,
            wm: None,
            own: None,
            focused: None,
            scale: 1.0,
            started: Instant::now(),
            icons: HashMap::new(),
        });
        self.scale_x11();
    }

    fn xwayland_ready(&mut self, socket: UnixStream) {
        let handle = self.loop_handle.clone();
        let (theme, size) = self.shell.cursor.theme();
        let (theme, size) = (theme.to_owned(), size);
        let Some(x11) = &mut self.x11 else {
            return;
        };
        let wm = match X11Wm::start_wm(handle.clone(), &self.display, socket, x11.client.clone()) {
            Ok(wm) => wm,
            Err(error) => {
                warn!("no X11 apps: cannot manage Xwayland's windows: {error}");
                return;
            }
        };
        info!("X11 apps on {}", x11.name());
        let wm = x11.wm.insert(wm);
        set_cursor(wm, &theme, size, x11.scale);
        set_xsettings(wm, x11.scale);
        let (told, heard) = channel::channel();
        let inserted = handle.insert_source(heard, |event, (), state: &mut State| {
            let (channel::Event::Msg(heard), Some(x11)) = (event, &mut state.x11) else {
                return;
            };
            match heard {
                Heard::Connected(connection, atoms, reading) => {
                    x11.own = Some(Own {
                        connection,
                        atoms,
                        reading,
                    });
                    for window in state.shell.windows.iter().filter_map(Window::x11) {
                        x11.read_icon(window);
                        x11.look_up_pid(window);
                    }
                    let focused = state
                        .seat
                        .get_keyboard()
                        .and_then(|keyboard| keyboard.current_focus());
                    state.focus_x11(focused.as_ref());
                }
                Heard::Icon(window, image) => {
                    match image {
                        Some(image) => x11.icons.insert(window, Arc::new(image)),
                        None => x11.icons.remove(&window),
                    };
                }
                Heard::Pid(window, pid) => state.x11_pid_found(window, pid),
            }
        });
        if let Err(error) = inserted {
            warn!("X11 windows are not given the keyboard: {error}");
            return;
        }
        let name = x11.name();
        let read = std::thread::Builder::new()
            .name("x11-reader".to_owned())
            .spawn(move || {
                // Ends with the X server, or with Meridian's end of it.
                if let Err(error) = read(&name, &told) {
                    info!("stopped reading from the X11 server: {error}");
                }
            });
        if let Err(error) = read {
            warn!("X11 windows are not given the keyboard: {error}");
        }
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
            .map(|output| output.current_scale().fractional_scale())
            .fold(1.0, f64::max);
        let Some(x11) = &mut self.x11 else {
            return;
        };
        if x11.scale.total_cmp(&scale).is_eq() {
            return;
        }
        x11.scale = scale;
        if let Some(data) = x11.client.get_data::<XWaylandClientData>() {
            data.compositor_state.set_client_scale(scale);
        }
        // Outputs are told anew at the scale their X11 server sees them.
        for output in &self.shell.outputs {
            output.change_current_state(None, None, None, None);
        }
        if let Some(wm) = &mut x11.wm {
            let (theme, size) = self.shell.cursor.theme();
            set_cursor(wm, theme, size, scale);
            set_xsettings(wm, scale);
        }
        for window in &self.shell.windows {
            if window.x11().is_some() {
                window.configure_anyway();
            }
        }
    }

    pub(crate) fn focus_x11(&mut self, focused: Option<&WlSurface>) {
        let window = focused
            .and_then(|surface| self.shell.window_by_surface(surface))
            .and_then(Window::x11)
            .cloned();
        let Some(x11) = &mut self.x11 else {
            return;
        };
        let Some(own) = &x11.own else {
            return;
        };
        let connection = &own.connection;
        match window {
            Some(window) => {
                let model = window.input_model();
                if matches!(model, WmInputModel::Passive | WmInputModel::LocallyActive) {
                    let _ = connection
                        .set_input_focus(InputFocus::NONE, window.window_id(), x11rb::CURRENT_TIME)
                        .map(x11rb::cookie::VoidCookie::ignore_error);
                }
                if matches!(
                    model,
                    WmInputModel::LocallyActive | WmInputModel::GloballyActive
                ) {
                    let event = ClientMessageEvent::new(
                        32,
                        window.window_id(),
                        own.atoms.protocols,
                        [own.atoms.take_focus, x11rb::CURRENT_TIME, 0, 0, 0],
                    );
                    let _ = connection
                        .send_event(false, window.window_id(), EventMask::NO_EVENT, event)
                        .map(x11rb::cookie::VoidCookie::ignore_error);
                }
                x11.focused = Some(window.window_id());
                // Above the others on X11 too, which X11 apps placing their
                // own windows go by.
                if let Some(wm) = &mut x11.wm {
                    let _ = wm.raise_window(&window);
                }
            }
            None if x11.focused.take().is_some() => {
                let _ = connection
                    .set_input_focus(InputFocus::NONE, x11rb::NONE, x11rb::CURRENT_TIME)
                    .map(x11rb::cookie::VoidCookie::ignore_error);
            }
            None => {}
        }
        let _ = connection.flush();
    }

    pub(crate) fn app_pid(&self, window: &Window) -> Option<i32> {
        if window.x11().is_some() {
            return window.x11_pid;
        }
        let client = window.wl_surface().client()?;
        Some(client.get_credentials(&self.display).ok()?.pid)
    }

    pub(crate) fn tell_x11_menus_drawn(&self) {
        let time = self.started.elapsed();
        for output in &self.shell.outputs {
            let area = output_area(output);
            let on_output = |_: &WlSurface, _: &SurfaceData| Some(output.clone());
            let menus = self
                .shell
                .x11_menus
                .iter()
                .filter(|menu| area.contains(menu.last_configure().loc))
                .filter_map(X11Surface::wl_surface);
            for menu in menus {
                send_frames_surface_tree(&menu, output, time, Some(Duration::ZERO), on_output);
            }
        }
    }

    fn add_x11_window(&mut self, x11: X11Surface, surface: &WlSurface) {
        if self.shell.window_by_surface(surface).is_some() {
            return;
        }
        let id = self.shell.next_window_id();
        Self::watch_window(id, surface);
        if let Some(xwayland) = &self.x11 {
            xwayland.read_icon(&x11);
            xwayland.look_up_pid(&x11);
        }
        self.shell.x11_menus.retain(|menu| *menu != x11);
        let filled = self.x11_filled_output(&x11);
        let (fullscreen, maximized) = (x11.is_fullscreen(), x11.is_maximized());
        let parent = self.x11_parent(&x11);
        let wants_frame = !x11.is_decorated() && !x11.is_override_redirect();
        // What the client says until the server, asked away from the loop,
        // answers.
        let pid = x11.pid().and_then(|pid| i32::try_from(pid).ok());
        let workspace = self.current_workspace();
        let mut window = Window::new_x11(id, x11, surface.clone(), workspace);
        window.x11_parent = parent;
        window.wants_frame = wants_frame;
        window.x11_pid = pid;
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

    fn x11_filled_output(&self, x11: &X11Surface) -> Option<Output> {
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

    fn x11_window(&self, x11: &X11Surface) -> Option<WindowId> {
        self.shell
            .windows
            .iter()
            .find(|window| window.x11() == Some(x11))
            .map(|window| window.id)
    }

    fn x11_parent(&self, x11: &X11Surface) -> Option<WlSurface> {
        let parent = x11.is_transient_for()?;
        self.shell
            .windows
            .iter()
            .find(|window| window.x11().is_some_and(|x11| x11.window_id() == parent))
            .map(|window| window.wl_surface().clone())
    }

    fn x11_grab(&self, x11: &X11Surface) -> Option<(WindowId, u32)> {
        let pointer = self.seat.get_pointer()?;
        if !pointer.is_grabbed() {
            return None;
        }
        let button = pointer.grab_start_data()?.button;
        Some((self.x11_window(x11)?, button))
    }

    fn restart_xwayland(&mut self) {
        let Some(x11) = self.x11.take() else {
            return;
        };
        let display = x11.display;
        let soon = x11.started.elapsed() < RESTARTED_AFTER;
        self.loop_handle.remove(x11.starting);
        self.shell.x11_menus.clear();
        drop(x11);
        if soon {
            warn!("no X11 apps: Xwayland ended soon after it started");
            return;
        }
        warn!("Xwayland ended; starting it again");
        self.start_xwayland(Some(display));
    }
}

impl Shell {
    /// The X11 menu or tooltip at `point`, topmost first. A dragged icon
    /// is never there, so what is under it gets the drop.
    pub fn x11_menu_under(&self, point: Point<f64, Logical>) -> Option<SurfaceHit> {
        self.x11_menus
            .iter()
            .rev()
            .filter(|menu| menu.window_type() != Some(WmWindowType::Dnd))
            .find_map(|menu| {
                let at = menu.last_configure().loc;
                let (surface, origin) = scene::under(&menu.wl_surface()?, point - at.to_f64(), at)?;
                Some((surface, origin.to_f64()))
            })
    }
}

impl Xwayland {
    fn read_icon(&self, window: &X11Surface) {
        if let Some(own) = &self.own {
            let _ = own.reading.send(Lookup::Icon(window.window_id()));
        }
    }

    fn look_up_pid(&self, window: &X11Surface) {
        if let Some(own) = &self.own {
            let _ = own.reading.send(Lookup::Pid(window.window_id()));
        }
    }
}

impl State {
    fn x11_pid_found(&mut self, window: XWindow, pid: Option<i32>) {
        let Some(pid) = pid else {
            return;
        };
        let Some(found) = self
            .shell
            .windows
            .iter_mut()
            .find(|found| found.x11().is_some_and(|x11| x11.window_id() == window))
        else {
            return;
        };
        if found.x11_pid == Some(pid) {
            return;
        }
        found.x11_pid = Some(pid);
        let id = found.id;
        if self.focused() == Some(id) {
            self.prioritize(Some(id));
        }
    }
}

impl XWaylandShellHandler for State {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }

    fn surface_associated(&mut self, _xwm: XwmId, surface: WlSurface, window: X11Surface) {
        // Menus and tooltips are drawn as they are; one filling a display,
        // as a game's fullscreen window placed by itself is, is a window.
        if !window.is_override_redirect() || self.x11_filled_output(&window).is_some() {
            self.add_x11_window(window, &surface);
        }
    }
}

impl XwmHandler for State {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.x11
            .as_mut()
            .and_then(|x11| x11.wm.as_mut())
            .expect("X11 events come while the window manager runs")
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Err(error) = window.set_mapped(true) {
            warn!("an X11 window not shown: {error}");
        }
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        if self.x11_window(&window).is_none() {
            self.shell.x11_menus.push(window);
        }
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.shell.x11_menus.retain(|menu| *menu != window);
        let surface = self
            .x11_window(&window)
            .and_then(|id| self.shell.window(id))
            .map(|shown| shown.wl_surface().clone());
        if let Some(surface) = surface {
            self.remove_window(&surface);
        }
        if !window.is_override_redirect() {
            let _ = window.set_mapped(false);
        }
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.shell.x11_menus.retain(|menu| *menu != window);
        if let Some(x11) = &mut self.x11 {
            x11.icons.remove(&window.window_id());
        }
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        let asked = |given: Option<u32>, had: i32| given.map_or(had, u32::cast_signed);
        let Some(id) = self.x11_window(&window) else {
            // Not shown yet: it starts as it asks.
            let mut geometry = window.last_configure();
            geometry.loc = Point::from((x.unwrap_or(geometry.loc.x), y.unwrap_or(geometry.loc.y)));
            geometry.size = Size::from((asked(w, geometry.size.w), asked(h, geometry.size.h)));
            let _ = window.configure(geometry);
            return;
        };
        // A floating window takes the size it asks for; where windows go,
        // and the size of any other, is Meridian's to say.
        let floating = self
            .shell
            .window(id)
            .is_some_and(|window| !window.fitted() && !window.fullscreen());
        if let Some(window) = self.shell.window(id) {
            if floating && (w.is_some() || h.is_some()) {
                let had = window.asked_size().unwrap_or(window.geometry().size);
                window.ask_size(Some(Size::from((asked(w, had.w), asked(h, had.h)))));
            }
            window.configure_anyway();
        }
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _geometry: Rectangle<i32, Logical>,
        _above: Option<XWindow>,
    ) {
        if !window.is_override_redirect() {
            return;
        }
        let filled = self.x11_filled_output(&window);
        match (self.x11_window(&window), filled) {
            (None, Some(_)) => {
                if let Some(surface) = window.wl_surface() {
                    self.add_x11_window(window, &surface);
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
                self.shell.x11_menus.push(window);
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

    fn property_notify(&mut self, _xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        match property {
            WmWindowProperty::Title => {
                if let Some(id) = self.x11_window(&window)
                    && self.shell.window(id).is_some_and(|window| window.mapped)
                {
                    self.notify(WindowChange::Title, id);
                }
            }
            WmWindowProperty::MotifHints => {
                if let Some(id) = self.x11_window(&window)
                    && let Some(shown) = self.shell.window_mut(id)
                {
                    shown.wants_frame = !window.is_decorated();
                    self.apply_titlebar_rule(id);
                }
            }
            WmWindowProperty::TransientFor => {
                let parent = self.x11_parent(&window);
                if let Some(id) = self.x11_window(&window)
                    && let Some(window) = self.shell.window_mut(id)
                {
                    window.x11_parent = parent;
                }
            }
            WmWindowProperty::Other(atom)
                if self
                    .x11
                    .as_ref()
                    .and_then(|x11| x11.own.as_ref())
                    .is_some_and(|own| own.atoms.icon == atom) =>
            {
                if let Some(x11) = &self.x11 {
                    x11.read_icon(&window);
                }
            }
            _ => {}
        }
    }

    fn maximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.x11_window(&window) {
            self.set_maximized(id, true);
        }
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.x11_window(&window) {
            self.set_maximized(id, false);
        }
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.x11_window(&window) {
            self.set_fullscreen(id, true);
        }
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.x11_window(&window) {
            self.set_fullscreen(id, false);
        }
    }

    fn minimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.x11_window(&window) {
            self.set_minimized(id, true);
        }
    }

    fn resize_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32, edge: ResizeEdge) {
        if let Some((id, button)) = self.x11_grab(&window) {
            let edge = match edge {
                ResizeEdge::Top => xdg_toplevel::ResizeEdge::Top,
                ResizeEdge::Bottom => xdg_toplevel::ResizeEdge::Bottom,
                ResizeEdge::Left => xdg_toplevel::ResizeEdge::Left,
                ResizeEdge::TopLeft => xdg_toplevel::ResizeEdge::TopLeft,
                ResizeEdge::BottomLeft => xdg_toplevel::ResizeEdge::BottomLeft,
                ResizeEdge::Right => xdg_toplevel::ResizeEdge::Right,
                ResizeEdge::TopRight => xdg_toplevel::ResizeEdge::TopRight,
                ResizeEdge::BottomRight => xdg_toplevel::ResizeEdge::BottomRight,
            };
            self.start_resize(id, edge.into(), button, SERIAL_COUNTER.next_serial());
        }
    }

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32) {
        if let Some((id, button)) = self.x11_grab(&window) {
            self.start_move(id, button, SERIAL_COUNTER.next_serial());
        }
    }

    fn active_window_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _timestamp: u32,
        currently_active: Option<X11Surface>,
    ) {
        let Some(id) = self.x11_window(&window) else {
            return;
        };
        let focused = self.focused().and_then(|id| self.shell.window(id));
        let from_focused = currently_active
            .is_some_and(|active| focused.is_some_and(|focused| focused.x11() == Some(&active)));
        if from_focused {
            self.focus(Some(id));
        } else {
            self.want_attention(id);
        }
    }

    // X11 apps read the clipboard whatever has the keyboard, as they would
    // on X11, where nothing stops them.
    fn allow_selection_access(&mut self, _xwm: XwmId, _selection: SelectionTarget) -> bool {
        true
    }

    fn send_selection(
        &mut self,
        _xwm: XwmId,
        selection: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        let sent = match selection {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&self.seat, mime_type, fd)
                    .map_err(|error| error.to_string())
            }
            SelectionTarget::Primary => request_primary_client_selection(&self.seat, mime_type, fd)
                .map_err(|error| error.to_string()),
        };
        if let Err(error) = sent {
            warn!("cannot hand an X11 app what is copied: {error}");
        }
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        match selection {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display, &self.seat, mime_types, ());
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.display, &self.seat, mime_types, ());
            }
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        match selection {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(&self.seat).is_some() {
                    clear_data_device_selection(&self.display, &self.seat);
                }
            }
            SelectionTarget::Primary => {
                if current_primary_selection_userdata(&self.seat).is_some() {
                    clear_primary_selection(&self.display, &self.seat);
                }
            }
        }
    }

    fn disconnected(&mut self, _xwm: XwmId) {
        // Not from within its own window manager's events.
        self.loop_handle.insert_idle(State::restart_xwayland);
    }
}

impl State {
    pub(crate) fn offer_selection_to_x11(
        &mut self,
        target: SelectionTarget,
        mime_types: Option<Vec<String>>,
    ) {
        let Some(wm) = self.x11.as_mut().and_then(|x11| x11.wm.as_mut()) else {
            return;
        };
        if let Err(error) = wm.new_selection(target, mime_types) {
            warn!("X11 apps are not offered what is copied: {error}");
        }
    }

    pub(crate) fn read_x11_selection(
        &mut self,
        target: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        let Some(wm) = self.x11.as_mut().and_then(|x11| x11.wm.as_mut()) else {
            return;
        };
        if let Err(error) = wm.send_selection(target, mime_type, fd) {
            warn!("cannot read what an X11 app copied: {error}");
        }
    }
}

fn set_cursor(wm: &mut X11Wm, theme: &str, size: u32, scale: f64) {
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
        });
    let Some(image) = image else {
        return;
    };
    let (Ok(width), Ok(height), Ok(x), Ok(y)) = (
        u16::try_from(image.width),
        u16::try_from(image.height),
        u16::try_from(image.xhot),
        u16::try_from(image.yhot),
    ) else {
        return;
    };
    if let Err(error) = wm.set_cursor(
        &image.pixels_rgba,
        Size::from((width, height)),
        Point::from((x, y)),
    ) {
        warn!("X11 windows have no cursor of their own: {error}");
    }
}

fn set_xsettings(wm: &mut X11Wm, scale: f64) {
    // GTK scales its windows by a whole number only, and its text by the
    // rest.
    let whole = scale.floor().max(1.0);
    let dpi = |dpi: f64| (dpi * 1024.0).round() as i32;
    let settings = [
        ("Xft/DPI", dpi(DPI * scale)),
        ("Gdk/WindowScalingFactor", whole as i32),
        ("Gdk/UnscaledDPI", dpi(DPI * scale / whole)),
    ];
    let settings = settings
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.into()));
    if let Err(error) = wm.set_xsettings(settings) {
        warn!("X11 apps are not told their scale: {error}");
    }
}

fn make_sockets_directory() -> std::io::Result<()> {
    if !Path::new(SOCKETS).is_dir() {
        fs::create_dir_all(SOCKETS)?;
        fs::set_permissions(SOCKETS, fs::Permissions::from_mode(0o1777))?;
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Connect(#[from] x11rb::errors::ConnectError),
    #[error(transparent)]
    Connection(#[from] x11rb::errors::ConnectionError),
    #[error(transparent)]
    Reply(#[from] x11rb::errors::ReplyError),
}

fn read(name: &str, told: &channel::Sender<Heard>) -> Result<(), ReadError> {
    let (connection, _) = x11rb::connect(Some(name))?;
    let connection = Arc::new(connection);
    let atom = |name: &[u8]| -> Result<u32, ReadError> {
        Ok(connection.intern_atom(false, name)?.reply()?.atom)
    };
    let atoms = Atoms {
        protocols: atom(b"WM_PROTOCOLS")?,
        take_focus: atom(b"WM_TAKE_FOCUS")?,
        icon: atom(b"_NET_WM_ICON")?,
    };
    let (reading, asked) = mpsc::channel();
    if told
        .send(Heard::Connected(Arc::clone(&connection), atoms, reading))
        .is_err()
    {
        return Ok(());
    }
    for lookup in asked {
        let heard = match lookup {
            Lookup::Icon(window) => {
                let icon = connection
                    .get_property(
                        false,
                        window,
                        atoms.icon,
                        AtomEnum::CARDINAL,
                        0,
                        u32::MAX / 4,
                    )?
                    .reply()
                    .ok()
                    .and_then(|icon| largest_icon(&icon.value32()?.collect::<Vec<u32>>()));
                Heard::Icon(window, icon)
            }
            Lookup::Pid(window) => {
                let client = ClientIdSpec {
                    client: window,
                    mask: ClientIdMask::LOCAL_CLIENT_PID,
                };
                // A server without X-Resource leaves the client's own say.
                let pid = connection
                    .res_query_client_ids(&[client])
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .and_then(|reply| reply.ids.first()?.value.first().copied())
                    .filter(|&pid| pid != 0)
                    .and_then(|pid| i32::try_from(pid).ok());
                Heard::Pid(window, pid)
            }
        };
        if told.send(heard).is_err() {
            return Ok(());
        }
    }
    Ok(())
}

fn largest_icon(numbers: &[u32]) -> Option<Image> {
    let mut icons = Vec::new();
    let mut rest = numbers;
    while let [width, height, after @ ..] = rest {
        let count = usize::try_from(width.checked_mul(*height)?).ok()?;
        let pixels = after.get(..count)?;
        icons.push((*width, *height, pixels));
        rest = &after[count..];
    }
    let (width, height, pixels) = icons
        .into_iter()
        .filter(|&(width, height, _)| width > 0 && width <= LARGEST_ICON && height <= LARGEST_ICON)
        .max_by_key(|&(width, height, _)| width * height)?;
    let pixels = pixels
        .iter()
        .flat_map(|&argb| {
            let [alpha, red, green, blue] = argb.to_be_bytes();
            let times = |channel: u8| (u16::from(channel) * u16::from(alpha) / 255) as u8;
            [times(red), times(green), times(blue), alpha]
        })
        .collect();
    Some(Image {
        width,
        height,
        pixels,
    })
}
