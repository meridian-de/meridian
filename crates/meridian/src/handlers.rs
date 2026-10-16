//! Smithay's protocol callbacks, handed on to the shell.

use std::{
    cell::RefCell,
    collections::VecDeque,
    os::fd::OwnedFd,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use smithay::{
    backend::{input::InputTime, renderer::buffer_dimensions},
    desktop::{
        PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy,
        find_popup_root_surface, get_popup_toplevel_coords,
    },
    input::{
        Seat, SeatHandler, SeatState,
        dnd::{DnDGrab, DndGrabHandler, DndTarget, GrabType, Source},
        keyboard::LedState,
        pointer::{CursorImageStatus, Focus},
    },
    output::Output,
    reexports::{
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode,
            shell::server::xdg_toplevel::ResizeEdge,
        },
        wayland_server::{
            Client, Resource,
            protocol::{
                wl_buffer::WlBuffer, wl_output::WlOutput, wl_seat::WlSeat, wl_surface::WlSurface,
            },
        },
    },
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Serial},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            BufferAssignment, CompositorClientState, CompositorHandler, CompositorState,
            SurfaceAttributes, TraversalAction, add_pre_commit_hook, get_parent,
            is_sync_subsurface, with_states, with_surface_tree_downward,
        },
        dmabuf::get_dmabuf,
        keyboard_shortcuts_inhibit::{
            KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState,
            KeyboardShortcutsInhibitor, KeyboardShortcutsInhibitorSeat,
        },
        output::OutputHandler,
        selection::{
            SelectionHandler, SelectionSource, SelectionTarget,
            data_device::{
                DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, set_data_device_focus,
            },
            ext_data_control::{DataControlHandler, DataControlState},
            primary_selection::{
                PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
            },
            wlr_data_control::{
                DataControlHandler as WlrDataControlHandler,
                DataControlState as WlrDataControlState,
            },
        },
        shell::{
            wlr_layer::KeyboardInteractivity,
            xdg::{
                PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
                decoration::XdgDecorationHandler, dialog::XdgDialogHandler,
            },
        },
        shm::{ShmHandler, ShmState},
        single_pixel_buffer::get_single_pixel_buffer,
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
        xdg_foreign::{XdgForeignHandler, XdgForeignState},
    },
    xwayland::XWaylandClientData,
};

use crate::{
    animation::{Kind, Pose},
    blackout::program,
    control::WindowChange,
    glass::glass_of,
    layers::layer_location,
    root_drop::RootDrop,
    scene,
    shell::output_area,
    state::{ClientState, DragIcon, Leaving, State},
    window::WindowId,
};

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(xwayland) = client.get_data::<XWaylandClientData>() {
            return &xwayland.compositor_state;
        }
        &client
            .get_data::<ClientState>()
            .expect("every client has its state")
            .compositor_state
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        Self::wait_for_buffers_drawn(surface);
        Self::time_commits(surface);
        if self.backend.logs_pacing() {
            note_sent(surface);
        }
    }

    fn commit(&mut self, surface: &WlSurface) {
        let drew = brings_buffer(surface);
        // A synced subsurface's state is taken with its parent's commit,
        // where the walk from the window finds it.
        if drew && self.backend.logs_pacing() && !is_sync_subsurface(surface) {
            self.log_buffers(surface);
        }
        let client_scale = surface.client().map_or(1.0, |client| {
            self.client_compositor_state(&client).client_scale()
        });
        scene::committed(surface, client_scale);
        if let Some(icon) = self
            .shell
            .drag_icon
            .as_mut()
            .filter(|icon| icon.surface == *surface)
        {
            let moved = with_states(surface, |states| {
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer_delta
                    .take()
            });
            icon.offset += moved.unwrap_or_default();
        }
        self.popups.commit(surface);
        self.method_popup_committed(surface);
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if drew
                && let Some(window) = self
                    .shell
                    .windows
                    .iter_mut()
                    .find(|window| window.wl_surface() == &root)
            {
                window.frames += 1;
            }
            if !self.layer_committed(&root) {
                self.toplevel_committed(&root);
            }
        }
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface)
            && !popup.is_initial_configure_sent()
        {
            // The first configure is always allowed.
            let _ = popup.send_configure();
        }
        self.note_commit();
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        let cursor = match &image {
            CursorImageStatus::Hidden => "hidden",
            CursorImageStatus::Named(_) => "named",
            CursorImageStatus::Surface(_) => "surface",
        };
        self.backend
            .log_event("input", format_args!("cursor {cursor}"));
        self.shell.cursor.set(image);
    }

    fn led_state_changed(&mut self, _seat: &Seat<Self>, leds: LedState) {
        self.backend.update_leds(leds);
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        self.text_input_focus(focused);
        let client = focused.and_then(|surface| self.display.get_client(surface.id()).ok());
        set_data_device_focus(&self.display, seat, client.clone());
        set_primary_focus(&self.display, seat, client);
        self.focus_x11(focused);
        // A window given the shortcuts back has them to itself again once it
        // has the keyboard again.
        if let Some(inhibitor) =
            focused.and_then(|surface| seat.keyboard_shortcuts_inhibitor_for_surface(surface))
        {
            inhibitor.activate();
        }
    }
}

