//! Outputs that are windows of another compositor, the host: drawn on the
//! GPU into buffers the host is handed, with the input it sends them.

use std::{collections::HashMap, fs::OpenOptions, io, os::fd::OwnedFd, time::Instant};

use anyhow::{Context, anyhow};
use meridian_vulkan::Texture;
use smithay::{
    backend::{
        allocator::{
            Buffer, Format, Fourcc, Modifier, Slot, Swapchain,
            dmabuf::{AsDmabuf, Dmabuf},
            gbm::{GbmAllocator, GbmBuffer, GbmBufferFlags, GbmDevice},
        },
        drm::DrmDeviceFd,
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::{Interest, LoopHandle, Mode as Trigger, PostAction, generic::Generic},
    utils::{DeviceFd, Logical, Physical, Point, Size, Transform},
};
use tracing::{info, warn};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::WaylandError,
    delegate_noop,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_keyboard::{self, WlKeyboard},
        wl_pointer::{self, WlPointer},
        wl_registry::WlRegistry,
        wl_seat::{self, WlSeat},
        wl_surface::WlSurface,
        wl_touch::{self, WlTouch},
    },
};
use wayland_protocols::{
    wp::linux_dmabuf::zv1::client::{
        zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
        zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
    },
    xdg::{
        decoration::zv1::client::{
            zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
            zxdg_toplevel_decoration_v1::{self, ZxdgToplevelDecorationV1},
        },
        shell::client::{
            xdg_surface::{self, XdgSurface},
            xdg_toplevel::{self, XdgToplevel},
            xdg_wm_base::{self, XdgWmBase},
        },
    },
};

use super::{
    Backend,
    gpu::{Capture, Gpu},
};
use crate::seat::events::{
    Axis, AxisFrame, AxisRelativeDirection, AxisSource, ButtonState, InputTime, KeyState,
};
use crate::seat::keyboard::Keycode;
use crate::{
    keyboard::KeyOrigin,
    outputs::{Change, Setting},
    render::{OutputElement, glass::Panes, target::Target},
    scene::{self, Tracker},
    shell::output_area,
    state::{Shell, State},
};

const DEFAULT_SIZE: (i32, i32) = (1280, 720);
const REFRESH_MILLIHERTZ: i32 = 60_000;

const COLOR_FORMATS: [Fourcc; 2] = [Fourcc::Argb8888, Fourcc::Xrgb8888];

pub struct Nested {
    pub gpu: Gpu,
    connection: Connection,
    queue: EventQueue<Host>,
    host: Host,
    allocator: GbmAllocator<DrmDeviceFd>,
    format: Fourcc,
    modifiers: Vec<Modifier>,
    screens: Vec<Screen>,
    made: u32,
}

struct Screen {
    id: u32,
    output: Output,
    surface: WlSurface,
    xdg_surface: XdgSurface,
    toplevel: XdgToplevel,
    decoration: Option<ZxdgToplevelDecorationV1>,
    swapchain: Swapchain<GbmAllocator<DrmDeviceFd>>,
    damage: Tracker<Texture>,
    held: Vec<Slot<GbmBuffer>>,
    /// The host has said how the window is to be, so it may be drawn.
    configured: bool,
    queued: bool,
    captures: Vec<Capture>,
    panes: Panes,
}

struct Host {
    queue: QueueHandle<Self>,
    compositor: WlCompositor,
    wm_base: XdgWmBase,
    dmabuf: ZwpLinuxDmabufV1,
    decorations: Option<ZxdgDecorationManagerV1>,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    touch: Option<WlTouch>,
    formats: Vec<(u32, u64)>,
    sizes: HashMap<u32, Size<i32, Physical>>,
    pointed: Option<u32>,
    fingers: HashMap<i32, u32>,
    keys: Vec<u32>,
    scroll: Option<AxisFrame>,
    said: Vec<Said>,
}

