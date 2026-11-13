use std::{
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    os::unix::net::UnixStream,
    os::unix::process::ExitStatusExt,
    process::ExitStatus,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Context;
use calloop::{
    EventLoop, Interest, LoopHandle, Mode, PostAction, channel,
    generic::Generic,
    ping,
    timer::{TimeoutAction, Timer},
};
use wayland_protocols::{
    wp::keyboard_shortcuts_inhibit::zv1::server::zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
    xdg::toplevel_drag::v1::server::xdg_toplevel_drag_v1::XdgToplevelDragV1,
};
use wayland_server::{
    Client, Display, DisplayHandle, ListeningSocket,
    backend::{ClientData, ClientId, DisconnectReason},
    protocol::wl_surface::WlSurface,
};

use crate::{
    animation::{Kind, Motion, Pose, Spring},
    backend::{
        Asked, Backend, Pointing, flip_log::FlipLog, headless::Headless, nested::Nested, tty::Tty,
    },
    capture::Captures,
    clock,
    config::{BackendKind, Config, SettingsSource},
    control::{ControlSocket, Reply, Subscriber},
    cursor::Cursor,
    curtain::Curtain,
    eis::Eis,
    geometry::{Logical, Point},
    glass::Glass,
    global_shortcuts::GlobalShortcuts,
    hdr::{self, Hdr},
    idle::Idle,
    input_capture::InputCapture,
    keyboard::SuperTap,
    layers::{LayerSurface, map_of},
    lock::Locked,
    night_light::{self, Warmth},
    outputs::{
        Head, Output, gamma::GammaControls, management::OutputManagement, power::PowerManagement,
    },
    overview::Overview,
    performance::{Performance, Session},
    pointer::HotCorner,
    presentation::{Presented, Refresh},
    priority::Priority,
    protocols::presentation_time::wp_presentation_feedback::Kind as Shown,
    render::snapshot::Snapshot,
    scratchpad::Scratchpad,
    screen_time::{self, ScreenTime},
    seat::{
        Seat,
        keyboard::{Keycode, XkbConfig},
        pointer::PointerGrab,
        serials::Serials,
        tablet::Tablets,
    },
    session::{self, DesktopSession, ShellActions},
    settings::{Desktop, Input, KeyboardLayout, SettingsTold, Wallpaper, Watcher, WindowButton},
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
    startup_status: Cell<u8>,
    pub loop_handle: LoopHandle<'static, State>,
    pub started: Instant,
    /// The Wayland clients connected, Xwayland's own aside.
    pub clients: Arc<AtomicUsize>,
    last_frame: Instant,
    next_frame: Option<Instant>,
    frame_asked: Option<Instant>,
    pub(crate) hidden_told: Instant,
    pub(crate) timed: Vec<crate::pacing::Timed>,
    pub(crate) timed_wake: Option<Instant>,
    pub(crate) fifo_surfaces: usize,
    pub(crate) unfinished: Vec<Client>,
    pointer_drawn: Point<f64, Logical>,
    pub(crate) trail: crate::trail::Trail,
    pointer_told: Point<f64, Logical>,
    early_frame: bool,
    pub backend: Backend,
    pub shell: Shell,
    pub seat: Seat,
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
    /// Toplevel drags clients made, and the one whose drag is on.
    pub toplevel_drags: Vec<XdgToplevelDragV1>,
    pub carried: Option<XdgToplevelDragV1>,
    pub socket_name: Option<OsString>,
    /// Set for everything Meridian runs.
    pub environment: Vec<(OsString, OsString)>,
    pub fonts: crate::fonts::Fonts,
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
    pub waking: crate::waking::Waking,
    /// Whether the memory of the glass across each output was made ahead
    /// of need, once the session first had nothing to draw.
    pub pictures_warm: bool,
    pub super_tap: SuperTap,
    pub shell_actions: ShellActions,
    /// The power button, while Meridian holds it from logind.
    pub power_key: Option<crate::power_key::PowerKey>,
    pub(crate) power_held: Option<crate::power_key::PowerHeld>,
    pub control: Option<ControlSocket>,
    /// Being the desktop session, when it is.
    pub session: Option<DesktopSession>,
    /// Whether the session's start and end are heard.
    pub sounds: bool,
    /// Running X11 apps, unless the config leaves them out.
    pub x11: Option<Xwayland>,
    /// Following the session's settings, unless they are fixed.
    pub settings: Option<Watcher>,
    style_replies: VecDeque<Reply>,
    /// The windows the last frame had out of sight, drawing at a crawl.
    pub out_of_sight: Vec<WindowId>,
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
    pub(crate) rotation: crate::rotation::Rotation,
    pub(crate) light: crate::light::Light,
    pub(crate) proximity: crate::proximity::Proximity,
    pub(crate) display_pens: HashSet<String>,
    pub(crate) finger_places: HashMap<u32, Point<f64, Logical>>,
    pub(crate) dark_taps: crate::dark_taps::DarkTaps,
    pub(crate) pointer_away: bool,
    pub(crate) pointer_home: Option<Point<f64, Logical>>,
    pub(crate) touch_gesture: Option<crate::touch_gestures::TouchGesture>,
    pub(crate) devices: Vec<(String, crate::control::DeviceInfo)>,
    pub pen: Pen,
    /// CPU time and graphics memory prioritized for the focused app, where
    /// the system lets them be.
    pub priority: Option<Priority>,
    /// Starts what Meridian runs, once the loop runs at realtime priority.
    pub spawner: Option<Spawner>,
    /// Where pictures are handed back once loaded.
    pub pictures: channel::Sender<(String, Option<Arc<Picture>>)>,
    /// Where large buffers in memory are read as they are committed; none
    /// where they are read as frames are drawn.
    pub shm_reader: Option<crate::shm::Reader>,

    pub shortcut_inhibitors: Vec<ZwpKeyboardShortcutsInhibitorV1>,
    pub frame_takers:
        Vec<crate::protocols::frames::meridian_output_frames_v1::MeridianOutputFramesV1>,
    pub stream_session: Option<crate::stream_session::StreamSession>,
    pub pointer_held_told: bool,
    pub tablets: Tablets,
    pub selections: crate::selection::Selections,
    pub activation: crate::activation::Tokens,
    pub exports: crate::foreign::Exports,
    /// Every display the backend drives, in the layout or not.
    pub heads: Vec<Head>,
    pub output_management: OutputManagement,
    pub power: PowerManagement,
    pub gamma: GammaControls,
    pub idle: Idle,
    pub eis: Eis,
    pub global_shortcuts: GlobalShortcuts,
    pub haptics: crate::haptics::Haptics,
    pub input_capture: InputCapture,
    pub hdr: Hdr,
    pub color_followers: crate::color::management::Followers,
    pub captures: Captures,
    pub toplevels: Toplevels,
    pub dock: Dock,
    /// Who is told which display is in the Mobile layout.
    pub mobile_told: crate::mobile::Told,
    pub workspace_list: WorkspaceList,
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
    /// The display a stream shows the session on, the only one that shows it
    /// while there is one.
    pub stream_display: Option<Output>,
    /// Other machines' displays streamed here, each on a workspace of its own.
    pub streams: crate::stream_workspaces::Streams,
    /// Where the pointer is, in the layout.
    pub pointer: Point<f64, Logical>,
    /// What a client drags, drawn at the pointer, or at the finger carrying
    /// the drag while one does.
    pub drag_icon: Option<DragIcon>,
    pub drag_finger: Option<(u32, Point<f64, Logical>)>,
    /// X11 menus and tooltips shown, bottom to top, drawn over the windows
    /// where they put themselves.
    pub x11_menus: Vec<crate::xwayland::X11Window>,
    /// Apps' text fields and the input method typing into them.
    pub text_input: TextInput,
    /// The wallpaper as drawn, and the URI of the picture wanted, which
    /// takes its place once decoded.
    pub wallpaper: wallpaper::Shown,
    pub picture_uri: Option<String>,
    /// The wallpaper as it was, fading into the one it changed to.
    pub wallpaper_fade: Option<wallpaper::Fade>,
    pub desktop: Desktop,
    pub workspaces: Workspaces,
    pub scratchpad: Scratchpad,
    /// The windows spread out to pick one from, and while they go back.
    pub overview: Option<Overview>,
    /// Apps started from an icon on the Mobile display, each a card until
    /// its window shows.
    pub launches: crate::mobile::launch::Launches,
    /// The gesture handle over the Mobile display's bottom edge.
    pub handle: crate::mobile::handle::Handle,
    /// The button turning the display held by the rotation lock once.
    pub rotate_button: crate::rotation::RotateButton,
    /// The Mobile display's row held in its order after an app was gone to
    /// along the bottom edge, until an app is used or a while has passed.
    pub order_held: Option<calloop::RegistrationToken>,
    /// The glass across a Mobile display that comes over home as an app or
    /// the app switcher covers it, with glass on.
    pub home_glass: crate::scene::Id,
    /// The app grid while fingers take it open or shut, and as it settles.
    pub layer_pull: Option<crate::layer_pull::LayerPull>,
    /// The Control Center or Search come to rest open where it was slid
    /// in, which stays darkened under it while it shows.
    pub layer_rested: Option<(crate::outputs::Output, crate::layer_pull::Pulled)>,
    /// What darkens what the Control Center or Search does not cover.
    pub layer_scrim: crate::scene::Id,
    /// How far the dock's plate at rest reaches up from the bottom of its
    /// output, as the dock tells: none while it is not there.
    pub dock_reach: i32,
    /// When a gauge measuring what is behind a canvas wants a frame.
    pub gauge_due: Option<Instant>,
    /// Surfaces with glass, whether or not any of them is glass now.
    pub glazed: Vec<WlSurface>,
    /// Surfaces given a canvas, whether or not they still have it.
    pub canvases: Vec<WlSurface>,
    /// Commits of canvases that show held back until their icons are drawn.
    pub unready_canvases: Vec<crate::canvas::Unready>,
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
    pub on_screen_keyboard: crate::on_screen_keyboard::OnScreenKeyboard,
    /// The bar brought in over a fullscreen window, while it shows.
    pub bar_reveal: Option<crate::bar_reveal::BarReveal>,
    pub text_loupe: crate::text_loupe::TextLoupe,
    /// The arrow a finger going back from a side draws.
    /// The outputs as they were before the look changed, fading away.
    pub theme_fade: Option<ThemeFade>,
    /// Clients that did not draw during the last change of style, until
    /// they draw during one.
    pub style_silent: Vec<ClientId>,
    /// Black over everything, as the session starts, comes back or ends.
    pub curtain: Option<Curtain>,
    /// The displays dimmed before they turn off when idle.
    pub idle_dim: Option<crate::idle_dim::IdleDim>,
    pub performance: Performance,
    /// Sets the text of Meridian's own titles and cards.
    pub typesetter: crate::typeset::Typesetter,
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
    /// The surface it was a menu from: another menu from there showing
    /// takes its place at once, as a menu bar's do.
    pub menu_of: Option<WlSurface>,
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
        workspaces.tidy(desktop.workspaces, None, |_| false);
        let mut cursor = Cursor::default();
        cursor.set_theme(&desktop.look.cursor_theme, desktop.look.cursor_size);
        Self {
            wallpaper: wallpaper::Shown {
                look: desktop.look.wallpaper.clone(),
                ..wallpaper::Shown::default()
            },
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
            || self.launches.animating(Instant::now())
            || !self.leaving.is_empty()
            || self.workspaces.sliding()
            || self
                .overview
                .as_ref()
                .is_some_and(|overview| overview.animating(Instant::now()))
            || self
                .layer_pull
                .as_ref()
                .is_some_and(|pull| pull.animating(Instant::now()))
            || self.windows.iter().any(|window| {
                let now = Instant::now();
                window.motion.is_some()
                    || window.until_drawn.is_some()
                    || window.reshape_from.is_some()
                    || !window.in_use.done(now)
                    || !window.dimmed.done(now)
                    || window.buttons.iter().any(|button| !button.done(now))
                    || window.bottom_color.is_some_and(|color| !color.done(now))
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
            || self.handle.fading(Instant::now())
            || self.bar_moving(Instant::now())
            || self.text_loupe.animating(Instant::now())
            || self.canvases_animating()
            || self.theme_fade.is_some()
            || self.curtain.is_some()
            || self
                .idle_dim
                .as_ref()
                .is_some_and(|dim| dim.moving(Instant::now()))
            || self.wallpaper_fade.is_some()
            || self
                .locked
                .as_ref()
                .is_some_and(|locked| locked.coming(Instant::now()))
    }

    /// Draws the wallpaper as set, with the picture at `uri`, fading into
    /// it when it is drawn otherwise than before.
    pub fn show_wallpaper(&mut self, uri: Option<String>, picture: Option<Arc<Picture>>) {
        let shown = wallpaper::Shown {
            look: self.desktop.look.wallpaper.clone(),
            uri,
            picture,
        };
        if !shown.draws_as(&self.wallpaper) {
            self.wallpaper_fade = wallpaper::Fade::new(Instant::now(), self.desktop.animations);
        }
        self.wallpaper = shown;
    }

    /// Whether the picture wanted is still being decoded.
    pub fn decoding_wallpaper(&self) -> bool {
        self.picture_uri != self.wallpaper.uri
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

    pub(crate) fn keep_silent(&mut self, fade: Option<ThemeFade>) {
        self.style_silent
            .extend(fade.into_iter().flat_map(ThemeFade::silent));
    }

    /// Lets go of what has played to its end.
    pub fn finish_animations(&mut self, now: Instant) {
        self.closing.retain(|closing| !closing.motion.done(now));
        self.leaving.retain(|leaving| !leaving.motion.done(now));
        self.finish_launches(now);
        self.overview.take_if(|overview| overview.over(now));
        if self
            .theme_fade
            .as_ref()
            .is_some_and(|fade| fade.alpha(now).is_none())
        {
            let gone = self.theme_fade.take();
            self.keep_silent(gone);
        }
        self.curtain.take_if(|curtain| curtain.gone(now));
        self.idle_dim.take_if(|dim| dim.gone(now));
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
        let mut held = Vec::new();
        for window in &mut self.windows {
            window.motion.take_if(|motion| motion.done(now));
            // A client that never draws at the size asked shows as it is.
            window
                .until_drawn
                .take_if(|(_, since)| now.duration_since(*since) > UNTIL_DRAWN);
            // Asked no new size, or never drawing at it, it reshapes as it is.
            if window.reshape_from.is_some_and(|(_, since)| {
                window.drawn_as_asked() || now.duration_since(since) > UNTIL_DRAWN
            }) {
                held.push(window.id);
            }
            if window.reshape_from.is_none()
                && window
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
        for id in held {
            self.play_held_reshape(id);
        }
    }

    /// Plays the reshape a window was held for, from where it showed.
    pub fn play_held_reshape(&mut self, id: WindowId) {
        let Some((from, _)) = self
            .window_mut(id)
            .and_then(|window| window.reshape_from.take())
        else {
            return;
        };
        let motion = self.motion(Kind::Reshape, from, None);
        if let Some(window) = self.window_mut(id) {
            window.motion = motion;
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
    pub compositor: crate::compositor::ClientCompositor,
    /// The sandbox it connected from, through a security context.
    pub sandbox: Option<crate::control::Sandbox>,
    #[expect(dead_code, reason = "held for its drop, which counts the client out")]
    pub counted: Option<Counted>,
    /// The client is Xwayland, Meridian's own.
    pub xwayland: bool,
    pub serials: Serials,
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

fn status_byte(status: ExitStatus) -> u8 {
    let code = status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal));
    code.map_or(1, |code| u8::try_from(code & 0xff).unwrap_or(1))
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
        let seat = new_seat(&config.desktop.input)?;
        let (pictures, loaded) = channel::channel();
        handle
            .insert_source(loaded, |event, (), state: &mut State| {
                if let channel::Event::Msg((uri, picture)) = event
                    && state.shell.picture_uri.as_ref() == Some(&uri)
                {
                    state.shell.show_wallpaper(Some(uri), picture);
                }
            })
            .map_err(|error| anyhow::anyhow!("listening for wallpapers: {error}"))?;

        crate::selection::create_globals(&dh);
        crate::canvas::create_global(&dh);
        hdr::create_global(&dh);
        crate::color::management::create_global(&dh);
        crate::seat::cursor_shape::create_global(&dh);
        crate::seat::create_global(&dh);
        crate::seat::constraints::create_global(&dh);
        crate::seat::relative_pointer::create_global(&dh);
        crate::seat::timestamps::create_global(&dh);
        crate::seat::warp::create_global(&dh);
        text_input::create_globals(&dh);
        crate::seat::shortcuts_inhibit::create_global(&dh);
        crate::stream_workspaces::create_global(&dh);
        crate::toplevel_tag::create_global(&dh);
        crate::seat::gestures::create_global(&dh);
        crate::pacing::fifo::create_global(&dh);
        crate::alpha_modifier::create_global(&dh);
        crate::color::representation::create_global(&dh);
        crate::bell::create_global(&dh);
        crate::background_effect::create_global(&dh);
        crate::pacing::commit_timing::create_global(&dh);
        crate::content_type::create_global(&dh);
        crate::seat::tablet::create_global(&dh);
        crate::security::create_global(&dh);
        crate::activation::create_global(&dh);
        crate::foreign::create_globals(&dh);
        crate::lock::create_global(&dh);
        crate::layers::create_global(&dh);
        crate::compositor::create_globals(&dh);
        crate::xdg::create_globals(&dh);
        crate::outputs::create_global(&dh);
        crate::xwayland::shell::create_global(&dh);
        let pacing_log = || config.pacing_log.as_deref().and_then(FlipLog::open);
        let backend = match config.backend {
            BackendKind::Headless { .. } => {
                Backend::Headless(Box::new(Headless::new(pacing_log())?))
            }
            BackendKind::Nested { .. } => Backend::Nested(Box::new(Nested::new(&handle)?)),
            BackendKind::Tty => Backend::Tty(Box::new(Tty::new(&handle, &dh, pacing_log())?)),
        };
        crate::buffers::create_globals(&dh, backend.gpu(), backend.syncobj_device());
        let mut state = Self {
            backend,
            selections: crate::selection::Selections::default(),
            toplevels: Toplevels::new(&dh),
            dock: Dock::new(&dh),
            mobile_told: crate::mobile::Told::new(&dh),
            workspace_list: WorkspaceList::new(&dh),
            activation: crate::activation::Tokens::default(),
            exports: crate::foreign::Exports::default(),
            heads: Vec::new(),
            output_management: OutputManagement::new(&dh),
            power: PowerManagement::new(&dh),
            gamma: GammaControls::new(&dh),
            idle: Idle::new(&dh),
            eis: Eis::new(&dh),
            global_shortcuts: GlobalShortcuts::new(&dh),
            haptics: crate::haptics::Haptics::new(&dh),
            input_capture: InputCapture::new(&dh),
            hdr: Hdr::default(),
            color_followers: crate::color::management::Followers::default(),
            captures: Captures::new(&dh),
            shortcut_inhibitors: Vec::new(),
            frame_takers: Vec::new(),
            stream_session: None,
            pointer_held_told: false,
            tablets: Tablets::default(),
            closing_press: None,
            seat,
            display: dh,
            stopped: Cell::new(false),
            startup_status: Cell::new(0),
            loop_handle: handle.clone(),
            started: Instant::now(),
            clients: Arc::default(),
            last_frame: Instant::now(),
            next_frame: Some(Instant::now()),
            frame_asked: None,
            hidden_told: Instant::now(),
            timed: Vec::new(),
            timed_wake: None,
            unfinished: Vec::new(),
            pointer_drawn: Point::default(),
            trail: crate::trail::Trail::default(),
            pointer_told: Point::default(),
            fifo_surfaces: 0,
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
            toplevel_drags: Vec::new(),
            carried: None,
            socket_name,
            environment: config.environment.clone(),
            fonts: crate::fonts::Fonts::new(
                &handle,
                &crate::fonts::directories(&config.environment),
            )
            .map_err(|error| anyhow::anyhow!("listening for fonts read: {error}"))?,
            own_wallpaper: config.wallpaper.clone(),
            own_keyboard_layout: config.keyboard_layout.clone(),
            shortcuts: config.shortcuts,
            sets_depth: config.sets_depth,
            taken_keys: HashSet::new(),
            waking: crate::waking::Waking::default(),
            pictures_warm: false,
            super_tap: SuperTap::Up,
            shell_actions: ShellActions::new(&config.environment),
            power_key: None,
            power_held: None,
            control: None,
            session: None,
            sounds: config.sounds,
            x11: None,
            settings: None,
            style_replies: VecDeque::new(),
            out_of_sight: Vec::new(),
            waits: Waits::default(),
            subscribers: Vec::new(),
            told: crate::events::Told::default(),
            told_layout: None,
            layer_focus: None,
            touches: HashMap::new(),
            touchscreens: 0,
            rotation: crate::rotation::Rotation::default(),
            light: crate::light::Light::default(),
            proximity: crate::proximity::Proximity::default(),
            display_pens: HashSet::new(),
            finger_places: HashMap::new(),
            dark_taps: crate::dark_taps::DarkTaps::default(),
            pointer_away: false,
            pointer_home: None,
            touch_gesture: None,
            devices: Vec::new(),
            pen: Pen::default(),
            spawner: None,
            priority: config.cgroups.clone().map(|places| {
                let bus = session::bus_address(&config.environment, gio::BusType::Session);
                let system = session::bus_address(&config.environment, gio::BusType::System);
                Priority::start(places, bus, system)
            }),
            pictures,
            shm_reader: crate::shm::Reader::start(&handle),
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
        if config.power_key {
            state.power_key =
                crate::power_key::PowerKey::start(&state.loop_handle, system_bus.clone());
        }
        if config.realtime {
            let address = system_bus.clone();
            meridian_realtime::start(Arc::new(move || session::system_bus(address.as_deref())));
        }
        state.rotation.upright = config.phone_upright;
        // Otherwise only on a system bus of its own, as in tests.
        if (config.accelerometer || system_bus.is_some())
            && let Some(follower) = crate::rotation::watch(&state.loop_handle, system_bus.clone())
        {
            state.follow_accelerometer(follower);
        }
        if (config.accelerometer || system_bus.is_some())
            && let Some(follower) = crate::proximity::watch(&state.loop_handle, system_bus.clone())
        {
            state.follow_proximity(follower);
        }
        if (config.accelerometer || system_bus.is_some())
            && let Some(follower) = crate::light::watch(
                &state.loop_handle,
                system_bus,
                session::bus_address(&config.environment, gio::BusType::Session),
            )
        {
            state.follow_light(follower);
        }

        if state.backend.logs_pacing() {
            state.backend.gpu_mut().renderer.time_passes(true);
        }
        state.load_wallpaper();
        let (decoded, icons) = ping::make_ping()?;
        state
            .loop_handle
            .insert_source(icons, |(), (), state| {
                let started = Instant::now();
                let gpu = state.backend.gpu_mut();
                let (taken, painted) = gpu
                    .assets
                    .theme_icons
                    .take_up(&mut gpu.renderer, &mut gpu.assets.raster.borrow_mut());
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                state.backend.log_event(
                    "taken",
                    format_args!("icons={taken} painted={painted} ms={ms:.2}"),
                );
                state.show_canvases_drawn();
                state.queue_frame();
            })
            .map_err(|error| anyhow::anyhow!("watching icons decoded: {}", error.error))?;
        let assets = &state.backend.gpu_mut().assets;
        assets
            .theme_icons
            .wake_with(Arc::new(move || decoded.ping()));
        crate::frames::create_global(&state.display);
        crate::tearing::create_global(&state.display);
        crate::toplevel_drag::create_global(&state.display);
        crate::virtual_pointer::create_global(&state.display);
        crate::seat::virtual_keyboard::create_global(&state.display);
        match config.backend {
            BackendKind::Headless { outputs } | BackendKind::Nested { outputs } => {
                for _ in 0..outputs {
                    state.add_output(config.output_size, None, None)?;
                }
            }
            BackendKind::Tty => state.tty_scan(),
        }
        state.restore_layout();

        if config.settings != SettingsSource::Fixed {
            state.follow_settings(config.settings.clone())?;
        }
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
        state.watch_memory_pressure();
        if config.fade_in {
            state.draw_curtain();
        }
        // Under a curtain it is heard as that lifts.
        if state.sounds && state.shell.curtain.is_none() {
            drop(crate::sounds::play(&state.environment, "desktop-login"));
        }
        Ok(state)
    }

    fn settings_told(&mut self, told: SettingsTold) {
        match told {
            SettingsTold::Desktop(desktop) => self.apply_desktop(*desktop),
            SettingsTold::Style(response) => {
                if let Some(reply) = self.style_replies.pop_front() {
                    reply.send(*response);
                }
            }
        }
    }

    pub(crate) fn ask_style(&mut self, ask: crate::control::StyleAsk, reply: Reply) {
        let Some(settings) = &self.settings else {
            reply.send(crate::control::Response::error(
                "this session has no settings to change",
            ));
            return;
        };
        settings.ask_style(ask, true);
        self.style_replies.push_back(reply);
    }

    fn follow_settings(&mut self, source: SettingsSource) -> anyhow::Result<()> {
        let (sender, receiver) = channel::channel();
        self.loop_handle
            .insert_source(receiver, |event, (), state: &mut State| {
                if let channel::Event::Msg(told) = event {
                    state.settings_told(told);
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

    /// Draws the parts of icons marked as the accent's in the look's
    /// accent, Meridian's and those other apps draw alike.
    pub fn follow_accent(&mut self) {
        let accent = self.shell.desktop.look.accent;
        self.backend.gpu().assets.theme_icons.set_accent(accent);
        if let Some(session) = &mut self.session {
            session.follow_accent(accent);
        }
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
        self.load_wallpaper();
        self.follow_accent();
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
        if previous.auto_brightness != self.shell.desktop.auto_brightness {
            self.reconsider_light();
        }
        let strength = self.shell.desktop.vibration.strength;
        if previous.vibration.strength.to_bits() != strength.to_bits() {
            self.backend.set_motor_strength(strength);
        }
        if previous.window_rules != self.shell.desktop.window_rules {
            self.follow_window_rules(&previous.window_rules);
        }
        let behaviour = &self.shell.desktop.behaviour;
        let width =
            |border: Option<crate::settings::WindowBorder>| border.map(|border| border.width);
        if previous.behaviour.tile_gaps != behaviour.tile_gaps
            || previous.behaviour.edge_tiling != behaviour.edge_tiling
            || width(previous.look.border) != width(self.shell.desktop.look.border)
        {
            self.retile();
        }
        if previous.night_light != self.shell.desktop.night_light {
            self.follow_night_light();
        }
        if previous.behaviour.mobile_layout != self.shell.desktop.behaviour.mobile_layout {
            self.fade_relayout();
            self.set_handle_rooms();
            self.fit_all_to_layout();
            self.tell_mobile_output();
        } else if previous.behaviour.gesture_handle != self.shell.desktop.behaviour.gesture_handle {
            self.keep_handle_rooms();
            self.queue_frame();
        }
        if previous.behaviour.rotation_locked != self.shell.desktop.behaviour.rotation_locked {
            self.reconsider_rotation();
        }
        if previous.behaviour.handheld != self.shell.desktop.behaviour.handheld
            || previous.behaviour.double_tap_to_wake
                != self.shell.desktop.behaviour.double_tap_to_wake
        {
            self.reconsider_proximity();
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
        let asked = wanted != self.shell.picture_uri;
        self.shell.picture_uri.clone_from(&wanted);
        match wanted {
            Some(uri) if Some(&uri) != self.shell.wallpaper.uri.as_ref() => {
                if asked {
                    wallpaper::load(uri, self.pictures.clone());
                }
            }
            Some(uri) => {
                let picture = self.shell.wallpaper.picture.clone();
                self.shell.show_wallpaper(Some(uri), picture);
            }
            None => self.shell.show_wallpaper(None, None),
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
            // As a shell says of a command it cannot run.
            self.startup_status.set(127);
            self.stop();
            return;
        };
        let (ended, heard) = calloop::channel::channel::<Option<ExitStatus>>();
        let inserted = self.loop_handle.insert_source(heard, |event, (), state| {
            if let calloop::channel::Event::Msg(Some(status)) = event {
                state.startup_status.set(status_byte(status));
            }
            state.stop();
        });
        if inserted.is_err() {
            tracing::warn!("cannot follow {command}: quitting");
            self.stop();
            return;
        }
        std::thread::spawn(move || {
            let _ = ended.send(started.wait());
        });
    }

    pub(crate) fn startup_status(&self) -> u8 {
        self.startup_status.get()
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
        meridian_realtime::keep();
        // While every display is about to show a frame, the next waits for
        // one to say it has; the deadline after that is only there in case
        // none ever does.
        let due = self.next_frame.map(|due| {
            if self.backend.takes_frame(self.shell.performance.draws(now)) {
                due
            } else {
                self.frame_due(now).unwrap_or(now + self.refresh())
            }
        });
        let kept = [
            self.backend.kept_until(),
            self.shell.canvas_pictures_until(),
            self.timed_wake,
            self.shell.gauge_due,
        ];
        let deadline = [due, most.map(|most| now + most)]
            .into_iter()
            .chain(kept)
            .flatten()
            .min();
        // A frame's deadline is slept to in two steps, the last short enough
        // not to oversleep.
        let early = due
            .filter(|&due| deadline == Some(due))
            .and_then(|due| due.checked_sub(clock::WAKE_EARLY))
            .filter(|&early| early > now);
        event_loop
            .dispatch(
                early
                    .or(deadline)
                    .map(|wake| wake.saturating_duration_since(now)),
                self,
            )
            .context("running the event loop")?;
        self.waking.look();
        if self
            .shell
            .gauge_due
            .take_if(|due| *due <= Instant::now())
            .is_some()
        {
            self.queue_frame();
        }
        if self.shell.pointer != self.pointer_told {
            self.pointer_told = self.shell.pointer;
            let leads = self.cursor_leads();
            self.backend.pointer_moved(&self.shell, leads);
        }
        let now = Instant::now();
        if self.timed_wake.is_some_and(|at| at <= now) {
            self.timed_wake = None;
            self.queue_frame();
        }
        self.backend.let_go_of_kept(now);
        self.shell.let_go_of_canvas_pictures(now);
        // Woken early for the frame due, what came meanwhile is drawn in it.
        let woke_early = early.is_some_and(|early| now >= early);
        if !woke_early && deadline.is_none_or(|deadline| now < deadline) {
            self.queue_frame();
        }
        if self.next_frame.is_some_and(|due| due <= now)
            && self.backend.takes_frame(self.shell.performance.draws(now))
        {
            self.frame();
        }
        self.warm_pictures();
        self.flush();
        Ok(())
    }

    fn warm_pictures(&mut self) {
        if self.pictures_warm
            || self.session.is_none()
            || self.next_frame.is_some()
            || self.keeps_moving()
        {
            return;
        }
        self.pictures_warm = true;
        let renderer = &mut self.backend.gpu_mut().renderer;
        for output in &self.shell.outputs {
            if let Err(error) = crate::render::glass::warm(renderer, output) {
                tracing::warn!(
                    "the memory of glass across {} is not kept ahead: {error}",
                    output.name()
                );
            }
        }
    }

    pub(crate) fn capture_output(&mut self, output: &Output, capture: crate::backend::Capture) {
        if self.backend.capture(output, capture, &self.shell) {
            self.queue_frame();
        }
    }

    pub(crate) fn queue_frame(&mut self) {
        let now = Instant::now();
        let due = self
            .frame_due(now)
            .unwrap_or(self.last_frame + self.refresh());
        self.frame_at(due);
        self.frame_asked = Some(self.frame_asked.map_or(now, |asked| asked.min(now)));
    }

    fn frame_due(&self, now: Instant) -> Option<Instant> {
        let draws = self.shell.performance.draws(now);
        self.backend.frame_due(now, draws)
    }

    pub(crate) fn frame_at(&mut self, at: Instant) {
        self.next_frame = Some(self.next_frame.map_or(at, |due| due.min(at)));
        self.frame_asked = Some(self.frame_asked.map_or(at, |asked| asked.min(at)));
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

    fn take_while_still(&mut self) {
        if self.still() && self.take_unfinished() {
            self.backend.waits_on_clients();
        }
        self.pointer_drawn = self.shell.pointer;
    }

    pub(crate) fn cursor_leads(&self) -> bool {
        self.seat.pointer.pressed().is_empty()
            && matches!(self.seat.pointer.grab(), None | Some(PointerGrab::Menus))
            && self.shell.drag_icon.is_none()
            && !self.seat.touch.holds_window()
    }

    fn still(&self) -> bool {
        !self.shell.animating()
            && self.shell.pointer == self.pointer_drawn
            && !matches!(
                self.seat.pointer.grab(),
                Some(PointerGrab::Move(_) | PointerGrab::Resize(_))
            )
            && !self.seat.touch.holds_window()
            && self.backend.gpu().renderer.waits_on_dmabufs()
    }

    fn take_gpu_time(&mut self) -> Option<Duration> {
        let renderer = &mut self.backend.gpu_mut().renderer;
        let gpu = renderer.take_gpu_time();
        let passes = renderer.take_gpu_passes();
        if let Some(gpu) = gpu.filter(|gpu| !gpu.is_zero()) {
            self.backend.gpu_took(gpu);
            self.backend.log_event(
                "gpu",
                format_args!(
                    "took={:.3} shaders={} passes={}",
                    gpu.as_secs_f64() * 1000.0,
                    passes_by(&passes, |pass| Some(pass.what.to_owned())),
                    passes_by(&passes, |pass| (pass.what != meridian_vulkan::UPLOADS)
                        .then(|| format!("{}x{}", pass.size.0, pass.size.1)))
                ),
            );
        }
        gpu
    }

    #[expect(
        clippy::too_many_lines,
        reason = "a frame's steps, before and after drawing, one after another"
    )]
    pub(crate) fn frame(&mut self) {
        let asked = Asked {
            first: self.frame_asked.take(),
            due: self.next_frame.take(),
        };
        self.carry_window();
        self.repick();
        self.shell.find_covering();
        self.tell_covered_layers();
        let now = Instant::now();
        self.last_frame = now;
        let scale = self
            .shell
            .outputs
            .iter()
            .map(Output::current_scale)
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
        self.settle_layer_pull(now);
        self.turn_for_home();
        self.lift_curtain(now);
        let dark = self.shell.desktop.look.dark;
        let (gpu, clients) = (self.backend.gpu(), &self.clients);
        let windows = self.shell.windows.len();
        self.shell
            .performance
            .write(&self.shell.typesetter, now, dark, || Session {
                renderer: gpu.describe(),
                up: now.saturating_duration_since(self.started),
                windows,
                clients: clients.load(Ordering::Relaxed),
            });
        let timing = self.release_timed_updates(now);
        let pointer_moved = self.shell.pointer != self.pointer_drawn;
        self.take_while_still();
        if self.backend.showing() {
            self.tell_taken();
            self.flush();
        }
        let started = Instant::now();
        self.backend.gpu_mut().cleanup();
        let captured = self.captured_outputs();
        self.backend.captured(&captured);
        let pointing = Pointing {
            leads: self.cursor_leads(),
            moved: pointer_moved,
        };
        let resampled = self.resample_drag(now);
        let changed = self.backend.render(&mut self.shell, now, asked, pointing);
        self.put_back_drag(resampled);
        if let Err(error) = self.backend.gpu_mut().renderer.flush() {
            tracing::warn!("the GPU did not take the frame's work: {error}");
        }
        let ended = Instant::now();
        let gpu = self.take_gpu_time();
        self.shell.performance.gpu_finished(gpu);
        self.shell
            .performance
            .drawn(started, ended, !changed.is_empty());
        if let Some(held) = self.backend.take_held() {
            self.frame_at(held);
        }
        let slid = self.shell.workspaces.finish_slides(now);
        if slid {
            self.tidy_workspaces();
        }
        self.captures_changed();
        self.outputs_drawn(&changed);
        self.lock_drawn();
        self.tell_idle();
        let switcher = self.shell.overview.is_some();
        self.shell.finish_animations(now);
        if slid || (switcher && self.shell.overview.is_none()) {
            self.order_by_use();
        }
        self.settle_canvases(now);
        let showing = self.backend.showing();
        let live = showing && self.draw_live_pictures();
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
        let next = if showing {
            let hidden = self.tell_drawn(live, &taking);
            self.tell_x11_menus_drawn();
            let next = self.tell_hidden(&hidden);
            self.out_of_sight = hidden;
            next
        } else {
            self.tell_unseen()
        };
        if let Some(next) = next {
            self.frame_at(next);
        }
        self.tell_buffer_preferences();
        if self.release_due_updates(&taking) {
            self.queue_frame();
        }
        self.come_back_for_timed(timing);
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
        self.rest_still_pointer(now);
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
            let draws = state.shell.performance.draws(Instant::now());
            if state.backend.takes_frame(draws) && due {
                // Input and replies reach clients before the frame is drawn.
                state.flush();
                state.frame();
            }
        });
    }

    fn tell_taken(&mut self) {
        let draws = self.shell.performance.draws(Instant::now());
        let taking: Vec<Output> = self
            .shell
            .outputs
            .iter()
            .filter(|output| {
                !self.backend.awaits_frame_on(output) || self.backend.draws_ahead_on(output, draws)
            })
            .cloned()
            .collect();
        let times: Vec<(Output, Duration)> = taking
            .into_iter()
            .map(|output| {
                let time = self.callback_time(&output);
                (output, time)
            })
            .collect();
        let time_on = |output: &Output| {
            times
                .iter()
                .find(|(taking, _)| taking == output)
                .map(|&(_, time)| time)
        };
        let (told, _) = self.told_windows(false);
        for (window, home) in &told {
            if let Some(time) = home.as_ref().and_then(time_on) {
                window.send_frame(time);
            }
        }
        for (output, time) in &times {
            for surface in self.output_surfaces(output) {
                crate::scene::frame_done(&surface, *time);
            }
        }
        let time = times.first().map_or_else(clock::now, |&(_, time)| time);
        for surface in self.pointer_surfaces() {
            crate::scene::frame_done(surface, time);
        }
    }

    fn told_windows(&self, live: bool) -> (Vec<(&Window, Option<Output>)>, Vec<WindowId>) {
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
                self.shell.shows(window) && !self.shell.covered(window) && self.on_lit(window)
                    || pictured && window.shown()
                    || self.captured(window.id)
            });
        let hidden = hidden.iter().map(|window| window.id).collect();
        let first = self.shell.outputs.first();
        let told = told
            .into_iter()
            .map(|window| (window, self.home_of(window).or_else(|| first.cloned())))
            .collect();
        (told, hidden)
    }

    fn on_lit(&self, window: &Window) -> bool {
        let frame = window.frame();
        self.shell.unlit.is_empty()
            || self
                .shell
                .outputs
                .iter()
                .any(|output| self.lit(output) && frame.overlaps(output_area(output)))
    }

    fn output_surfaces(&self, output: &Output) -> Vec<WlSurface> {
        let mut surfaces = Vec::new();
        for layer in map_of(output).layers() {
            surfaces.push(layer.wl_surface().clone());
            surfaces.extend(
                crate::xdg::popups_of(layer.wl_surface())
                    .into_iter()
                    .map(|(popup, _)| popup.wl_surface().clone()),
            );
        }
        surfaces.extend(
            self.shell
                .locked
                .as_ref()
                .and_then(|locked| locked.surface_on(output))
                .cloned(),
        );
        surfaces
    }

    fn pointer_surfaces(&self) -> impl Iterator<Item = &WlSurface> {
        let icon = self.shell.drag_icon.as_ref().map(|icon| &icon.surface);
        let cursor = match &self.shell.cursor.status {
            crate::cursor::CursorImage::Surface(surface) => Some(surface),
            _ => None,
        };
        let method = self
            .shell
            .text_input
            .popups()
            .iter()
            .map(|popup| &popup.surface);
        icon.into_iter().chain(cursor).chain(method)
    }

    fn tell_drawn(&mut self, live: bool, taking: &[Output]) -> Vec<WindowId> {
        if live {
            let time = clock::now();
            for window in self
                .shell
                .windows
                .iter()
                .filter(|window| window.mapped && window.minimized)
            {
                window.send_frame(time);
            }
        }
        let (told, hidden) = self.told_windows(live);
        let mut feedbacks = Vec::new();
        // Commits since a frame still waiting to be shown go with the next
        // one drawn there.
        for output in self
            .shell
            .outputs
            .iter()
            .filter(|output| taking.contains(output))
        {
            let mut feedback = Presented::new(output);
            if let Some(window) = self.shell.refresh_follows(output) {
                feedback.paced_by(window.wl_surface());
            }
            for (window, _) in told
                .iter()
                .filter(|(_, home)| home.as_ref() == Some(output))
            {
                window.take_presentation_feedback(&mut feedback);
            }
            for surface in self.output_surfaces(output) {
                feedback.take(&surface);
            }
            for surface in self.pointer_surfaces() {
                feedback.take(surface);
            }
            feedbacks.push((output.clone(), feedback));
        }
        for (output, feedback) in feedbacks {
            if let Some(feedback) = self.backend.hold_feedback(&output, feedback) {
                self.present_unchanged(&output, feedback);
            }
        }
        hidden
    }

    fn present_unchanged(&self, output: &Output, feedback: Presented) {
        let now = Instant::now();
        let clock = clock::now();
        let (time, refresh, sequence) = match self.backend.next_refresh(output, now) {
            Some((at, refresh, sequence)) => {
                (clock + at.saturating_duration_since(now), refresh, sequence)
            }
            None => (
                clock,
                Refresh::Fixed(refresh_period(output).unwrap_or(FRAME)),
                0,
            ),
        };
        feedback.presented(time, refresh, sequence, Shown::empty());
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
                window.prefer_buffers(feedback);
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
        let socket =
            ListeningSocket::bind_auto("wayland", 1..33).context("opening a Wayland socket")?;
        let name = socket
            .socket_name()
            .context("the Wayland socket's name")?
            .to_os_string();
        handle
            .insert_source(
                Generic::new(socket, Interest::READ, Mode::Level),
                |_, socket, state| {
                    loop {
                        match socket.accept() {
                            Ok(Some(stream)) => state.add_client(stream),
                            Ok(None) => break,
                            // Left waiting, to be taken once it can.
                            Err(error) => {
                                tracing::warn!("a client cannot connect: {error}");
                                break;
                            }
                        }
                    }
                    Ok(PostAction::Continue)
                },
            )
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

fn new_seat(input: &Input) -> anyhow::Result<Seat> {
    let (delay, rate) = (input.repeat.delay_ms, input.repeat.rate);
    Seat::new(crate::keyboard::xkb_config(&input.layout), rate, delay).or_else(|error| {
        tracing::warn!(layout = ?input.layout, "no keymap for the layouts set: {error}");
        Seat::new(XkbConfig::default(), rate, delay).context("loading the keymap")
    })
}

fn passes_by(
    passes: &[(meridian_vulkan::Pass, Duration)],
    key: impl Fn(&meridian_vulkan::Pass) -> Option<String>,
) -> String {
    let mut sums: Vec<(String, Duration, usize)> = Vec::new();
    for (pass, took) in passes {
        let Some(key) = key(pass) else {
            continue;
        };
        match sums.iter_mut().find(|(seen, ..)| *seen == key) {
            Some((_, total, count)) => {
                *total += *took;
                *count += 1;
            }
            None => sums.push((key, *took, 1)),
        }
    }
    sums.sort_by_key(|&(_, took, _)| std::cmp::Reverse(took));
    sums.iter()
        .map(|(key, took, count)| format!("{key}:{:.2}/{count}", took.as_secs_f64() * 1000.0))
        .collect::<Vec<_>>()
        .join(",")
}