impl SelectionHandler for State {
    type SelectionUserData = ();

    fn new_selection(
        &mut self,
        target: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        self.offer_selection_to_x11(target, source.map(|source| source.mime_types()));
    }

    fn send_selection(
        &mut self,
        target: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        _user_data: &(),
    ) {
        self.read_x11_selection(target, mime_type, fd);
    }
}

impl DataDeviceHandler for State {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.primary_selection_state
    }
}

impl DataControlHandler for State {
    fn data_control_state(&mut self) -> &mut DataControlState {
        &mut self.data_control_state
    }
}

impl WlrDataControlHandler for State {
    fn data_control_state(&mut self) -> &mut WlrDataControlState {
        &mut self.wlr_data_control_state
    }
}

impl DndGrabHandler for State {
    fn dropped(
        &mut self,
        _target: Option<DndTarget<'_, Self>>,
        validated: bool,
        _seat: Seat<Self>,
        _location: Point<f64, Logical>,
    ) {
        let taken = self.drag_ending.as_ref().is_some_and(|ending| {
            (validated && ending.accepted.load(Ordering::Relaxed))
                || ending.taken.load(Ordering::Relaxed)
        });
        if !taken {
            self.play_drag_icon_leaving();
        }
        self.shell.drag_icon = None;
        self.shell.drag_finger = None;
        self.drag_ending = None;
        self.carried = None;
    }

    fn cancelled(&mut self, _seat: Seat<Self>, _location: Point<f64, Logical>) {
        self.play_drag_icon_leaving();
        self.shell.drag_icon = None;
        self.shell.drag_finger = None;
        self.drag_ending = None;
        self.carried = None;
    }
}

impl WaylandDndGrabHandler for State {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        grab: GrabType,
    ) {
        // Taken by the pointer or a finger, from where it went down.
        let start = match grab {
            GrabType::Pointer => seat
                .get_pointer()
                .and_then(|pointer| pointer.grab_start_data())
                .map(|start| (start.location, None)),
            GrabType::Touch => seat
                .get_touch()
                .and_then(|touch| touch.grab_start_data())
                .map(|start| (start.location, Some(start))),
        };
        let Some((from, touch_start)) = start else {
            source.cancel();
            return;
        };
        let thrown_away = source.metadata().is_some_and(|offered| {
            offered
                .mime_types
                .iter()
                .any(|mime_type| mime_type == meridian_motion::THROWN_AWAY)
        });
        self.shell.drag_icon = icon.map(|surface| DragIcon {
            surface,
            offset: Point::default(),
            home: (!thrown_away).then_some(from),
        });
        self.shell.drag_finger = touch_start.as_ref().map(|start| (start.slot, from));
        // The drag holds the pointer now, not the menus it came out of.
        self.menu_press = None;
        if let Some(source) = (&source as &dyn std::any::Any).downcast_ref::<smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource>() {
            self.carry_with(source);
        }
        let (source, ending) = RootDrop::new(source);
        self.drag_ending = Some(ending);
        if let Some(start) = touch_start {
            if let Some(touch) = seat.get_touch() {
                let grab = DnDGrab::new_touch(&self.display, start, source, seat);
                touch.set_grab(self, grab, serial);
            }
        } else if let Some(pointer) = seat.get_pointer()
            && let Some(start) = pointer.grab_start_data()
        {
            let grab = DnDGrab::new_pointer(&self.display, start, source, seat);
            pointer.set_grab(self, grab, serial, Focus::Keep);
        }
    }
}