enum Said {
    Configured {
        window: u32,
        size: Option<Size<i32, Physical>>,
    },
    Closed(u32),
    Shown(u32),
    Released(WlBuffer),
    Touchscreen(bool),
    Pointer {
        window: u32,
        at: Point<f64, Physical>,
        time: InputTime,
    },
    Button {
        button: u32,
        state: ButtonState,
        time: InputTime,
    },
    Scroll(AxisFrame),
    Key {
        key: u32,
        state: KeyState,
        time: InputTime,
    },
    TouchDown {
        window: u32,
        finger: u32,
        at: Point<f64, Physical>,
        time: InputTime,
    },
    TouchMotion {
        window: u32,
        finger: u32,
        at: Point<f64, Physical>,
        time: InputTime,
    },
    TouchUp {
        finger: u32,
        time: InputTime,
    },
    TouchCancel(Vec<u32>),
    TouchFrame,
}

impl Nested {
    /// Connects to the host compositor and draws with the first GPU, the
    /// host's events handled on `handle`.
    pub fn new(handle: &LoopHandle<'static, State>) -> anyhow::Result<Self> {
        let connection = Connection::connect_to_env().context("connecting to the host")?;
        let (globals, mut queue) =
            registry_queue_init::<Host>(&connection).context("listing the host's globals")?;
        let mut host = Host::bind(&globals, &queue.handle())?;
        queue
            .roundtrip(&mut host)
            .context("asking the host which buffers it takes")?;

        let gpu = Gpu::any()?;
        let path = gpu
            .node()
            .dev_path()
            .ok_or_else(|| anyhow!("the GPU's render node has no path"))?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        let gbm = GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file))))
            .context("allocating on the GPU")?;
        let rendered = gpu.render_formats();
        let (format, modifiers) = COLOR_FORMATS
            .into_iter()
            .find_map(|code| {
                let modifiers: Vec<Modifier> = host
                    .formats
                    .iter()
                    .filter(|&&(format, _)| format == code as u32)
                    .map(|&(_, modifier)| Modifier::from(modifier))
                    .filter(|&modifier| rendered.contains(&Format { code, modifier }))
                    .collect();
                (!modifiers.is_empty()).then_some((code, modifiers))
            })
            .ok_or_else(|| anyhow!("the host takes no buffers the GPU draws"))?;
        info!(gpu = %path.display(), ?format, "drawing into windows of the host");

        let fd = connection
            .backend()
            .poll_fd()
            .try_clone_to_owned()
            .context("watching the host")?;
        handle
            .insert_source(
                Generic::new(fd, Interest::READ, Trigger::Level),
                |_, _, state: &mut State| {
                    state.nested_heard();
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|error| anyhow!("watching the host: {}", error.error))?;

        Ok(Self {
            gpu,
            connection,
            queue,
            host,
            allocator: GbmAllocator::new(gbm, GbmBufferFlags::RENDERING),
            format,
            modifiers,
            screens: Vec::new(),
            made: 0,
        })
    }

    /// Opens a window on the host of the given size, or a default one, as
    /// an output named `name` or numbered.
    pub fn add_output(&mut self, size: Option<Size<i32, Physical>>, name: Option<&str>) -> Output {
        self.made += 1;
        let id = self.made;
        let size = size.unwrap_or_else(|| DEFAULT_SIZE.into());
        let name = name.map_or_else(|| format!("WL-{id}"), str::to_owned);
        let output = Output::new(
            name.clone(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: String::new(),
                model: String::new(),
                serial_number: String::new(),
            },
        );
        let mode = Mode {
            size,
            refresh: REFRESH_MILLIHERTZ,
        };
        output.add_mode(mode);
        output.change_current_state(Some(mode), Some(Transform::Normal), None, None);
        output.set_preferred(mode);

        let host = &self.host;
        let surface = host.compositor.create_surface(&host.queue, id);
        let xdg_surface = host.wm_base.get_xdg_surface(&surface, &host.queue, id);
        let toplevel = xdg_surface.get_toplevel(&host.queue, id);
        toplevel.set_app_id("meridian".to_owned());
        toplevel.set_title(name);
        let decoration = host.decorations.as_ref().map(|decorations| {
            let decoration = decorations.get_toplevel_decoration(&toplevel, &host.queue, ());
            decoration.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
            decoration
        });
        surface.commit();
        self.flush();

        self.screens.push(Screen {
            id,
            damage: Tracker::default(),
            output: output.clone(),
            surface,
            xdg_surface,
            toplevel,
            decoration,
            swapchain: Swapchain::new(
                self.allocator.clone(),
                size.w.unsigned_abs(),
                size.h.unsigned_abs(),
                self.format,
                self.modifiers.clone(),
            ),
            held: Vec::new(),
            configured: false,
            queued: false,
            captures: Vec::new(),
            panes: Panes::default(),
        });
        output
    }

    /// Closes the window showing an output.
    pub fn remove_output(&mut self, output: &Output) {
        self.screens.retain(|screen| screen.output != *output);
        self.flush();
    }

    /// Draws an output at any size: its window takes the size of what is
    /// drawn into it.
    pub fn set_mode(&mut self, output: &Output, mode: Mode) -> anyhow::Result<()> {
        let screen = self
            .screens
            .iter_mut()
            .find(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        output.add_mode(mode);
        screen
            .swapchain
            .resize(mode.size.w.unsigned_abs(), mode.size.h.unsigned_abs());
        Ok(())
    }

    /// Whether a frame waits for the host to show an output's window.
    pub fn awaits_frame_on(&self, output: &Output) -> bool {
        self.screens
            .iter()
            .any(|screen| screen.output == *output && screen.queued)
    }

    pub fn capture(&mut self, output: &Output, capture: Capture) {
        match self
            .screens
            .iter_mut()
            .find(|screen| screen.output == *output)
        {
            Some(screen) => screen.captures.push(capture),
            None => capture.fail("the output is gone"),
        }
    }

    /// Hands every window that shows what it did and has shown its last
    /// frame a new one, and hands out the pictures waiting for a frame.
    /// The outputs whose picture changed.
    pub fn render(&mut self, shell: &mut Shell, now: Instant) -> Vec<Output> {
        let mut changed = Vec::new();
        for screen in &mut self.screens {
            if !shell.outputs.contains(&screen.output) || shell.unlit.contains(&screen.output) {
                for capture in screen.captures.drain(..) {
                    capture.fail("the output is turned off");
                }
                continue;
            }
            let painted = self.gpu.output_elements(
                &screen.output,
                &Target::SDR,
                shell,
                now,
                true,
                &mut screen.panes,
            );
            let clear = shell.desktop.look.wallpaper.primary;
            if screen.configured
                && !screen.queued
                && screen.draw(&mut self.gpu, &self.host, painted.elements.clone(), clear)
            {
                changed.push(screen.output.clone());
            }
            self.gpu.hand_out(
                &mut screen.captures,
                &screen.output,
                &Target::SDR,
                shell,
                now,
                &painted,
            );
        }
        self.flush();
        changed
    }

    fn listen(&mut self) -> Result<Vec<Said>, WaylandError> {
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
        self.queue
            .dispatch_pending(&mut self.host)
            .map_err(|error| WaylandError::Io(io::Error::other(error)))?;
        self.flush();
        Ok(std::mem::take(&mut self.host.said))
    }

    fn flush(&self) {
        match self.connection.flush() {
            Ok(()) => {}
            Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => warn!("the host is not listening: {error}"),
        }
    }

    fn screen(&mut self, window: u32) -> Option<&mut Screen> {
        self.screens.iter_mut().find(|screen| screen.id == window)
    }
}

