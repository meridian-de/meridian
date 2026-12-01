//! The client's hands: while the window has the shortcuts to itself, what they do
//! goes to the PC, on a thread of its own, as decoding keeps the main one busy.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Write as _},
    net::{SocketAddr, UdpSocket},
    os::fd::{AsFd as _, OwnedFd},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, eventfd, poll},
    fs::{MemfdFlags, memfd_create},
    io::Errno,
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::WaylandError,
    delegate_noop,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_compositor::WlCompositor,
        wl_keyboard::{self, KeyState, WlKeyboard},
        wl_pointer::{self, Axis, ButtonState, WlPointer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, Capability, WlSeat},
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
        wl_touch::{self, WlTouch},
    },
};
use wayland_protocols::wp::{
    cursor_shape::v1::client::{
        wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
        wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    },
    keyboard_shortcuts_inhibit::zv1::client::{
        zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
        zwp_keyboard_shortcuts_inhibitor_v1::{self, ZwpKeyboardShortcutsInhibitorV1},
    },
    pointer_constraints::zv1::client::{
        zwp_locked_pointer_v1::ZwpLockedPointerV1,
        zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
    },
    relative_pointer::zv1::client::{
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

use crate::{
    net::{
        input::{Input, Sending},
        look::Look,
        secure::Channel,
        wire,
    },
    serve::clock_us,
    window::Extent,
};

const KEY_LEFTMETA: u32 = 125;
const KEY_RIGHTMETA: u32 = 126;

/// How input gets to the PC, shared with the thread listening to it. It
/// follows the connection as it is made again after one is lost.
#[derive(Clone)]
pub struct Link {
    pub socket: Arc<UdpSocket>,
    way: Arc<Mutex<Way>>,
    pub sending: Arc<Mutex<Sending>>,
    nudge: Arc<OwnedFd>,
}

/// Where the PC is and the channel to it, for one connection.
#[derive(Clone)]
pub struct Way {
    pub pc: SocketAddr,
    pub channel: Arc<Channel>,
}

impl Link {
    /// # Errors
    /// When there is no eventfd to wake the listening thread with.
    pub fn new(socket: Arc<UdpSocket>, way: Way) -> io::Result<Self> {
        Ok(Self {
            socket,
            way: Arc::new(Mutex::new(way)),
            sending: Arc::new(Mutex::new(Sending::default())),
            nudge: Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?),
        })
    }

    /// Wakes the thread listening to the PC.
    pub fn nudge(&self) {
        let _ = rustix::io::write(&*self.nudge, &1_u64.to_ne_bytes());
    }

    /// What wakes the thread listening to the PC, once read from.
    pub fn nudged(&self) -> &OwnedFd {
        &self.nudge
    }

    /// Whether any input sent is not known to have been heard.
    pub fn has_unheard(&self) -> bool {
        self.sending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .has_unheard()
    }

    /// The connection as it is now.
    pub fn way(&self) -> Way {
        self.way
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Goes over a connection made again, the input on it counted afresh.
    pub fn renew(&self, way: Way) {
        *self.way.lock().unwrap_or_else(PoisonError::into_inner) = way;
        *self.sending.lock().unwrap_or_else(PoisonError::into_inner) = Sending::default();
    }

    /// Says what the PC has not heard of yet, if anything.
    pub fn say_unheard(&self) {
        let plain = self
            .sending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .datagram(clock_us());
        if let Some(plain) = plain {
            self.say(&plain);
            // Until it is heard, it is said again from there.
            self.nudge();
        }
    }

    /// Says something to the PC that it can do without.
    pub fn say(&self, plain: &[u8]) {
        let way = self.way();
        let mut out = vec![wire::SEALED];
        if let Err(error) = way.channel.seal(plain, &mut out) {
            tracing::warn!("cannot seal what the PC is told: {error}");
            return;
        }
        if let Err(error) = self.socket.send_to(&out, way.pc) {
            tracing::debug!("cannot say it to the PC: {error}");
        }
    }
}

/// What the PC said about its pointer.
pub enum FromPc {
    /// The PC's display is this large now.
    Display(u32, u32),
    Look(u64, Look),
    Show(u64),
    Hide,
    Held(bool),
}

impl std::fmt::Debug for FromPc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Display(width, height) => write!(f, "display {width}x{height}"),
            Self::Look(id, look) => write!(f, "{id:x}: {}x{}", look.width, look.height),
            Self::Show(id) => write!(f, "shown as {id:x}"),
            Self::Hide => f.write_str("hidden"),
            Self::Held(held) => write!(f, "held {held}"),
        }
    }
}