impl OutputHandler for State {}

impl KeyboardShortcutsInhibitHandler for State {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.keyboard_shortcuts_inhibit_state
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        let focused = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        if focused.as_ref() == Some(inhibitor.wl_surface()) {
            inhibitor.activate();
        }
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        self.add_window(surface);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.remove_window(surface.wl_surface());
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        self.text_loupe_pointed(&surface, positioner.anchor_rect);
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.play_menu_closing(&surface);
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let anchor = positioner.anchor_rect;
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
        self.text_loupe_pointed(&surface, anchor);
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let popup = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&popup) else {
            return;
        };
        // A bar that leaves the keyboard with the window in use leaves it
        // there while its menus are open too.
        let keyboard = seat.get_keyboard().filter(|_| {
            self.layer_of(&root).is_none_or(|(_, layer)| {
                layer.cached_state().keyboard_interactivity != KeyboardInteractivity::None
            })
        });
        let Ok(mut grab) = self.popups.grab_popup(root, popup, &seat, serial) else {
            return;
        };
        let previous = grab.previous_serial().unwrap_or_else(|| grab.serial());
        if let Some(keyboard) = keyboard {
            if keyboard.is_grabbed() && !(keyboard.has_grab(serial) || keyboard.has_grab(previous))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed() && !(pointer.has_grab(serial) || pointer.has_grab(previous)) {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
        self.popup_grab = Some(grab);
    }

    fn show_window_menu(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        serial: Serial,
        location: Point<i32, Logical>,
    ) {
        if let Some((id, origin)) = self
            .shell
            .window_by_surface(surface.wl_surface())
            .map(|window| (window.id, window.content_origin()))
        {
            // The press that asked holds the pointer until let go, and the
            // shell's menu cannot take a held pointer.
            let pointer = self.seat.get_pointer().expect("the seat has a pointer");
            if pointer.has_grab(serial) {
                pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), InputTime::now());
            }
            self.show_window_menu(id, (origin + location).to_f64());
        }
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, serial: Serial) {
        if let Some((id, button)) = self.requested_grab(&surface, serial) {
            self.start_move(id, button, serial);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        serial: Serial,
        edges: ResizeEdge,
    ) {
        if let Some((id, button)) = self.requested_grab(&surface, serial) {
            self.start_resize(id, edges.into(), button, serial);
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self
            .shell
            .window_by_surface(surface.wl_surface())
            .map(|window| window.id)
        {
            self.set_maximized(id, true);
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self
            .shell
            .window_by_surface(surface.wl_surface())
            .map(|window| window.id)
        {
            self.set_maximized(id, false);
        }
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, output: Option<WlOutput>) {
        if let Some(id) = self
            .shell
            .window_by_surface(surface.wl_surface())
            .map(|window| window.id)
        {
            let output = output.as_ref().and_then(Output::from_resource);
            self.set_fullscreen_on(id, true, output.as_ref());
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self
            .shell
            .window_by_surface(surface.wl_surface())
            .map(|window| window.id)
        {
            self.set_fullscreen(id, false);
        }
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self
            .shell
            .window_by_surface(surface.wl_surface())
            .map(|window| window.id)
        {
            self.set_minimized(id, true);
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self
            .shell
            .window_by_surface(surface.wl_surface())
            .filter(|window| window.mapped)
        {
            self.notify(WindowChange::Title, window.id);
        }
    }

    fn parent_changed(&mut self, _surface: ToplevelSurface) {}
}

// Meridian draws the frame of a client that asks about it unless the
// client asks to draw its own, as one with its tabs in the titlebar does.
impl XdgDecorationHandler for State {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        self.decorate(&toplevel, DecorationMode::ServerSide);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: DecorationMode) {
        self.decorate(&toplevel, mode);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.decorate(&toplevel, DecorationMode::ServerSide);
    }
}

impl State {
    /// Decorates a window as its client asks, unless a rule says otherwise.
    fn decorate(&mut self, toplevel: &ToplevelSurface, asked: DecorationMode) {
        let window = self
            .shell
            .windows
            .iter_mut()
            .find(|window| window.toplevel() == Some(toplevel));
        if let Some(window) = window {
            window.wants_frame = asked == DecorationMode::ServerSide;
            let id = window.id;
            self.apply_titlebar_rule(id);
            return;
        }
        toplevel.with_pending_state(|state| state.decoration_mode = Some(asked));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
}

// Whether a dialog is modal is read from its role whenever it matters.
impl XdgDialogHandler for State {}

const TOKEN_LIFETIME: Duration = Duration::from_secs(10);

struct ForInput;

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        let last_enter = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.last_enter());
        let for_input = data.serial.as_ref().is_some_and(|(serial, seat)| {
            Seat::<Self>::from_resource(seat).as_ref() == Some(&self.seat)
                && last_enter.is_some_and(|entered| serial.is_no_older_than(&entered))
        });
        if for_input {
            data.user_data.insert_if_missing(|| ForInput);
        }
        true
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        self.xdg_activation_state.remove_token(&token);
        // A window not mapped yet takes the focus when it maps anyway.
        let window = self
            .shell
            .window_by_surface(&surface)
            .filter(|window| window.mapped)
            .map(|window| window.id);
        let Some(id) = window else {
            return;
        };
        if token_data.user_data.get::<ForInput>().is_some()
            && token_data.timestamp.elapsed() < TOKEN_LIFETIME
        {
            self.focus(Some(id));
        } else {
            self.want_attention(id);
        }
    }
}

impl XdgForeignHandler for State {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.xdg_foreign_state
    }
}

