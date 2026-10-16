use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    ffi::OsString,
    os::unix::net::UnixStream,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Context;
use smithay::{
    backend::input::TouchSlot,
    desktop::{
        LayerSurface, PopupGrab, PopupManager, layer_map_for_output,
        utils::{
            OutputPresentationFeedback, send_frames_surface_tree,
            take_presentation_feedback_surface_tree,
        },
    },
    input::{
        Seat, SeatState,
        keyboard::{Keycode, XkbConfig},
        pointer::CursorImageStatus,
    },
    output::Output,
    reexports::{
        calloop::{
            EventLoop, Interest, LoopHandle, Mode, PostAction, channel,
            generic::Generic,
            ping,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::{
            wp::{
                keyboard_shortcuts_inhibit::zv1::server::zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
                presentation_time::server::wp_presentation_feedback,
            },
            xdg::toplevel_drag::v1::server::xdg_toplevel_drag_v1::XdgToplevelDragV1,
        },
        wayland_server::{
            Display, DisplayHandle,
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Clock, Logical, Monotonic, Point, Time},
    wayland::{
        alpha_modifier::AlphaModifierState,
        background_effect::BackgroundEffectState,
        commit_timing::CommitTimingManagerState,
        compositor::{CompositorClientState, CompositorState, SurfaceData},
        content_type::ContentTypeState,
        fifo::FifoManagerState,
        output::OutputManagerState,
        pointer_constraints::PointerConstraintsState,
        pointer_gestures::PointerGesturesState,
        pointer_warp::PointerWarpManager,
        presentation::Refresh,
        relative_pointer::RelativePointerManagerState,
        security_context::{SecurityContext, SecurityContextState},
        selection::{
            data_device::DataDeviceState, ext_data_control::DataControlState,
            primary_selection::PrimarySelectionState,
            wlr_data_control::DataControlState as WlrDataControlState,
        },
        session_lock::SessionLockManagerState,
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{XdgShellState, decoration::XdgDecorationState, dialog::XdgDialogState},
        },
        shm::ShmState,
        socket::ListeningSocketSource,
        virtual_keyboard::VirtualKeyboardManagerState,
        xdg_activation::XdgActivationState,
        xdg_foreign::XdgForeignState,
        xdg_system_bell::XdgSystemBellState,
        xdg_toplevel_icon::XdgToplevelIconManager,
        xdg_toplevel_tag::XdgToplevelTagManager,
        xwayland_shell::XWaylandShellState,
    },
    xwayland::X11Surface,
};

use crate::{
    animation::{Kind, Motion, Pose, Spring},
    backend::{Backend, flip_log::FlipLog, headless::Headless, nested::Nested, tty::Tty},
    buffers::Buffers,
    capture::Captures,
    config::{BackendKind, Config, SettingsSource},
    control::{ControlSocket, Reply, Subscriber},
    cursor::Cursor,
    curtain::Curtain,
    desktop_icons::DesktopIcons,
    eis::Eis,
    glass::{self, Glass},
    global_shortcuts::GlobalShortcuts,
    hdr::{self, Hdr},
    idle::Idle,
    input_capture::InputCapture,
    keyboard::SuperTap,
    lock::Locked,
    night_light::{self, Warmth},
    outputs::{Head, gamma::GammaControls, management::OutputManagement, power::PowerManagement},
    overview::Overview,
    performance::{Performance, Session},
    pointer::HotCorner,
    priority::Priority,
    realtime,
    render::snapshot::Snapshot,
    scratchpad::Scratchpad,
    screen_time::{self, ScreenTime},
    seat::tablet::Tablets,
    security::unsandboxed,
    session::{self, DesktopSession, ShellActions},
    settings::{Desktop, Input, KeyboardLayout, Wallpaper, Watcher, WindowButton},
    shell::output_area,
    snap_layouts::SnapLayouts,
    spawner::{self, Program, Spawner, Started},
    switcher::Switcher,
    tablet::Pen,
    text_input::{self, TextInput},
    theme_fade::ThemeFade,
    tiling::Snapping,
    toplevels::{Dock, Toplevels},
    touch::Finger,
    wallpaper::{self, Picture},
    window::{Window, WindowId},
    window_sizes::WindowSizes,
    workspaces::{WorkspaceList, Workspaces},
    x11::Xwayland,
};

/// The frame clock's tick while no output has a refresh rate.
pub(crate) const FRAME: Duration = Duration::from_micros(16_667);
/// How long a window fitted above the on-screen keyboard shows as it was,
/// at most, waiting for its client to draw at the new size.
const UNTIL_DRAWN: Duration = Duration::from_secs(1);

/// Everything Meridian knows, handed to every callback of its event loop.
pub struct State {
    pub display: DisplayHandle,
    stopped: Cell<bool>,
    pub loop_handle: LoopHandle<'static, State>,
    pub started: Instant,
    /// The Wayland clients connected, Xwayland's own aside.
    pub clients: Arc<AtomicUsize>,
    last_frame: Instant,
    next_frame: Option<Instant>,
    pub(crate) hidden_told: Instant,
    early_frame: bool,
    pub backend: Backend,
    pub shell: Shell,
    pub seat: Seat<State>,
    /// The titlebar button the pointer went down on.
    pub pressed_button: Option<(WindowId, WindowButton)>,
    /// The titlebar last clicked, and when, for telling a double click.
    pub last_titlebar_click: Option<(WindowId, Instant)>,
    pub hot_corner: HotCorner,
    /// Scrolled with Super held towards the next workspace, or back, in
    /// workspaces, short of one.
    pub workspace_scroll: f64,
    pub(crate) swipe: Option<crate::gestures::Swipe>,
    pub(crate) pinch: Option<crate::gestures::Pinch>,
    /// How the drag under way ends.
    pub drag_ending: Option<std::sync::Arc<crate::root_drop::Ending>>,
    /// Toplevel drags clients made, and the one whose drag is on.
    pub toplevel_drags: Vec<XdgToplevelDragV1>,
    pub carried: Option<XdgToplevelDragV1>,
    pub socket_name: Option<OsString>,
    /// Set for everything Meridian runs.
    pub environment: Vec<(OsString, OsString)>,
    /// Kept over the wallpaper the settings ask for.
    pub own_wallpaper: Option<Wallpaper>,
    /// Kept over the keyboard layouts the settings ask for.
    pub own_keyboard_layout: Option<KeyboardLayout>,
    /// The shortcuts the settings name run, unless the config says none do.
    pub shortcuts: bool,
    /// Displays are held at the color depth the settings say, unless the
    /// config says to keep the one found.
    pub sets_depth: bool,
    /// Keys whose press a shortcut took, so their release is kept too.
    pub taken_keys: HashSet<Keycode>,
    pub super_tap: SuperTap,
    pub shell_actions: ShellActions,
    pub control: Option<ControlSocket>,
    /// Being the desktop session, when it is.
    pub session: Option<DesktopSession>,
    /// Whether the session's start and end are heard.
    pub sounds: bool,
    /// Running X11 apps, unless the config leaves them out.
    pub x11: Option<Xwayland>,
    /// Following the session's settings, unless they are fixed.
    pub settings: Option<Watcher>,
    pub waits: Waits,
    pub subscribers: Vec<Subscriber>,
    pub(crate) told: crate::events::Told,
    /// The keyboard's layouts and the one in use, as subscribers were last
    /// told.
    pub told_layout: Option<(Vec<String>, usize)>,
    /// The layer surface last pressed on, which has the keyboard while it
    /// takes it and no window is focused since.
    pub layer_focus: Option<LayerSurface>,
    /// Fingers down, by the seat's touch ID.
    pub touches: HashMap<u32, Finger>,
    /// Touchscreens there are, which the seat has touch for.
    pub touchscreens: usize,
    pub(crate) tablet_mode: crate::tablet_mode::TabletMode,
    pub(crate) rotation: crate::rotation::Rotation,
    pub(crate) display_pens: HashSet<String>,
    pub(crate) finger_places: HashMap<u32, Point<f64, Logical>>,
    pub(crate) touch_gesture: Option<crate::touch_gestures::TouchGesture>,
    pub(crate) devices: Vec<(String, crate::control::DeviceInfo)>,
    pub pen: Pen,
    /// CPU time and graphics memory prioritized for the focused app, where
    /// the system lets them be.
    pub priority: Option<Priority>,
    /// Starts what Meridian runs, once the loop runs at realtime priority.
    pub spawner: Option<Spawner>,
    pub desktop_icons: DesktopIcons,
    /// Where pictures are handed back once loaded.
    pub pictures: channel::Sender<(String, Option<Arc<Picture>>)>,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub xwayland_shell_state: XWaylandShellState,
    pub _xdg_decoration_state: XdgDecorationState,
    pub _xdg_dialog_state: XdgDialogState,
    pub shm_state: ShmState,
    pub _output_manager_state: OutputManagerState,
    pub seat_state: SeatState<State>,
    pub shortcut_inhibitors: Vec<ZwpKeyboardShortcutsInhibitorV1>,
    pub tablets: Tablets,
    pub _security_context_state: SecurityContextState,
    pub _virtual_keyboard_state: VirtualKeyboardManagerState,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    /// Reads and sets the clipboard without a focused surface, as the
    /// portal does.
    pub data_control_state: DataControlState,
    /// The same, for clipboard managers that predate ext-data-control.
    pub wlr_data_control_state: WlrDataControlState,
    pub xdg_activation_state: XdgActivationState,
    pub xdg_foreign_state: XdgForeignState,
    pub layer_shell_state: WlrLayerShellState,
    pub session_lock_state: SessionLockManagerState,
    /// Every display the backend drives, in the layout or not.
    pub heads: Vec<Head>,
    pub output_management: OutputManagement,
    pub power: PowerManagement,
    pub gamma: GammaControls,
    pub idle: Idle,
    pub eis: Eis,
    pub global_shortcuts: GlobalShortcuts,
    pub input_capture: InputCapture,
    pub hdr: Hdr,
    pub color_followers: crate::color::management::Followers,
    pub captures: Captures,
    pub buffers: Buffers,
    pub toplevels: Toplevels,
    pub dock: Dock,
    pub _toplevel_icons: XdgToplevelIconManager,
    pub workspace_list: WorkspaceList,
    pub popups: PopupManager,
    /// The menus holding the pointer, and the keyboard when their window
    /// takes it, until they close.
    pub popup_grab: Option<PopupGrab<State>>,
    /// The press in the menus their hold on the pointer answers to since,
    /// for a drag out of them.
    pub menu_press: Option<smithay::utils::Serial>,
    /// The button whose press only closed the menus, and whose release goes
    /// nowhere either.
    pub closing_press: Option<u32>,
}

/// The windows and outputs, apart from the rest so that rendering can borrow
/// them while the backend is borrowed too.
#[derive(Debug, Default)]
pub struct Shell {
    /// Bottom to top.
    pub windows: Vec<Window>,
    /// Windows gone, still fading out, bottom to top.
    pub closing: Vec<Closing>,
    /// Menus and icons of drags gone, fading out, bottom to top.
    pub leaving: Vec<Leaving>,
    /// Mapped windows, most recently focused first; minimized ones at the
    /// back.
    pub focus_order: Vec<WindowId>,
    /// Left to right.
    pub outputs: Vec<Output>,
    /// Outputs in the layout turned dark.
    pub unlit: Vec<Output>,
    /// Layer surfaces kept on the primary display, while no display is on.
    pub unplaced_layers: Vec<LayerSurface>,
    /// While a locker holds the session, nothing else is shown or reached.
    pub locked: Option<Locked>,
    /// Where the pointer is, in the layout.
    pub pointer: Point<f64, Logical>,
    /// What a client drags, drawn at the pointer, or at the finger carrying
    /// the drag while one does.
    pub drag_icon: Option<DragIcon>,
    pub drag_finger: Option<(TouchSlot, Point<f64, Logical>)>,
    /// X11 menus and tooltips shown, bottom to top, drawn over the windows
    /// where they put themselves.
    pub x11_menus: Vec<X11Surface>,
    /// Apps' text fields and the input method typing into them.
    pub text_input: TextInput,
    /// The wallpaper's picture: the one shown, and the URI of the one
    /// wanted, which replaces it once loaded.
    pub picture: Option<Arc<Picture>>,
    pub picture_uri: Option<String>,
    /// The wallpaper as it was, fading into the one it changed to.
    pub wallpaper_fade: Option<wallpaper::Fade>,
    pub desktop: Desktop,
    pub workspaces: Workspaces,
    pub scratchpad: Scratchpad,
    /// The windows spread out to pick one from, and while they go back.
    pub overview: Option<Overview>,
    /// How far the dock's plate at rest reaches up from the bottom of its
    /// output, as the dock tells: none while it is not there.
    pub dock_reach: i32,
    /// Surfaces with glass, whether or not any of them is glass now.
    pub glazed: Vec<WlSurface>,
    pub cursor: Cursor,
    /// A window held against an output's edge, and where it goes dropped.
    pub snapping: Option<Snapping>,
    /// The pointer on a maximize button, and the layouts under it; and
    /// those let go of, fading out.
    pub snap_layouts: Option<SnapLayouts>,
    pub snap_layouts_leaving: Option<SnapLayouts>,
    /// Alt+Tab's row of windows, while its modifiers are held; and the one
    /// let go of, fading out.
    pub switcher: Option<Switcher>,
    pub switcher_leaving: Option<Switcher>,
    /// In tablet mode: windows fill their displays.
    pub tablet: bool,
    pub on_screen_keyboard: crate::on_screen_keyboard::OnScreenKeyboard,
    pub text_loupe: crate::text_loupe::TextLoupe,
    /// The arrow a finger going back from a side draws.
    pub back_arrow: Option<crate::touch_gestures::BackArrow>,
    pub bottom_handle: Option<crate::touch_gestures::BottomHandle>,
    /// The outputs as they were before the look changed, fading away.
    pub theme_fade: Option<ThemeFade>,
    /// Black over everything, as the session starts, comes back or ends.
    pub curtain: Option<Curtain>,
    pub performance: Performance,
    pub screen_time: ScreenTime,
    pub window_sizes: WindowSizes,
    pub disk: crate::disk::Disk,
    pub warmth: Warmth,
    /// Where a game that locked the pointer wants it once it lets go, in
    /// the layout.
    pub pointer_hint: Option<(WlSurface, Point<f64, Logical>)>,
    /// What is being picked, and who asked for it.
    pub pick: Option<(crate::picking::Pick, Reply)>,
    next_window: u32,
}

#[derive(Debug)]
pub struct DragIcon {
    pub surface: WlSurface,
    /// From the pointer to the surface, moved as the client attaches its
    /// buffers with an offset.
    pub offset: Point<i32, Logical>,
    /// Where the pointer took it from, which it goes back to when nothing
    /// takes the drag; nowhere when what nothing takes is thrown away.
    pub home: Option<Point<f64, Logical>>,
}

/// A surface that is gone, a menu or the icon of a drag, as it showed last.
#[derive(Debug)]
pub struct Leaving {
    pub snapshot: Snapshot,
    pub motion: Motion,
    /// Its surface's glass, which fades with it, and where the surface is
    /// in the snapshot.
    pub glass: Option<(Glass, Point<i32, Logical>)>,
    /// The window it was a menu of, which it stays right over; over
    /// everything otherwise.
    pub over: Option<WindowId>,
}

/// A window that is gone, as it showed last.
#[derive(Debug)]
pub struct Closing {
    pub snapshot: Snapshot,
    pub motion: Motion,
    /// The window it stays under; on top of all when none, or once that
    /// one is gone too.
    pub under: Option<WindowId>,
    /// Of a window kept out of captures, which leave it out.
    pub kept_out: bool,
}

impl Shell {
    pub fn new(desktop: Desktop) -> Self {
        let mut workspaces = Workspaces::default();
        workspaces.tidy(desktop.workspaces, |_| false);
        let mut cursor = Cursor::default();
        cursor.set_theme(&desktop.look.cursor_theme, desktop.look.cursor_size);
        Self {
            desktop,
            workspaces,
            scratchpad: Scratchpad::default(),
            cursor,
            ..Self::default()
        }
    }

    /// A motion starting now, when animations are on.
    pub fn motion(&self, kind: Kind, from: Pose, to: Option<Pose>) -> Option<Motion> {
        self.desktop.animations.enabled.then(|| {
            Motion::new(
                kind,
                from,
                to,
                Instant::now(),
                self.desktop.animations.speed,
            )
            .calmed(self.desktop.animations.reduced)
        })
    }

    /// Whether anything is still on its way.
    pub fn animating(&self) -> bool {
        !self.closing.is_empty()
            || !self.leaving.is_empty()
            || self.workspaces.sliding()
            || self
                .overview
                .as_ref()
                .is_some_and(|overview| overview.animating(Instant::now()))
            || self.windows.iter().any(|window| {
                let now = Instant::now();
                window.motion.is_some()
                    || window.until_drawn.is_some()
                    || !window.in_use.done(now)
                    || !window.dimmed.done(now)
                    || window.buttons.iter().any(|button| !button.done(now))
            })
            || self
                .snapping
                .as_ref()
                .is_some_and(|snapping| !snapping.settled(Instant::now()))
            || [&self.switcher, &self.switcher_leaving]
                .into_iter()
                .flatten()
                .any(|switcher| switcher.animating(Instant::now()))
            || [&self.snap_layouts, &self.snap_layouts_leaving]
                .into_iter()
                .flatten()
                .any(|layouts| layouts.animating(Instant::now()))
            || self.on_screen_keyboard.animating(Instant::now())
            || self.text_loupe.animating(Instant::now())
            || self.theme_fade.is_some()
            || self.curtain.is_some()
            || self.wallpaper_fade.is_some()
            || self
                .locked
                .as_ref()
                .is_some_and(|locked| locked.coming(Instant::now()))
    }

    /// Fades the wallpaper as drawn into the one it is changing to.
    pub fn fade_wallpaper(&mut self) {
        self.wallpaper_fade = wallpaper::Fade::new(Instant::now(), self.desktop.animations);
    }

    /// Dims the windows a modal dialog blocks, and clears those none does
    /// any more.
    pub fn dim_blocked(&mut self, now: Instant) {
        let spring = self.desktop.animations.spring(Spring::QUICK);
        let blocked: Vec<bool> = self
            .windows
            .iter()
            .map(|window| self.modal_child(window.id).is_some())
            .collect();
        for (window, blocked) in self.windows.iter_mut().zip(blocked) {
            let dimmed = f64::from(u8::from(blocked));
            if (window.dimmed.target() - dimmed).abs() > f64::EPSILON {
                window.dimmed = window.dimmed.toward(dimmed, spring, now);
            }
        }
    }

    /// Lets go of what has played to its end.
    pub fn finish_animations(&mut self, now: Instant) {
        self.closing.retain(|closing| !closing.motion.done(now));
        self.leaving.retain(|leaving| !leaving.motion.done(now));
        self.overview.take_if(|overview| overview.over(now));
        self.theme_fade.take_if(|fade| fade.alpha(now).is_none());
        self.curtain.take_if(|curtain| curtain.gone(now));
        self.wallpaper_fade
            .take_if(|fade| fade.alpha(now).is_none());
        self.switcher_leaving
            .take_if(|switcher| !switcher.animating(now));
        self.snap_layouts_leaving
            .take_if(|layouts| !layouts.animating(now));
        self.snap_layouts.take_if(|layouts| {
            !self
                .windows
                .iter()
                .any(|window| window.id == layouts.window)
        });
        for window in &mut self.windows {
            window.motion.take_if(|motion| motion.done(now));
            // A client that never draws at the size asked shows as it is.
            window
                .until_drawn
                .take_if(|(_, since)| now.duration_since(*since) > UNTIL_DRAWN);
            if window
                .motion
                .is_none_or(|motion| motion.reshaping(now).is_none())
            {
                window.reshaped = None;
            }
            if window
                .motion
                .is_none_or(|motion| motion.bent(now).is_none())
            {
                window.lamp = None;
            }
        }
    }

    pub fn next_window_id(&mut self) -> WindowId {
        self.next_window += 1;
        WindowId(self.next_window)
    }

    /// Whether a window is on screen and takes input: shown, on the
    /// workspace its display shows.
    pub fn shows(&self, window: &Window) -> bool {
        window.shown() && self.workspaces.shows(window)
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|window| window.id == id)
    }

    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.windows.iter_mut().find(|window| window.id == id)
    }

    /// The mapped modal dialog blocking a window, if any.
    pub fn modal_child(&self, id: WindowId) -> Option<WindowId> {
        let parent = self.window(id)?.wl_surface();
        self.windows
            .iter()
            .find(|window| {
                window.mapped && window.modal() && window.parent().as_ref() == Some(parent)
            })
            .map(|window| window.id)
    }

    pub fn window_by_surface(&self, surface: &WlSurface) -> Option<&Window> {
        self.windows
            .iter()
            .find(|window| window.wl_surface() == surface)
    }
}