/// Sends events from the PC to the hands thread.
pub struct PeerEvents {
    sent: Sender<FromPc>,
    wake: OwnedFd,
}

impl PeerEvents {
    pub fn tell(&self, said: FromPc) {
        if self.sent.send(said).is_ok() {
            let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
        }
    }
}

struct Drawn {
    buffer: WlBuffer,
    size: (u16, u16),
    hotspot: (u16, u16),
}

struct Hands {
    link: Link,
    surface: WlSurface,
    extent: Arc<Extent>,
    display: (u32, u32),
    relative: Option<ZwpRelativePointerManagerV1>,
    constraints: Option<ZwpPointerConstraintsV1>,
    cursor_shape: Option<WpCursorShapeManagerV1>,
    cursor_shape_device: Option<WpCursorShapeDeviceV1>,
    shm: WlShm,
    cursor: WlSurface,
    cursor_view: WpViewport,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    touch: Option<WlTouch>,
    locked: Option<ZwpLockedPointerV1>,
    held: bool,
    taken: bool,
    taken_shared: Arc<AtomicBool>,
    keys: HashSet<u32>,
    buttons: HashSet<u32>,
    fingers: HashSet<i32>,
    super_waiting: Option<u32>,
    pointer_at: Option<(f64, f64)>,
    entered: Option<u32>,
    looks: HashMap<u64, Drawn>,
    showing: Option<u64>,
    scrolled: (f64, f64),
    stepped: (i32, i32),
    stopped: (bool, bool),
    changed: bool,
}

impl Hands {
    fn push(&mut self, input: Input) {
        tracing::debug!(?input, "input for the PC");
        self.link
            .sending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(input);
        self.changed = true;
    }

    fn part_of_display(&self, x: f64, y: f64) -> (f32, f32) {
        let (width, height) = self.extent.get();
        (
            (x / f64::from(width.max(1))).clamp(0.0, 1.0) as f32,
            (y / f64::from(height.max(1))).clamp(0.0, 1.0) as f32,
        )
    }

    fn press_key(&mut self, code: u32) {
        self.keys.insert(code);
        self.push(Input::Key {
            code,
            pressed: true,
        });
    }

    fn key(&mut self, code: u32, pressed: bool) {
        if pressed {
            if !self.taken {
                return;
            }
            if let Some(waiting) = self.super_waiting.take() {
                self.press_key(waiting);
            }
            if code == KEY_LEFTMETA || code == KEY_RIGHTMETA {
                self.super_waiting = Some(code);
            } else {
                self.press_key(code);
            }
        } else if self.super_waiting == Some(code) {
            self.super_waiting = None;
            self.press_key(code);
            self.keys.remove(&code);
            self.push(Input::Key {
                code,
                pressed: false,
            });
        } else if self.keys.remove(&code) {
            self.push(Input::Key {
                code,
                pressed: false,
            });
        }
    }

    fn button(&mut self, code: u32, pressed: bool) {
        if pressed {
            if self.taken {
                self.buttons.insert(code);
                self.push(Input::Button { code, pressed });
            }
        } else if self.buttons.remove(&code) {
            self.push(Input::Button { code, pressed });
        }
    }

    fn pointer_moved(&mut self, x: f64, y: f64) {
        self.pointer_at = Some((x, y));
        if self.taken && !self.held {
            self.push_pointer_place();
        }
    }