impl Screen {
    fn draw(
        &mut self,
        gpu: &mut Gpu,
        host: &Host,
        elements: Vec<OutputElement>,
        clear: [f32; 4],
    ) -> bool {
        let slot = match self.swapchain.acquire() {
            Ok(Some(slot)) => slot,
            Ok(None) => return false,
            Err(error) => {
                warn!("no buffer to draw {} into: {error}", self.output.name());
                return false;
            }
        };
        let dmabuf = match slot.export() {
            Ok(dmabuf) => dmabuf,
            Err(error) => {
                warn!(
                    "the buffer of {} cannot be shared: {error}",
                    self.output.name()
                );
                return false;
            }
        };
        slot.userdata()
            .insert_if_missing_threadsafe(|| HostBuffer(host.buffer(&dmabuf)));
        let Some(HostBuffer(buffer)) = slot.userdata().get::<HostBuffer>() else {
            return false;
        };
        let target = match gpu.target(&dmabuf) {
            Ok(target) => target,
            Err(error) => {
                warn!("{} cannot be drawn into: {error}", self.output.name());
                return false;
            }
        };
        let transform = self.output.current_transform();
        let (width, height) = target.size();
        let size =
            transform.transform_size(Size::from((width.cast_signed(), height.cast_signed())));
        let drawn = self
            .damage
            .frame(elements, size, usize::from(slot.age()), clear);
        if drawn.is_empty() {
            return false;
        }
        let damage = drawn.damage.clone();
        // The host waits for the run to end through the buffer's own fence.
        let rendered = gpu
            .renderer
            .frame(&target, (width, height))
            .and_then(|mut frame| {
                scene::draw(&mut frame, &drawn, size, transform, clear)?;
                frame.finish()
            });
        if let Err(error) = rendered {
            warn!("{} could not be drawn: {error}", self.output.name());
            self.damage.reset();
            return false;
        }
        self.surface.attach(Some(buffer), 0, 0);
        for rect in damage {
            self.surface
                .damage_buffer(rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
        }
        self.surface.frame(&host.queue, self.id);
        self.surface.commit();
        self.swapchain.submitted(&slot);
        self.held.push(slot);
        self.queued = true;
        true
    }
}

struct HostBuffer(WlBuffer);

impl Drop for HostBuffer {
    fn drop(&mut self) {
        self.0.destroy();
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if let Some(decoration) = &self.decoration {
            decoration.destroy();
        }
        self.toplevel.destroy();
        self.xdg_surface.destroy();
        self.surface.destroy();
    }
}

impl Host {
    fn bind(globals: &GlobalList, queue: &QueueHandle<Self>) -> anyhow::Result<Self> {
        let missing = |name: &'static str| move |error| anyhow!("the host has no {name}: {error}");
        // The seat is heard from without being kept.
        let _: Option<WlSeat> = globals.bind(queue, 1..=9, ()).ok();
        Ok(Self {
            queue: queue.clone(),
            compositor: globals
                .bind(queue, 4..=6, ())
                .map_err(missing("wl_compositor"))?,
            wm_base: globals
                .bind(queue, 1..=6, ())
                .map_err(missing("xdg_wm_base"))?,
            // Version 3 lists the modifiers without a table to map.
            dmabuf: globals
                .bind(queue, 3..=3, ())
                .map_err(missing("zwp_linux_dmabuf_v1"))?,
            decorations: globals.bind(queue, 1..=1, ()).ok(),
            pointer: None,
            keyboard: None,
            touch: None,
            formats: Vec::new(),
            sizes: HashMap::new(),
            pointed: None,
            fingers: HashMap::new(),
            keys: Vec::new(),
            scroll: None,
            said: Vec::new(),
        })
    }