impl State {
    fn play_drag_icon_leaving(&mut self) {
        let Some(icon) = self.shell.drag_icon.take() else {
            return;
        };
        if !self.shell.desktop.animations.enabled || self.locked() {
            return;
        }
        let pointer = self
            .shell
            .drag_finger
            .map_or(self.shell.pointer, |(_, at)| at);
        let origin = (pointer + icon.offset.to_f64()).to_i32_round();
        let Some(snapshot) =
            self.backend
                .gpu_mut()
                .surface_snapshot(&self.shell, &icon.surface, origin)
        else {
            return;
        };
        let from = snapshot.pose();
        let (kind, to) = match icon.home {
            Some(home) => (
                Kind::Return,
                Pose {
                    frame: Rectangle::new(from.frame.loc + (home - pointer), from.frame.size),
                    alpha: 0.0,
                    ..from
                },
            ),
            None => (Kind::Close, Pose { alpha: 0.0, ..from }),
        };
        let glass = glass_of(&icon.surface).map(|glass| {
            let drawn = scene::bbox(&icon.surface, origin);
            (glass, origin - drawn.loc)
        });
        if let Some(motion) = self.shell.motion(kind, from, Some(to)) {
            self.shell.leaving.push(Leaving {
                snapshot,
                motion,
                glass,
                over: None,
            });
        }
    }

    fn requested_grab(&self, surface: &ToplevelSurface, serial: Serial) -> Option<(WindowId, u32)> {
        let pointer = self.seat.get_pointer()?;
        if !pointer.has_grab(serial) {
            return None;
        }
        let start = pointer.grab_start_data()?;
        let (focus, _) = start.focus?;
        let window = self.shell.window_by_surface(surface.wl_surface())?;
        (focus.id().same_client_as(&window.wl_surface().id())).then_some((window.id, start.button))
    }

    pub(crate) fn unconstrain_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let placed = match self.shell.window_by_surface(&root) {
            Some(window) => {
                let origin = window.content_origin();
                self.output_at(origin.to_f64())
                    .map(|output| (output, origin))
            }
            None => self.layer_of(&root).and_then(|(output, layer)| {
                let origin = layer_location(&output, &layer)?;
                Some((output, origin))
            }),
        };
        let Some((output, origin)) = placed else {
            return;
        };
        let mut target = output_area(&output);
        target.loc -= get_popup_toplevel_coords(&kind);
        target.loc -= origin;
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}