    fn push_pointer_place(&mut self) {
        if let Some((x, y)) = self.pointer_at {
            let (x, y) = self.part_of_display(x, y);
            self.push(Input::PointerTo { x, y });
        }
    }

    fn scroll_frame_done(&mut self) {
        let by = std::mem::take(&mut self.scrolled);
        let steps = std::mem::take(&mut self.stepped);
        let ended = std::mem::take(&mut self.stopped);
        if !self.taken {
            return;
        }
        if steps != (0, 0) {
            self.push(Input::ScrollSteps {
                x: steps.0,
                y: steps.1,
            });
        } else if by != (0.0, 0.0) {
            self.push(Input::Scroll {
                x: by.0 as f32,
                y: by.1 as f32,
            });
        }
        if ended != (false, false) {
            self.push(Input::ScrollStop {
                x: ended.0,
                y: ended.1,
            });
        }
    }

    fn let_go(&mut self) {
        self.super_waiting = None;
        if self.keys.is_empty() && self.buttons.is_empty() && self.fingers.is_empty() {
            return;
        }
        self.keys.clear();
        self.buttons.clear();
        self.fingers.clear();
        self.push(Input::LetGo);
    }

    fn take(&mut self) {
        self.taken = true;
        self.taken_shared.store(true, Ordering::Relaxed);
        self.push_pointer_place();
        self.show_look();
    }

    fn give_back(&mut self) {
        self.taken = false;
        self.taken_shared.store(false, Ordering::Relaxed);
        self.let_go();
        // For the gamepads, whose presses nothing here keeps count of.
        self.push(Input::LetGo);
        self.show_look();
    }

    fn drawn_scale(&self) -> (f64, f64) {
        let (width, height) = self.extent.get();
        (
            f64::from(width) / f64::from(self.display.0.max(1)),
            f64::from(height) / f64::from(self.display.1.max(1)),
        )
    }

    fn show_look(&self) {
        let (Some(pointer), Some(serial)) = (&self.pointer, self.entered) else {
            return;
        };
        if !self.taken {
            if let Some(shape) = &self.cursor_shape_device {
                shape.set_shape(serial, Shape::Default);
            }
            return;
        }
        let look = self.showing.and_then(|id| self.looks.get(&id));
        let Some(look) = look.filter(|_| !self.held) else {
            pointer.set_cursor(serial, None, 0, 0);
            return;
        };
        let (across, down) = self.drawn_scale();
        let scaled = |pixels: u16, scale: f64| (f64::from(pixels) * scale).round() as i32;
        self.cursor.attach(Some(&look.buffer), 0, 0);
        self.cursor_view.set_destination(
            scaled(look.size.0, across).max(1),
            scaled(look.size.1, down).max(1),
        );
        self.cursor.damage_buffer(0, 0, i32::MAX, i32::MAX);
        self.cursor.commit();
        pointer.set_cursor(
            serial,
            Some(&self.cursor),
            scaled(look.hotspot.0, across),
            scaled(look.hotspot.1, down),
        );
    }

    fn hold(&mut self, held: bool, handle: &QueueHandle<Self>) {
        self.held = held;
        if held {
            if self.locked.is_none()
                && let (Some(constraints), Some(pointer)) = (&self.constraints, &self.pointer)
            {
                self.locked = Some(constraints.lock_pointer(
                    &self.surface,
                    pointer,
                    None,
                    Lifetime::Persistent,
                    handle,
                    (),
                ));
            }
        } else {
            if let Some(locked) = self.locked.take() {
                locked.destroy();
            }
            if self.taken {
                self.push_pointer_place();
            }
        }
        self.show_look();
    }