    fn buffer(&self, dmabuf: &Dmabuf) -> WlBuffer {
        let params = self.dmabuf.create_params(&self.queue, ());
        let modifier = u64::from(dmabuf.format().modifier);
        let (high, low) = ((modifier >> 32) as u32, modifier as u32);
        for (plane, ((fd, offset), stride)) in
            (0..).zip(dmabuf.handles().zip(dmabuf.offsets()).zip(dmabuf.strides()))
        {
            params.add(fd, plane, offset, stride, high, low);
        }
        let size = dmabuf.size();
        let buffer = params.create_immed(
            size.w,
            size.h,
            dmabuf.format().code as u32,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &self.queue,
            (),
        );
        params.destroy();
        buffer
    }

    fn scroll(&mut self, change: impl FnOnce(AxisFrame) -> AxisFrame) {
        let frame = self
            .scroll
            .take()
            .unwrap_or_else(|| AxisFrame::new(InputTime::now()));
        self.scroll = Some(change(frame));
    }

    fn lift_keys(&mut self) {
        let time = InputTime::now();
        for key in self.keys.drain(..) {
            self.said.push(Said::Key {
                key,
                state: KeyState::Released,
                time,
            });
        }
    }
}

impl State {
    fn nested(&mut self) -> Option<&mut Nested> {
        match &mut self.backend {
            Backend::Nested(nested) => Some(nested),
            Backend::Headless(_) | Backend::Tty(_) => None,
        }
    }