impl smithay::wayland::xdg_system_bell::XdgSystemBellHandler for State {
    fn ring(&mut self, _: Option<WlSurface>) {
        self.shell_actions.activate("bell");
    }
}

impl smithay::input::tablet::TabletSeatHandler for State {
    type ToolFocus = WlSurface;

    fn tablet_tool_image(
        &mut self,
        _: &smithay::backend::input::TabletToolDescriptor,
        image: CursorImageStatus,
    ) {
        self.shell.cursor.set(image);
    }
}

smithay::delegate_dispatch2!(State);

impl smithay::wayland::xdg_toplevel_icon::XdgToplevelIconHandler for State {}

impl smithay::wayland::xdg_toplevel_tag::XdgToplevelTagHandler for State {}

impl State {
    fn log_buffers(&mut self, surface: &WlSurface) {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        // Only the states are read during the walk, which holds each
        // surface's lock: asking a surface for its parent there deadlocks.
        let mut brought = Vec::new();
        with_surface_tree_downward(
            surface,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |surface, states, ()| {
                if let Some(BufferAssignment::NewBuffer(buffer)) = &states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer
                {
                    let size = buffer_dimensions(buffer).unwrap_or_default();
                    let kind = if get_dmabuf(buffer).is_ok() {
                        "dmabuf"
                    } else if get_single_pixel_buffer(buffer).is_ok() {
                        "pixel"
                    } else {
                        "shm"
                    };
                    let sent = states
                        .data_map
                        .get::<Sent>()
                        .and_then(|sent| sent.0.borrow_mut().pop_front());
                    brought.push((surface.clone(), size, kind, sent));
                }
            },
            |_, _, ()| true,
        );
        let window = root.id().protocol_id();
        for (surface, size, kind, sent) in brought {
            let id = surface.id().protocol_id();
            let program = with_states(&surface, |states| {
                states.data_map.insert_if_missing(|| {
                    Program(
                        surface
                            .client()
                            .and_then(|client| client.get_credentials(&self.display).ok())
                            .and_then(|credentials| program(credentials.pid))
                            .unwrap_or_else(|| "-".to_owned()),
                    )
                });
                states
                    .data_map
                    .get::<Program>()
                    .map_or_else(String::new, |program| program.0.clone())
            });
            let role = match (get_parent(&surface).is_some(), is_sync_subsurface(&surface)) {
                (false, _) => "root",
                (true, true) => "sync",
                (true, false) => "desync",
            };
            let waited = sent.map_or_else(
                || "-".to_owned(),
                |sent| format!("{:.3}", sent.elapsed().as_secs_f64() * 1000.0),
            );
            self.backend.log_event(
                "commit",
                format_args!(
                    "window={window} surface={id} role={role} size={}x{} buffer={kind} program={program} waited={waited}",
                    size.w, size.h
                ),
            );
        }
    }
}

struct Program(String);

#[derive(Default)]
struct Sent(RefCell<VecDeque<Instant>>);

/// Commits held back that are noted at most: those of a subsurface whose
/// state waits for its parent's commit pile up past them.
const SENT_KEPT: usize = 8;

fn note_sent(surface: &WlSurface) {
    add_pre_commit_hook::<State, _>(surface, |_, _, surface| {
        with_states(surface, |states| {
            let brings = matches!(
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer,
                Some(BufferAssignment::NewBuffer(_))
            );
            if brings {
                states.data_map.insert_if_missing(Sent::default);
                if let Some(sent) = states.data_map.get::<Sent>() {
                    let mut sent = sent.0.borrow_mut();
                    if sent.len() == SENT_KEPT {
                        sent.pop_front();
                    }
                    sent.push_back(Instant::now());
                }
            }
        });
    });
}

fn brings_buffer(surface: &WlSurface) -> bool {
    let mut brings = false;
    with_surface_tree_downward(
        surface,
        (),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| {
            brings |= matches!(
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer,
                Some(BufferAssignment::NewBuffer(_))
            );
        },
        |_, _, ()| true,
    );
    brings
}