    fn keep_look(&mut self, id: u64, look: &Look, handle: &QueueHandle<Self>) -> io::Result<()> {
        let fd = memfd_create("pointer look", MemfdFlags::CLOEXEC)?;
        let mut file = File::from(fd);
        file.write_all(&look.pixels)?;
        let (width, height) = (i32::from(look.width), i32::from(look.height));
        let pool = self
            .shm
            .create_pool(file.as_fd(), width * height * 4, handle, ());
        let buffer = pool.create_buffer(0, width, height, width * 4, Format::Argb8888, handle, ());
        pool.destroy();
        let drawn = Drawn {
            buffer,
            size: (look.width, look.height),
            hotspot: look.hotspot,
        };
        if let Some(old) = self.looks.insert(id, drawn) {
            old.buffer.destroy();
        }
        Ok(())
    }

    fn follow_pc(&mut self, said: FromPc, handle: &QueueHandle<Self>) {
        tracing::debug!("the PC's pointer: {said:?}");
        match said {
            FromPc::Display(width, height) => {
                self.display = (width, height);
                self.show_look();
            }
            FromPc::Look(id, look) => {
                if let Err(error) = self.keep_look(id, &look, handle) {
                    tracing::warn!("cannot keep the look of the PC's pointer: {error}");
                }
            }
            FromPc::Show(id) => {
                self.showing = Some(id);
                self.show_look();
            }
            FromPc::Hide => {
                self.showing = None;
                self.show_look();
            }
            FromPc::Held(held) => self.hold(held, handle),
        }
    }
}

fn bound<I>(globals: &GlobalList, handle: &QueueHandle<Hands>, most: u32) -> Option<I>
where
    I: Proxy + 'static,
    Hands: Dispatch<I, ()>,
{
    globals.bind(handle, 1..=most, ()).ok()
}

/// Starts following the hands over `surface`, a window on `connection` showing a
/// display of `display` pixels. What is not to be had here simply does not reach
/// the PC.
///
/// # Errors
/// When the compositor lacks what a client of it cannot do without.
pub fn start(
    connection: &Connection,
    surface: WlSurface,
    extent: Arc<Extent>,
    display: (u32, u32),
    link: Link,
    taken_shared: Arc<AtomicBool>,
) -> Result<PeerEvents, io::Error> {
    let failed = |what: String| io::Error::other(what);
    let (globals, queue) = registry_queue_init::<Hands>(connection)
        .map_err(|error| failed(format!("no globals for the hands: {error}")))?;
    let handle = queue.handle();
    let compositor: WlCompositor = globals
        .bind(&handle, 4..=6, ())
        .map_err(|_| failed("the compositor lacks wl_compositor".to_owned()))?;
    let viewporter: WpViewporter = bound(&globals, &handle, 1)
        .ok_or_else(|| failed("the compositor lacks wp_viewporter".to_owned()))?;
    let shm: WlShm = bound(&globals, &handle, 1)
        .ok_or_else(|| failed("the compositor lacks wl_shm".to_owned()))?;
    let seat: WlSeat = globals
        .bind(&handle, 5..=9, ())
        .map_err(|_| failed("the compositor lacks wl_seat".to_owned()))?;
    let inhibiting: Option<ZwpKeyboardShortcutsInhibitManagerV1> = bound(&globals, &handle, 1);
    let inhibitor = inhibiting
        .as_ref()
        .map(|manager| manager.inhibit_shortcuts(&surface, &seat, &handle, ()));
    taken_shared.store(inhibitor.is_none(), Ordering::Relaxed);
    let cursor = compositor.create_surface(&handle, ());
    let cursor_view = viewporter.get_viewport(&cursor, &handle, ());
    let mut hands = Hands {
        link,
        surface,
        extent,
        display,
        relative: bound(&globals, &handle, 1),
        constraints: bound(&globals, &handle, 1),
        cursor_shape: bound(&globals, &handle, 1),
        cursor_shape_device: None,
        shm,
        cursor,
        cursor_view,
        keyboard: None,
        pointer: None,
        touch: None,
        locked: None,
        held: false,
        // Without a way to ask, they go to the PC for as long as there is focus.
        taken: inhibitor.is_none(),
        taken_shared,
        keys: HashSet::new(),
        buttons: HashSet::new(),
        fingers: HashSet::new(),
        super_waiting: None,
        pointer_at: None,
        entered: None,
        looks: HashMap::new(),
        showing: None,
        scrolled: (0.0, 0.0),
        stepped: (0, 0),
        stopped: (false, false),
        changed: false,
    };
    let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
    let (to_hands, from_pc) = mpsc::channel();
    let peer_events = PeerEvents {
        sent: to_hands,
        wake: wake.try_clone()?,
    };
    let connection = connection.clone();
    thread::Builder::new()
        .name("hands".to_owned())
        .spawn(move || {
            // Kept for as long as the window has what they asked for.
            let _kept = (inhibiting, inhibitor, seat);
            let tid = rustix::thread::gettid().as_raw_nonzero().get();
            meridian_realtime::join(tid);
            if run(&connection, queue, &mut hands, &from_pc, &wake).is_err() {
                tracing::warn!("lost the compositor following the hands");
            }
            meridian_realtime::leave(tid);
        })?;
    Ok(peer_events)
}