    fn nested_heard(&mut self) {
        let Some(nested) = self.nested() else {
            return;
        };
        let said = match nested.listen() {
            Ok(said) => said,
            Err(error) => {
                warn!("the host is gone: {error}");
                self.stop();
                return;
            }
        };
        for event in said {
            self.nested_said(event);
        }
    }

    fn nested_said(&mut self, event: Said) {
        match event {
            Said::Configured { window, size } => self.nested_configured(window, size),
            Said::Closed(window) => self.nested_closed(window),
            Said::Shown(window) => {
                if let Some(screen) = self.nested().and_then(|nested| nested.screen(window)) {
                    screen.queued = false;
                }
            }
            Said::Released(buffer) => {
                if let Some(nested) = self.nested() {
                    for screen in &mut nested.screens {
                        screen.held.retain(|slot| {
                            slot.userdata()
                                .get::<HostBuffer>()
                                .is_none_or(|HostBuffer(held)| *held != buffer)
                        });
                    }
                }
            }
            Said::Touchscreen(true) => self.add_touchscreen(),
            Said::Touchscreen(false) => self.remove_touchscreen(),
            Said::Pointer { window, at, time } => {
                if let Some(at) = self.nested_at(window, at) {
                    self.pointer_moved(at, time);
                }
            }
            Said::Button {
                button,
                state,
                time,
            } => self.pointer_button(button, state, time),
            Said::Scroll(frame) => self.pointer_scrolled(frame),
            Said::Key { key, state, time } => {
                self.key(Keycode::new(key + 8), state, time, KeyOrigin::Local);
            }
            Said::TouchDown {
                window,
                finger,
                at,
                time,
            } => {
                if let Some(at) = self.nested_at(window, at) {
                    self.touch_down(finger, at, time);
                }
            }
            Said::TouchMotion {
                window,
                finger,
                at,
                time,
            } => {
                if let Some(at) = self.nested_at(window, at) {
                    self.touch_moved(finger, at, time);
                }
            }
            Said::TouchUp { finger, time } => self.touch_up(finger, time),
            Said::TouchCancel(fingers) => {
                for finger in fingers {
                    self.touch_cancelled(finger);
                }
            }
            Said::TouchFrame => self.touch_frame(),
        }
    }

    fn nested_configured(&mut self, window: u32, size: Option<Size<i32, Physical>>) {
        let Some(screen) = self.nested().and_then(|nested| nested.screen(window)) else {
            return;
        };
        screen.configured = true;
        let output = screen.output.clone();
        let Some(size) =
            size.filter(|&size| output.current_mode().map(|mode| mode.size) != Some(size))
        else {
            return;
        };
        let change = Change {
            mode: Some(Mode {
                size,
                refresh: REFRESH_MILLIHERTZ,
            }),
            ..Change::default()
        };
        if let Err(error) =
            self.configure_outputs(vec![(output.clone(), Setting::Enabled(change))], false)
        {
            warn!("{} does not follow its window: {error}", output.name());
        }
    }

    fn nested_closed(&mut self, window: u32) {
        let Some(nested) = self.nested() else {
            return;
        };
        let Some(output) = nested
            .screens
            .iter()
            .find(|screen| screen.id == window)
            .map(|screen| screen.output.clone())
        else {
            return;
        };
        nested.remove_output(&output);
        let empty = nested.screens.is_empty();
        self.output_unplugged(&output);
        if empty {
            info!("the last window closed");
            self.stop();
        }
    }