/// Requests waiting for something to happen.
#[derive(Debug, Default)]
pub struct Waits {
    pub windows: Vec<(String, Instant, Reply)>,
    /// When each was asked, and until when it waits.
    pub idle: Vec<(Instant, Instant, Reply)>,
    pub last_commit: Option<Instant>,
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    pub security_context: Option<SecurityContext>,
    #[expect(dead_code, reason = "held for its drop, which counts the client out")]
    pub counted: Option<Counted>,
}

/// Counts a client among those connected for as long as its data lives.
pub struct Counted(Arc<AtomicUsize>);

impl Counted {
    pub fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(count))
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, reason: DisconnectReason) {
        if let DisconnectReason::ProtocolError(error) = reason {
            tracing::warn!("client dropped: {error}");
        }
    }
}

impl State {
    #[expect(
        clippy::too_many_lines,
        reason = "every protocol global is created here, one after another"
    )]
    pub fn new(
        config: &Config,
        event_loop: &mut EventLoop<'static, State>,
        listen: bool,
    ) -> anyhow::Result<Self> {
        let display: Display<State> = Display::new().context("creating the Wayland display")?;
        let dh = display.handle();
        let handle = event_loop.handle();

        let socket_name = serve(display, &handle, listen)?;
        let (seat_state, seat) = new_seat(&dh, &config.desktop.input)?;
        let (pictures, loaded) = channel::channel();
        handle
            .insert_source(loaded, |event, (), state: &mut State| {
                if let channel::Event::Msg((uri, picture)) = event
                    && state.shell.picture_uri.as_ref() == Some(&uri)
                {
                    state.shell.picture = picture;
                    state.shell.fade_wallpaper();
                }
            })
            .map_err(|error| anyhow::anyhow!("listening for wallpapers: {error}"))?;

        let primary_selection_state = PrimarySelectionState::new::<Self>(&dh);
        glass::create_global(&dh);
        hdr::create_global(&dh);
        crate::color::management::create_global(&dh);
        crate::seat::cursor_shape::create_global(&dh);
        PointerConstraintsState::new::<Self>(&dh);
        RelativePointerManagerState::new::<Self>(&dh);
        PointerWarpManager::new::<Self>(&dh);
        text_input::create_globals(&dh);
        crate::seat::shortcuts_inhibit::create_global(&dh);
        XdgToplevelTagManager::new::<Self>(&dh);
        PointerGesturesState::new::<Self>(&dh);
        FifoManagerState::new::<Self>(&dh);
        AlphaModifierState::new::<Self>(&dh);
        XdgSystemBellState::new::<Self>(&dh);
        BackgroundEffectState::new::<Self>(&dh);
        CommitTimingManagerState::unmanaged::<Self>(&dh);
        ContentTypeState::new::<Self>(&dh);
        crate::seat::tablet::create_global(&dh);
        let pacing_log = || config.pacing_log.as_deref().and_then(FlipLog::open);
        let backend = match config.backend {
            BackendKind::Headless { .. } => {
                Backend::Headless(Box::new(Headless::new(pacing_log())?))
            }
            BackendKind::Nested { .. } => Backend::Nested(Box::new(Nested::new(&handle)?)),
            BackendKind::Tty => Backend::Tty(Box::new(Tty::new(&handle, &dh, pacing_log())?)),
        };
        let mut state = Self {
            buffers: Buffers::new(&dh, backend.gpu(), backend.syncobj_device()),
            backend,
            compositor_state: CompositorState::new_v6::<Self>(&dh),
            xdg_shell_state: XdgShellState::new::<Self>(&dh),
            xwayland_shell_state: XWaylandShellState::new::<Self>(&dh),
            _xdg_decoration_state: XdgDecorationState::new::<Self>(&dh),
            _xdg_dialog_state: XdgDialogState::new::<Self>(&dh),
            shm_state: ShmState::new::<Self>(&dh, Vec::new()),
            _output_manager_state: OutputManagerState::new_with_xdg_output::<Self>(&dh),
            data_device_state: DataDeviceState::new::<Self>(&dh),
            data_control_state: DataControlState::new::<Self, _>(
                &dh,
                Some(&primary_selection_state),
                unsandboxed,
            ),
            wlr_data_control_state: WlrDataControlState::new::<Self, _>(
                &dh,
                Some(&primary_selection_state),
                unsandboxed,
            ),
            primary_selection_state,
            toplevels: Toplevels::new(&dh),
            dock: Dock::new(&dh),
            _toplevel_icons: XdgToplevelIconManager::new::<Self>(&dh),
            workspace_list: WorkspaceList::new(&dh),
            xdg_activation_state: XdgActivationState::new::<Self>(&dh),
            xdg_foreign_state: XdgForeignState::new::<Self>(&dh),
            layer_shell_state: WlrLayerShellState::new_with_filter::<Self, _>(&dh, unsandboxed),
            session_lock_state: SessionLockManagerState::new::<Self, _>(&dh, unsandboxed),
            heads: Vec::new(),
            output_management: OutputManagement::new(&dh),
            power: PowerManagement::new(&dh),
            gamma: GammaControls::new(&dh),
            idle: Idle::new(&dh),
            eis: Eis::new(&dh),
            global_shortcuts: GlobalShortcuts::new(&dh),
            input_capture: InputCapture::new(&dh),
            hdr: Hdr::default(),
            color_followers: crate::color::management::Followers::default(),
            captures: Captures::new(&dh),
            shortcut_inhibitors: Vec::new(),
            tablets: Tablets::default(),
            _security_context_state: SecurityContextState::new::<Self, _>(&dh, unsandboxed),
            _virtual_keyboard_state: VirtualKeyboardManagerState::new::<Self, _>(&dh, unsandboxed),
            popups: PopupManager::default(),
            popup_grab: None,
            menu_press: None,
            closing_press: None,
            seat_state,
            seat,
            display: dh,
            stopped: Cell::new(false),
            loop_handle: handle.clone(),
            started: Instant::now(),
            clients: Arc::default(),
            last_frame: Instant::now(),
            next_frame: Some(Instant::now()),
            hidden_told: Instant::now(),
            early_frame: false,
            shell: Shell {
                screen_time: ScreenTime::load(config.screen_time.clone()),
                window_sizes: WindowSizes::load(config.window_sizes.clone()),
                ..Shell::new(config.desktop.clone())
            },
            pressed_button: None,
            last_titlebar_click: None,
            hot_corner: HotCorner::default(),
            workspace_scroll: 0.0,
            swipe: None,
            pinch: None,
            drag_ending: None,
            toplevel_drags: Vec::new(),
            carried: None,
            socket_name,
            environment: config.environment.clone(),
            own_wallpaper: config.wallpaper.clone(),
            own_keyboard_layout: config.keyboard_layout.clone(),
            shortcuts: config.shortcuts,
            sets_depth: config.sets_depth,
            taken_keys: HashSet::new(),
            super_tap: SuperTap::Up,
            shell_actions: ShellActions::new(&config.environment),
            control: None,
            session: None,
            sounds: config.sounds,
            x11: None,
            settings: None,
            waits: Waits::default(),
            subscribers: Vec::new(),
            told: crate::events::Told::default(),
            told_layout: None,
            layer_focus: None,
            touches: HashMap::new(),
            touchscreens: 0,
            tablet_mode: crate::tablet_mode::TabletMode::new(),
            rotation: crate::rotation::Rotation::default(),
            display_pens: HashSet::new(),
            finger_places: HashMap::new(),
            touch_gesture: None,
            devices: Vec::new(),
            pen: Pen::default(),
            spawner: None,
            desktop_icons: DesktopIcons::new(config.desktop_icons_program.clone()),
            priority: config.cgroups.clone().map(|places| {
                let bus = session::bus_address(&config.environment, gio::BusType::Session);
                Priority::start(places, bus)
            }),
            pictures,
        };
        // Before the time limit realtime priority comes with, which what the
        // spawner starts is to be without.
        state.spawner = config.spawner.as_deref().and_then(|program| {
            Spawner::start(program)
                .inspect_err(|error| tracing::warn!("no spawner: {error}"))
                .ok()
        });
        spawner::raise_open_files();
        let system_bus = session::bus_address(&config.environment, gio::BusType::System);
        if config.realtime {
            realtime::start(system_bus.clone());
        }
        // Only on a system bus of its own outside the desktop session, as
        // in tests.
        if (config.desktop_session || system_bus.is_some())
            && let Some(follower) = crate::rotation::watch(&state.loop_handle, system_bus)
        {
            state.follow_accelerometer(follower);
        }

        state.load_wallpaper();
        let (decoded, icons) = ping::make_ping()?;
        state
            .loop_handle
            .insert_source(icons, |(), (), state| {
                let gpu = state.backend.gpu_mut();
                gpu.assets.icons.take_up(&mut gpu.renderer);
                state.queue_frame();
            })
            .map_err(|error| anyhow::anyhow!("watching icons decoded: {}", error.error))?;
        state.backend.gpu_mut().assets.icons.wake_with(decoded);
        crate::tearing::create_global(&state.display);
        crate::toplevel_drag::create_global(&state.display);
        crate::virtual_pointer::create_global(&state.display);
        match config.backend {
            BackendKind::Headless { outputs } | BackendKind::Nested { outputs } => {
                for _ in 0..outputs {
                    state.add_output(config.output_size, None)?;
                }
            }
            BackendKind::Tty => state.tty_scan(),
        }
        state.restore_layout();

        if config.settings != SettingsSource::Fixed {
            state.follow_settings(config.settings.clone())?;
        }
        crate::dialogs::restrict_importer(&state.display, &state.xdg_foreign_state);
        handle
            .insert_source(
                Timer::from_duration(screen_time::SAVE_EVERY),
                |_, (), state| {
                    state.keep_screen_time();
                    TimeoutAction::ToDuration(screen_time::SAVE_EVERY)
                },
            )
            .map_err(|error| anyhow::anyhow!("starting the screen time clock: {error}"))?;
        handle
            .insert_source(Timer::immediate(), |_, (), state| {
                state.follow_night_light();
                TimeoutAction::ToDuration(night_light::EVERY)
            })
            .map_err(|error| anyhow::anyhow!("starting night light: {error}"))?;
        if config.fade_in {
            state.draw_curtain();
        }
        // Under a curtain it is heard as that lifts.
        if state.sounds && state.shell.curtain.is_none() {
            drop(crate::sounds::play(&state.environment, "desktop-login"));
        }
        Ok(state)
    }

    fn follow_settings(&mut self, source: SettingsSource) -> anyhow::Result<()> {
        let (sender, receiver) = channel::channel();
        self.loop_handle
            .insert_source(receiver, |event, (), state: &mut State| {
                if let channel::Event::Msg(desktop) = event {
                    state.apply_desktop(desktop);
                }
            })
            .map_err(|error| anyhow::anyhow!("listening for settings: {error}"))?;
        let (watcher, read) =
            Watcher::start(source, sender).context("reading the session's settings")?;
        self.settings = Some(watcher);
        let num_lock = read.behaviour.num_lock_at_start;
        self.apply_desktop(read);
        if num_lock {
            self.set_locks(true, false);
        }
        Ok(())
    }

    /// Follows settings that changed.
    pub fn apply_desktop(&mut self, mut desktop: Desktop) {
        if let Some(wallpaper) = &self.own_wallpaper {
            desktop.look.wallpaper.clone_from(wallpaper);
        }
        if let Some(layout) = &self.own_keyboard_layout {
            desktop.input.layout.clone_from(layout);
        }
        if !self.shortcuts {
            desktop.input.shortcuts.clear();
        }
        self.fade_restyle(&desktop.look);
        let previous = std::mem::replace(&mut self.shell.desktop, desktop);
        if previous.look.wallpaper != self.shell.desktop.look.wallpaper {
            self.shell.fade_wallpaper();
        }
        self.load_wallpaper();
        let look = &self.shell.desktop.look;
        self.shell
            .cursor
            .set_theme(&look.cursor_theme, look.cursor_size);
        self.name_cursor();
        if previous.layouts != self.shell.desktop.layouts {
            self.restore_layout();
            self.rehome_layers();
        }
        if previous.eight_bit != self.shell.desktop.eight_bit {
            self.restore_ten_bit();
        }
        if previous.sdr_brightness != self.shell.desktop.sdr_brightness
            || previous.hdr_peaks != self.shell.desktop.hdr_peaks
        {
            self.follow_hdr_levels();
        }
        if previous.workspaces != self.shell.desktop.workspaces {
            self.tidy_workspaces();
        }
        if previous.window_rules != self.shell.desktop.window_rules {
            self.follow_window_rules(&previous.window_rules);
        }
        let behaviour = &self.shell.desktop.behaviour;
        if previous.behaviour.tile_gaps != behaviour.tile_gaps
            || previous.behaviour.edge_tiling != behaviour.edge_tiling
        {
            self.retile();
        }
        if previous.night_light != self.shell.desktop.night_light {
            self.follow_night_light();
        }
        if previous.behaviour.tablet_mode != self.shell.desktop.behaviour.tablet_mode {
            self.reconsider_tablet_mode();
        }
        if previous.behaviour.rotation_locked != self.shell.desktop.behaviour.rotation_locked {
            self.reconsider_rotation();
        }
        if previous.behaviour.desktop_icons != self.shell.desktop.behaviour.desktop_icons {
            self.follow_desktop_icons();
        }
        if previous.behaviour.screen_time && !self.shell.desktop.behaviour.screen_time {
            self.shell.screen_time.forget(&mut self.shell.disk);
        }
        self.count_screen_time();
        if previous.behaviour.cpu_for_focused_app
            != self.shell.desktop.behaviour.cpu_for_focused_app
            || previous.behaviour.vram_for_focused_app
                != self.shell.desktop.behaviour.vram_for_focused_app
        {
            self.prioritize(self.focused());
        }
        let overlay = self.shell.desktop.behaviour.performance_overlay;
        if previous.behaviour.performance_overlay != overlay {
            self.shell.performance.shown = overlay;
        }
        let input = self.shell.desktop.input.clone();
        if previous.input.layout != input.layout || previous.input.repeat != input.repeat {
            self.configure_keyboard(&input.layout, input.repeat.rate, input.repeat.delay_ms);
            self.tell_keyboard_layout();
        }
        if previous.input.mouse != input.mouse || previous.input.touchpad != input.touchpad {
            self.backend.configure_devices(&input);
        }
    }

    fn name_cursor(&mut self) {
        let (theme, size) = self.shell.cursor.theme();
        let named = [
            ("XCURSOR_THEME", theme.to_owned()),
            ("XCURSOR_SIZE", size.to_string()),
        ];
        let mut renamed = false;
        for (name, value) in &named {
            match self
                .environment
                .iter_mut()
                .rev()
                .find(|(set, _)| set == name)
            {
                Some((_, set)) if set == value.as_str() => {}
                Some((_, set)) => {
                    *set = value.into();
                    renamed = true;
                }
                None => {
                    self.environment.push((name.into(), value.into()));
                    renamed = true;
                }
            }
        }
        if renamed && let Some(session) = &mut self.session {
            session.rename(&named);
        }
    }

    fn load_wallpaper(&mut self) {
        let look = &self.shell.desktop.look;
        let wanted = look.wallpaper.picture_uri(look.dark).map(str::to_owned);
        if wanted == self.shell.picture_uri {
            return;
        }
        self.shell.picture_uri.clone_from(&wanted);
        match wanted {
            Some(uri) => wallpaper::load(uri, self.pictures.clone()),
            None => self.shell.picture = None,
        }
    }

    /// Runs a shell command in the session, reaped once it ends.
    pub fn spawn(&self, command: &str) {
        self.run_command(command);
    }

    /// Runs a shell command that starts an app, moved out of the session
    /// into a scope of its own under app.slice, as apps the shell starts are:
    /// what it uses is its own, and it is prioritized while focused.
    pub fn spawn_app(&self, command: &str, id: &str) {
        let Some(started) = self.run_command(command) else {
            return;
        };
        let address = session::bus_address(&self.environment, gio::BusType::Session);
        let id = id.to_owned();
        std::thread::spawn(move || {
            if let Some(bus) = session::bus(address.as_deref()) {
                session::put_in_scope(&bus, &id, started.pid);
            }
        });
    }

    /// Runs a shell command in the session, and quits once it ends, or at
    /// once when it cannot run.
    pub fn spawn_to_end(&self, command: &str) {
        let Some(started) = self.run_command(command) else {
            self.stop();
            return;
        };
        let (ended, heard) = smithay::reexports::calloop::channel::channel::<()>();
        let inserted = self.loop_handle.insert_source(heard, |_, (), state| {
            state.stop();
        });
        if inserted.is_err() {
            tracing::warn!("cannot follow {command}: quitting");
            self.stop();
            return;
        }
        std::thread::spawn(move || {
            started.wait();
            let _ = ended.send(());
        });
    }

    fn run_command(&self, command: &str) -> Option<Started> {
        let program = Program {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), command.into()],
            environment: self.environment.clone(),
            fds: Vec::new(),
        };
        spawner::run(self.spawner.as_ref(), program)
            .inspect_err(|error| tracing::warn!("could not run {command}: {error}"))
            .ok()
    }

    pub fn add_client(&mut self, stream: UnixStream) {
        if let Err(error) = self.display.insert_client(
            stream,
            Arc::new(ClientState {
                counted: Some(Counted::new(&self.clients)),
                ..ClientState::default()
            }),
        ) {
            tracing::warn!("client refused: {error}");
        }
    }

    /// Runs the event loop until it is stopped.
    ///
    /// # Errors
    /// When waiting for events fails.
    pub fn run(&mut self, event_loop: &mut EventLoop<'static, State>) -> anyhow::Result<()> {
        while !self.stopped.get() {
            self.turn(event_loop, None)?;
        }
        Ok(())
    }

    /// Ends the event loop after the turn at hand.
    pub fn stop(&self) {
        self.stopped.set(true);
    }

    /// One turn of the event loop: waits for something to happen, or for
    /// the next frame, `most` at most, and draws the frame once it is due.
    /// Whatever happened asks for a frame, so that nothing changed goes
    /// undrawn, while with nothing happening and nothing moving the loop
    /// sleeps.
    ///
    /// # Errors
    /// When waiting for events fails.
    pub fn turn(
        &mut self,
        event_loop: &mut EventLoop<'static, State>,
        most: Option<Duration>,
    ) -> anyhow::Result<()> {
        let now = Instant::now();
        realtime::keep();
        // While every display is about to show a frame, the next waits for
        // one to say it has; the deadline after that is only there in case
        // none ever does.
        let due = self.next_frame.map(|due| {
            if self.backend.takes_frame() {
                due
            } else {
                self.frame_due(now).unwrap_or(now + self.refresh())
            }
        });
        let deadline = match (due, most.map(|most| now + most)) {
            (Some(due), Some(most)) => Some(due.min(most)),
            (due, most) => due.or(most),
        };
        event_loop
            .dispatch(
                deadline.map(|deadline| deadline.saturating_duration_since(now)),
                self,
            )
            .context("running the event loop")?;
        let now = Instant::now();
        if deadline.is_none_or(|deadline| now < deadline) {
            self.queue_frame();
        }
        if self.next_frame.is_some_and(|due| due <= now) && self.backend.takes_frame() {
            self.frame();
        }
        self.flush();
        Ok(())
    }

    pub(crate) fn capture_output(&mut self, output: &Output, capture: crate::backend::Capture) {
        self.backend.capture(output, capture);
        self.queue_frame();
    }

    pub(crate) fn queue_frame(&mut self) {
        let due = self
            .frame_due(Instant::now())
            .unwrap_or(self.last_frame + self.refresh());
        self.frame_at(due);
    }

    fn frame_due(&self, now: Instant) -> Option<Instant> {
        let draw = self.shell.performance.longest_draw(now);
        self.backend.frame_due(now, draw)
    }

    fn frame_at(&mut self, at: Instant) {
        self.next_frame = Some(self.next_frame.map_or(at, |due| due.min(at)));
    }

    pub(crate) fn frame_queued(&self) -> bool {
        self.next_frame.is_some()
    }

    pub(crate) fn refresh(&self) -> Duration {
        self.shell
            .outputs
            .iter()
            .filter_map(refresh_period)
            .min()
            .unwrap_or(FRAME)
    }

    fn keeps_moving(&self) -> bool {
        self.shell.animating()
            || self.shell.performance.panel.is_some()
            || self.shell.cursor.animated()
            || self.backend.gpu().renderer.running()
            || !self.waits.windows.is_empty()
            || !self.waits.idle.is_empty()
    }

    pub(crate) fn frame(&mut self) {
        self.next_frame = None;
        self.carry_window();
        self.shell.find_covering();
        let now = Instant::now();
        self.last_frame = now;
        let scale = self
            .shell
            .outputs
            .iter()
            .map(|output| output.current_scale().fractional_scale())
            .fold(1.0, f64::max);
        self.shell.cursor.set_scale(scale);
        if let Some(again) = self.follow_refresh_rates(now) {
            self.frame_at(again);
        }
        self.attach_dialogs();
        self.shell.dim_blocked(now);
        self.answer_titlebar_buttons(now);
        self.draw_switcher();
        self.draw_overview();
        self.lift_curtain(now);
        let dark = self.shell.desktop.look.dark;
        let (gpu, clients) = (self.backend.gpu(), &self.clients);
        let windows = self.shell.windows.len();
        self.shell.performance.write(now, dark, || Session {
            renderer: gpu.describe(),
            up: now.saturating_duration_since(self.started),
            windows,
            clients: clients.load(Ordering::Relaxed),
        });
        let started = Instant::now();
        self.backend.gpu_mut().cleanup();
        let changed = self.backend.render(&mut self.shell, now);
        if let Err(error) = self.backend.gpu_mut().renderer.flush() {
            tracing::warn!("the GPU did not take the frame's work: {error}");
        }
        let ended = Instant::now();
        let gpu = self.backend.gpu_mut().renderer.take_gpu_time();
        if let Some(gpu) = gpu.filter(|gpu| !gpu.is_zero()) {
            self.backend.log_event(
                "gpu",
                format_args!("took={:.3}", gpu.as_secs_f64() * 1000.0),
            );
        }
        self.shell.performance.gpu_finished(gpu);
        self.shell
            .performance
            .drawn(started, ended, !changed.is_empty());
        if let Some(held) = self.backend.take_held() {
            self.frame_at(held);
        }
        if self.shell.workspaces.finish_slides(now) {
            self.tidy_workspaces();
        }
        self.captures_changed();
        self.outputs_drawn(&changed);
        self.lock_drawn();
        self.tell_idle();
        self.shell.finish_animations(now);
        let live = self.draw_live_pictures();
        self.tell_outputs();
        self.tell_colors();
        self.tell_x11();
        // A display still to show an earlier frame lets its clients draw
        // once it has, at its own pace.
        let taking: Vec<Output> = self
            .shell
            .outputs
            .iter()
            .filter(|output| changed.contains(output) || !self.backend.awaits_frame_on(output))
            .cloned()
            .collect();
        let hidden = self.tell_drawn(live, &taking);
        self.tell_x11_menus_drawn();
        if let Some(next) = self.tell_hidden(&hidden) {
            self.frame_at(next);
        }
        self.tell_buffer_preferences();
        if self.release_due_updates(&taking) {
            self.queue_frame();
        }
        self.popups.cleanup();
        // Before the toplevels, so a dock has the picture of a window
        // minimized before its handle says so.
        self.publish_dock();
        self.publish_toplevels();
        self.publish_workspaces();
        self.tell_changes();
        self.eis_windows_changed();
        self.resolve_waits();
        if self.keeps_moving() {
            self.queue_frame();
        }
        if let Some(idle) = self.next_idle() {
            self.frame_at(idle);
        }
    }

    pub(crate) fn frame_early(&mut self, input: bool) {
        if self.early_frame || !self.backend.refreshes() {
            return;
        }
        self.early_frame = true;
        self.loop_handle.insert_idle(move |state| {
            state.early_frame = false;
            let due = !input || {
                state.queue_frame();
                state.next_frame.is_some_and(|due| due <= Instant::now())
            };
            if state.backend.takes_frame() && due {
                // Input and replies reach clients before the frame is drawn.
                state.flush();
                state.frame();
            }
        });
    }

    fn tell_drawn(&mut self, live: bool, taking: &[Output]) -> Vec<WindowId> {
        let time = self.started.elapsed();
        if live && let Some(output) = self.shell.outputs.first() {
            let on_output = |_: &WlSurface, _: &SurfaceData| Some(output.clone());
            for window in self
                .shell
                .windows
                .iter()
                .filter(|window| window.mapped && window.minimized)
            {
                window
                    .surface
                    .send_frame(output, time, Some(Duration::ZERO), on_output);
            }
        }
        let pictured = self
            .shell
            .overview
            .as_ref()
            .is_some_and(|overview| overview.active);
        let (told, hidden): (Vec<&Window>, Vec<&Window>) = self
            .shell
            .windows
            .iter()
            .filter(|window| window.mapped && !(live && window.minimized))
            .partition(|window| {
                self.shell.shows(window) && !self.shell.covered(window)
                    || pictured && window.shown()
                    || self.captured(window.id)
            });
        let hidden = hidden.iter().map(|window| window.id).collect();
        let first = self.shell.outputs.first();
        let told: Vec<(&Window, Option<Output>)> = told
            .into_iter()
            .map(|window| (window, self.home_of(window).or_else(|| first.cloned())))
            .collect();
        let mut feedbacks = Vec::new();
        for output in &self.shell.outputs {
            let mut feedback = OutputPresentationFeedback::new(output);
            let on_output = |_: &WlSurface, _: &SurfaceData| Some(output.clone());
            // Every frame is drawn, none shown from a client's buffer as
            // it is.
            let flags = |_: &WlSurface, _: &SurfaceData| wp_presentation_feedback::Kind::empty();
            // Commits since a frame still waiting to be shown go with the
            // next one drawn there.
            let taking = taking.contains(output);
            let homed = |(_, home): &&(&Window, Option<Output>)| home.as_ref() == Some(output);
            for (window, _) in told.iter().filter(homed).filter(|_| taking) {
                window
                    .surface
                    .send_frame(output, time, Some(Duration::ZERO), on_output);
                window
                    .surface
                    .take_presentation_feedback(&mut feedback, on_output, flags);
            }
            for layer in layer_map_for_output(output).layers().filter(|_| taking) {
                layer.send_frame(output, time, Some(Duration::ZERO), on_output);
                layer.take_presentation_feedback(&mut feedback, on_output, flags);
            }
            let lock = self
                .shell
                .locked
                .as_ref()
                .and_then(|locked| locked.surface_on(output))
                .filter(|_| taking);
            let icon = self.shell.drag_icon.as_ref().map(|icon| &icon.surface);
            let cursor = match &self.shell.cursor.status {
                CursorImageStatus::Surface(surface) => Some(surface),
                _ => None,
            };
            let method = self
                .shell
                .text_input
                .popups()
                .iter()
                .map(|popup| &popup.surface);
            for surface in lock.into_iter().chain(icon).chain(cursor).chain(method) {
                send_frames_surface_tree(surface, output, time, Some(Duration::ZERO), on_output);
                if taking {
                    take_presentation_feedback_surface_tree(
                        surface,
                        &mut feedback,
                        on_output,
                        flags,
                    );
                }
            }
            if taking {
                feedbacks.push((output.clone(), feedback));
            }
        }
        for (output, feedback) in feedbacks {
            if let Some(feedback) = self.backend.hold_feedback(&output, feedback) {
                self.present_unchanged(&output, feedback);
            }
        }
        hidden
    }

    fn present_unchanged(&self, output: &Output, mut feedback: OutputPresentationFeedback) {
        let now = Instant::now();
        let clock = Duration::from(Clock::<Monotonic>::new().now());
        let (time, refresh, sequence) = match self.backend.next_refresh(output, now) {
            Some((at, refresh, sequence)) => {
                (clock + at.saturating_duration_since(now), refresh, sequence)
            }
            None => (
                clock,
                Refresh::fixed(refresh_period(output).unwrap_or(FRAME)),
                0,
            ),
        };
        feedback.presented(
            Time::<Monotonic>::from(time),
            refresh,
            sequence,
            wp_presentation_feedback::Kind::empty(),
        );
    }

    /// Tells the window covering a display in front to hand over buffers
    /// its plane shows as they are, so it is shown without being drawn
    /// again, and every other window those the GPU draws from.
    fn tell_buffer_preferences(&self) {
        for output in &self.shell.outputs {
            let Some((scanout, sampled)) = self.backend.dmabuf_feedback(output) else {
                continue;
            };
            let front = self.shell.covering_in_front(output).map(|window| window.id);
            let area = output_area(output);
            let on_output = |_: &WlSurface, _: &SurfaceData| Some(output.clone());
            for window in self
                .shell
                .windows
                .iter()
                .filter(|window| self.shell.shows(window) && window.frame().overlaps(area))
            {
                let feedback = if front == Some(window.id) {
                    scanout
                } else {
                    sampled
                };
                window
                    .surface
                    .send_dmabuf_feedback(output, on_output, |_, _| feedback);
            }
        }
    }

    /// Hands clients what they were sent, after each turn of the event loop.
    pub fn flush(&mut self) {
        let _ = self.display.flush_clients();
    }
}