fn run(
    connection: &Connection,
    mut queue: EventQueue<Hands>,
    hands: &mut Hands,
    heard: &Receiver<FromPc>,
    wake: &OwnedFd,
) -> Result<(), WaylandError> {
    let handle = queue.handle();
    let lost = || WaylandError::Io(io::Error::from(io::ErrorKind::BrokenPipe));
    loop {
        for said in heard.try_iter() {
            hands.follow_pc(said, &handle);
        }
        if std::mem::take(&mut hands.changed) {
            hands.link.say_unheard();
        }
        connection.flush()?;
        let Some(guard) = queue.prepare_read() else {
            queue.dispatch_pending(hands).map_err(|_| lost())?;
            continue;
        };
        // The window's thread reads this connection too, and may have read what
        // is for here since the last look. With the guard held it can read no
        // more, so nothing waits in the queue through the poll.
        if queue.dispatch_pending(hands).map_err(|_| lost())? > 0 {
            continue;
        }
        let compositor = guard.connection_fd();
        let mut fds = [
            PollFd::new(&compositor, PollFlags::IN),
            PollFd::new(wake, PollFlags::IN),
        ];
        loop {
            match poll(&mut fds, None) {
                Ok(_) => break,
                Err(Errno::INTR) => {}
                Err(error) => return Err(WaylandError::Io(error.into())),
            }
        }
        if !fds[1].revents().is_empty() {
            let mut drained = [0; 8];
            let _ = rustix::io::read(wake, &mut drained);
        }
        if !fds[0].revents().is_empty() {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
        queue.dispatch_pending(hands).map_err(|_| lost())?;
    }
}

impl Dispatch<WlSeat, ()> for Hands {
    fn event(
        hands: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        if capabilities.contains(Capability::Keyboard) && hands.keyboard.is_none() {
            hands.keyboard = Some(seat.get_keyboard(handle, ()));
        }
        if capabilities.contains(Capability::Touch) && hands.touch.is_none() {
            hands.touch = Some(seat.get_touch(handle, ()));
        }
        if capabilities.contains(Capability::Pointer) && hands.pointer.is_none() {
            let pointer = seat.get_pointer(handle, ());
            if let Some(relative) = &hands.relative {
                relative.get_relative_pointer(&pointer, handle, ());
            }
            hands.cursor_shape_device = hands
                .cursor_shape
                .as_ref()
                .map(|manager| manager.get_pointer(&pointer, handle, ()));
            hands.pointer = Some(pointer);
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Hands {
    fn event(
        hands: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(state),
                ..
            } => hands.key(key, state == KeyState::Pressed),
            wl_keyboard::Event::Leave { .. } => hands.let_go(),
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for Hands {
    fn event(
        hands: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface_x,
                surface_y,
                ..
            } => {
                hands.entered = Some(serial);
                hands.show_look();
                hands.pointer_moved(surface_x, surface_y);
            }
            wl_pointer::Event::Leave { .. } => hands.entered = None,
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => hands.pointer_moved(surface_x, surface_y),
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(state),
                ..
            } => hands.button(button, state == ButtonState::Pressed),
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => match axis {
                Axis::HorizontalScroll => hands.scrolled.0 += value,
                _ => hands.scrolled.1 += value,
            },
            wl_pointer::Event::AxisValue120 {
                axis: WEnum::Value(axis),
                value120,
            } => match axis {
                Axis::HorizontalScroll => hands.stepped.0 += value120,
                _ => hands.stepped.1 += value120,
            },
            wl_pointer::Event::AxisDiscrete {
                axis: WEnum::Value(axis),
                discrete,
            } => match axis {
                Axis::HorizontalScroll => hands.stepped.0 += discrete * 120,
                _ => hands.stepped.1 += discrete * 120,
            },
            wl_pointer::Event::AxisStop {
                axis: WEnum::Value(axis),
                ..
            } => match axis {
                Axis::HorizontalScroll => hands.stopped.0 = true,
                _ => hands.stopped.1 = true,
            },
            wl_pointer::Event::Frame => hands.scroll_frame_done(),
            _ => {}
        }
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for Hands {
    fn event(
        hands: &mut Self,
        _: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion {
            dx_unaccel,
            dy_unaccel,
            ..
        } = event
            && hands.held
            && hands.taken
        {
            hands.push(Input::PointerBy {
                x: dx_unaccel as f32,
                y: dy_unaccel as f32,
            });
        }
    }
}

impl Dispatch<WlTouch, ()> for Hands {
    fn event(
        hands: &mut Self,
        _: &WlTouch,
        event: wl_touch::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down { id, x, y, .. } => {
                if hands.taken {
                    hands.fingers.insert(id);
                    let (x, y) = hands.part_of_display(x, y);
                    hands.push(Input::TouchDown {
                        finger: id.cast_unsigned(),
                        x,
                        y,
                    });
                }
            }
            wl_touch::Event::Motion { id, x, y, .. } => {
                if hands.fingers.contains(&id) {
                    let (x, y) = hands.part_of_display(x, y);
                    hands.push(Input::TouchMove {
                        finger: id.cast_unsigned(),
                        x,
                        y,
                    });
                }
            }
            wl_touch::Event::Up { id, .. } => {
                if hands.fingers.remove(&id) {
                    hands.push(Input::TouchUp {
                        finger: id.cast_unsigned(),
                    });
                }
            }
            wl_touch::Event::Cancel => {
                let fingers: Vec<i32> = hands.fingers.drain().collect();
                for finger in fingers {
                    hands.push(Input::TouchUp {
                        finger: finger.cast_unsigned(),
                    });
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpKeyboardShortcutsInhibitorV1, ()> for Hands {
    fn event(
        hands: &mut Self,
        _: &ZwpKeyboardShortcutsInhibitorV1,
        event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => hands.take(),
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => hands.give_back(),
            _ => {}
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Hands {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, ()> for Hands {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        _: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Hands: ignore WlCompositor);
delegate_noop!(Hands: ignore WlSurface);
delegate_noop!(Hands: ignore WlShm);
delegate_noop!(Hands: ignore WlShmPool);
delegate_noop!(Hands: ignore WpViewporter);
delegate_noop!(Hands: ignore WpViewport);
delegate_noop!(Hands: ignore ZwpKeyboardShortcutsInhibitManagerV1);
delegate_noop!(Hands: ignore ZwpPointerConstraintsV1);
delegate_noop!(Hands: ignore ZwpLockedPointerV1);
delegate_noop!(Hands: ignore ZwpRelativePointerManagerV1);
delegate_noop!(Hands: ignore WpCursorShapeManagerV1);
delegate_noop!(Hands: ignore WpCursorShapeDeviceV1);