    fn nested_at(&mut self, window: u32, at: Point<f64, Physical>) -> Option<Point<f64, Logical>> {
        let output = self.nested()?.screen(window)?.output.clone();
        let size = output.current_mode()?.size.to_f64();
        let area = output_area(&output).to_f64();
        Some(area.loc + Point::from((at.x * area.size.w / size.w, at.y * area.size.h / size.h)))
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Host {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Host: ignore WlCompositor);
delegate_noop!(Host: ZxdgDecorationManagerV1);
delegate_noop!(Host: ignore ZxdgToplevelDecorationV1);
delegate_noop!(Host: ignore ZwpLinuxBufferParamsV1);

impl Dispatch<WlSurface, u32> for Host {
    fn event(
        _: &mut Self,
        _: &WlSurface,
        _: <WlSurface as Proxy>::Event,
        _: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<XdgWmBase, ()> for Host {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, u32> for Host {
    fn event(
        host: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        &window: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            host.said.push(Said::Configured {
                window,
                size: host.sizes.remove(&window),
            });
        }
    }
}

impl Dispatch<XdgToplevel, u32> for Host {
    fn event(
        host: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        &window: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } if width > 0 && height > 0 => {
                host.sizes.insert(window, (width, height).into());
            }
            xdg_toplevel::Event::Close => host.said.push(Said::Closed(window)),
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, u32> for Host {
    fn event(
        host: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        &window: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            host.said.push(Said::Shown(window));
        }
    }
}

impl Dispatch<WlBuffer, ()> for Host {
    fn event(
        host: &mut Self,
        buffer: &WlBuffer,
        event: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            host.said.push(Said::Released(buffer.clone()));
        }
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for Host {
    fn event(
        host: &mut Self,
        _: &ZwpLinuxDmabufV1,
        event: zwp_linux_dmabuf_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_dmabuf_v1::Event::Modifier {
            format,
            modifier_hi,
            modifier_lo,
        } = event
        {
            let modifier = u64::from(modifier_hi) << 32 | u64::from(modifier_lo);
            host.formats.push((format, modifier));
        }
    }
}

impl Dispatch<WlSeat, ()> for Host {
    fn event(
        host: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        let has = |capability| capabilities.contains(capability);
        match (has(wl_seat::Capability::Pointer), host.pointer.take()) {
            (true, None) => host.pointer = Some(seat.get_pointer(queue, ())),
            (true, pointer) => host.pointer = pointer,
            (false, Some(pointer)) => pointer.release(),
            (false, None) => {}
        }
        match (has(wl_seat::Capability::Keyboard), host.keyboard.take()) {
            (true, None) => host.keyboard = Some(seat.get_keyboard(queue, ())),
            (true, keyboard) => host.keyboard = keyboard,
            (false, Some(keyboard)) => {
                keyboard.release();
                host.lift_keys();
            }
            (false, None) => {}
        }
        match (has(wl_seat::Capability::Touch), host.touch.take()) {
            (true, None) => {
                host.touch = Some(seat.get_touch(queue, ()));
                host.said.push(Said::Touchscreen(true));
            }
            (true, touch) => host.touch = touch,
            (false, Some(touch)) => {
                touch.release();
                let fingers = host
                    .fingers
                    .drain()
                    .map(|(finger, _)| finger.cast_unsigned());
                host.said.push(Said::TouchCancel(fingers.collect()));
                host.said.push(Said::Touchscreen(false));
            }
            (false, None) => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for Host {
    fn event(
        host: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                // The outputs draw the cursor themselves.
                pointer.set_cursor(serial, None, 0, 0);
                let Some(&window) = surface.data::<u32>() else {
                    host.pointed = None;
                    return;
                };
                host.pointed = Some(window);
                host.said.push(Said::Pointer {
                    window,
                    at: (surface_x, surface_y).into(),
                    time: InputTime::now(),
                });
            }
            wl_pointer::Event::Leave { .. } => host.pointed = None,
            wl_pointer::Event::Motion {
                time,
                surface_x,
                surface_y,
            } => {
                if let Some(window) = host.pointed {
                    host.said.push(Said::Pointer {
                        window,
                        at: (surface_x, surface_y).into(),
                        time: InputTime::from_millis(time),
                    });
                }
            }
            wl_pointer::Event::Button {
                time,
                button,
                state: WEnum::Value(state),
                ..
            } => host.said.push(Said::Button {
                button,
                state: match state {
                    wl_pointer::ButtonState::Pressed => ButtonState::Pressed,
                    _ => ButtonState::Released,
                },
                time: InputTime::from_millis(time),
            }),
            wl_pointer::Event::Frame => host.said.extend(host.scroll.take().map(Said::Scroll)),
            event => host.scrolled(pointer, &event),
        }
    }
}

impl Host {
    fn scrolled(&mut self, pointer: &WlPointer, event: &wl_pointer::Event) {
        match *event {
            wl_pointer::Event::Axis {
                time,
                axis: WEnum::Value(axis),
                value,
            } => {
                let axis = scroll_axis(axis);
                self.scroll(|frame| {
                    let mut frame = frame.value(axis, value);
                    frame.time = InputTime::from_millis(time);
                    frame
                });
                // Before frames, every scroll stands alone.
                if pointer.version() < 5 {
                    self.said.extend(self.scroll.take().map(Said::Scroll));
                }
            }
            wl_pointer::Event::AxisSource {
                axis_source: WEnum::Value(source),
            } => {
                let source = match source {
                    wl_pointer::AxisSource::Finger => AxisSource::Finger,
                    wl_pointer::AxisSource::Continuous => AxisSource::Continuous,
                    wl_pointer::AxisSource::WheelTilt => AxisSource::WheelTilt,
                    _ => AxisSource::Wheel,
                };
                self.scroll(|frame| frame.source(source));
            }
            wl_pointer::Event::AxisStop {
                time,
                axis: WEnum::Value(axis),
            } => {
                let axis = scroll_axis(axis);
                self.scroll(|frame| {
                    let mut frame = frame.stop(axis);
                    frame.time = InputTime::from_millis(time);
                    frame
                });
            }
            wl_pointer::Event::AxisValue120 {
                axis: WEnum::Value(axis),
                value120,
            } => {
                let axis = scroll_axis(axis);
                self.scroll(|frame| frame.v120(axis, value120));
            }
            wl_pointer::Event::AxisRelativeDirection {
                axis: WEnum::Value(axis),
                direction: WEnum::Value(direction),
            } => {
                let axis = scroll_axis(axis);
                let direction = match direction {
                    wl_pointer::AxisRelativeDirection::Inverted => AxisRelativeDirection::Inverted,
                    _ => AxisRelativeDirection::Identical,
                };
                self.scroll(|frame| frame.relative_direction(axis, direction));
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Host {
    fn event(
        host: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            // The keys are read with the compositor's own keymap.
            wl_keyboard::Event::Leave { .. } => host.lift_keys(),
            wl_keyboard::Event::Key {
                time,
                key,
                state: WEnum::Value(state),
                ..
            } => {
                let state = match state {
                    wl_keyboard::KeyState::Pressed if !host.keys.contains(&key) => {
                        host.keys.push(key);
                        KeyState::Pressed
                    }
                    wl_keyboard::KeyState::Released => {
                        host.keys.retain(|&held| held != key);
                        KeyState::Released
                    }
                    _ => return,
                };
                host.said.push(Said::Key {
                    key,
                    state,
                    time: InputTime::from_millis(time),
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<WlTouch, ()> for Host {
    fn event(
        host: &mut Self,
        _: &WlTouch,
        event: wl_touch::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down {
                time,
                surface,
                id,
                x,
                y,
                ..
            } => {
                let Some(&window) = surface.data::<u32>() else {
                    return;
                };
                host.fingers.insert(id, window);
                host.said.push(Said::TouchDown {
                    window,
                    finger: id.cast_unsigned(),
                    at: (x, y).into(),
                    time: InputTime::from_millis(time),
                });
            }
            wl_touch::Event::Motion { time, id, x, y } => {
                if let Some(&window) = host.fingers.get(&id) {
                    host.said.push(Said::TouchMotion {
                        window,
                        finger: id.cast_unsigned(),
                        at: (x, y).into(),
                        time: InputTime::from_millis(time),
                    });
                }
            }
            wl_touch::Event::Up { time, id, .. } => {
                if host.fingers.remove(&id).is_some() {
                    host.said.push(Said::TouchUp {
                        finger: id.cast_unsigned(),
                        time: InputTime::from_millis(time),
                    });
                }
            }
            wl_touch::Event::Frame => host.said.push(Said::TouchFrame),
            wl_touch::Event::Cancel => {
                let fingers = host
                    .fingers
                    .drain()
                    .map(|(finger, _)| finger.cast_unsigned());
                host.said.push(Said::TouchCancel(fingers.collect()));
            }
            _ => {}
        }
    }
}

fn scroll_axis(axis: wl_pointer::Axis) -> Axis {
    match axis {
        wl_pointer::Axis::HorizontalScroll => Axis::Horizontal,
        _ => Axis::Vertical,
    }
}