pub(crate) fn refresh_period(output: &Output) -> Option<Duration> {
    let millihertz = u64::try_from(output.current_mode()?.refresh)
        .ok()
        .filter(|&millihertz| millihertz > 0)?;
    Some(Duration::from_nanos(1_000_000_000_000 / millihertz))
}

fn serve(
    mut display: Display<State>,
    handle: &LoopHandle<'static, State>,
    listen: bool,
) -> anyhow::Result<Option<OsString>> {
    let socket_name = if listen {
        let source = ListeningSocketSource::new_auto().context("opening a Wayland socket")?;
        let name = source.socket_name().to_os_string();
        handle
            .insert_source(source, |stream, (), state| state.add_client(stream))
            .map_err(|error| anyhow::anyhow!("watching the Wayland socket: {error}"))?;
        Some(name)
    } else {
        None
    };
    let clients = display
        .backend()
        .poll_fd()
        .try_clone_to_owned()
        .context("watching the Wayland display")?;
    handle
        .insert_source(
            Generic::new(clients, Interest::READ, Mode::Level),
            move |_, _, state| {
                display
                    .dispatch_clients(state)
                    .map_err(std::io::Error::other)?;
                Ok(PostAction::Continue)
            },
        )
        .map_err(|error| anyhow::anyhow!("watching the Wayland display: {error}"))?;
    Ok(socket_name)
}

fn new_seat(
    display: &DisplayHandle,
    input: &Input,
) -> anyhow::Result<(SeatState<State>, Seat<State>)> {
    let mut seat_state = SeatState::new();
    let mut seat = seat_state.new_wl_seat(display, "seat0");
    let (delay, rate) = (input.repeat.delay_ms, input.repeat.rate);
    if let Err(error) = seat.add_keyboard(crate::keyboard::xkb_config(&input.layout), delay, rate) {
        tracing::warn!(layout = ?input.layout, "no keymap for the layouts set: {error}");
        seat.add_keyboard(XkbConfig::default(), delay, rate)
            .context("loading the keymap")?;
    }
    seat.add_pointer();
    Ok((seat_state, seat))
}
