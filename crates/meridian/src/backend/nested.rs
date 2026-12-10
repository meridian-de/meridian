//! Outputs that are windows of another compositor, the host: drawn on the
//! GPU into buffers the host is handed, or in software and copied into
//! memory shared with it, with the input it sends them.

use std::{collections::HashMap, fs::OpenOptions, io, os::fd::AsFd, time::Instant};

use anyhow::{Context, anyhow};
use calloop::{Interest, LoopHandle, Mode as Trigger, PostAction, generic::Generic};
use meridian_kms::{Format, drm::buffer::DrmFourcc};
use meridian_vulkan::Texture;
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
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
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

use self::buffers::{Allocation, Buffers, Picture, Shared};
use super::{
    Backend,
    gpu::{Capture, Gpu},
};
use crate::{
    dmabuf::Dmabuf,
    geometry::{Logical, Physical, Point, Rectangle, Size, Transform},
    keyboard::KeyOrigin,
    outputs::{Change, Mode, Output, PhysicalProperties, Setting, Subpixel},
    render::{OutputElement, glass::Panes, target::Target},
    scene::{self, Tracker},
    seat::{
        events::{
            Axis, AxisFrame, AxisRelativeDirection, AxisSource, ButtonState, InputTime, KeyState,
        },
        keyboard::Keycode,
    },
    shell::output_area,
    state::{Shell, State},
};

mod buffers;

const DEFAULT_SIZE: (i32, i32) = (1280, 720);
const REFRESH_MILLIHERTZ: i32 = 60_000;

const COLOR_FORMATS: [DrmFourcc; 2] = [DrmFourcc::Argb8888, DrmFourcc::Xrgb8888];

pub struct Nested {
    pub gpu: Gpu,
    connection: Connection,
    queue: EventQueue<Host>,
    host: Host,
    allocation: Allocation,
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
    buffers: Buffers,
    damage: Tracker<Texture>,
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
    dmabuf: Option<ZwpLinuxDmabufV1>,
    shm: WlShm,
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
    /// Has every window drawn again in full.
    pub fn forget_contents(&mut self) {
        for screen in &mut self.screens {
            screen.damage.reset();
        }
    }

    /// Drops every GPU texture and cached backdrop held across nested windows.
    pub fn drop_gpu_caches(&mut self) {
        for screen in &mut self.screens {
            screen.buffers.drop_gpu_caches();
            screen.damage.reset();
            screen.panes.clear();
            for capture in screen.captures.drain(..) {
                capture.fail("the GPU reset");
            }
        }
        self.gpu.drop_caches();
    }

    /// Recreates the Vulkan renderer and buffer allocator after a device loss.
    pub fn recover_gpu(&mut self, software_only: bool) -> anyhow::Result<()> {
        self.drop_gpu_caches();
        let gpu = if software_only {
            Gpu::vulkan(None)?
        } else {
            Gpu::any()?
        };
        let allocation = match gpu.node() {
            Some(node) if self.host.dmabuf.is_some() => shared_on(node, &gpu, &self.host)?,
            _ => Allocation::Memory,
        };
        self.gpu = gpu;
        self.allocation = allocation;
        Ok(())
    }

    /// What each display keeps of the glass on it.
    pub fn panes(&self) -> impl Iterator<Item = &crate::render::glass::Panes> {
        self.screens.iter().map(|screen| &screen.panes)
    }

    pub fn panes_mut(&mut self) -> impl Iterator<Item = &mut crate::render::glass::Panes> {
        self.screens.iter_mut().map(|screen| &mut screen.panes)
    }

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
        let allocation = match gpu.node() {
            Some(node) if host.dmabuf.is_some() => shared_on(node, &gpu, &host)?,
            _ => {
                info!("drawing in software, copied into windows of the host");
                Allocation::Memory
            }
        };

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
            allocation,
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
            buffers: Buffers::new((size.w.unsigned_abs(), size.h.unsigned_abs())),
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
            .buffers
            .resize((mode.size.w.unsigned_abs(), mode.size.h.unsigned_abs()));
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
                && screen.draw(
                    &mut self.gpu,
                    &self.host,
                    &self.allocation,
                    painted.elements.clone(),
                    clear,
                )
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
                None,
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
        allocation: &Allocation,
        elements: Vec<OutputElement>,
        clear: [f32; 4],
    ) -> bool {
        let (index, age) = match self
            .buffers
            .acquire(gpu, allocation, |picture| host.buffer(picture))
        {
            Ok(Some(acquired)) => acquired,
            Ok(None) => return false,
            Err(error) => {
                if !gpu.renderer.device_lost() {
                    warn!("no buffer to draw {} into: {error}", self.output.name());
                }
                return false;
            }
        };
        let slot = self.buffers.slot(index);
        let target = match &slot.picture {
            Picture::Dmabuf(dmabuf) => match gpu.target(dmabuf) {
                Ok(target) => target,
                Err(error) => {
                    if !error.is_device_lost() {
                        warn!("{} cannot be drawn into: {error}", self.output.name());
                    }
                    return false;
                }
            },
            Picture::Memory(shared) => shared.texture.clone(),
        };
        let transform = self.output.current_transform();
        let (width, height) = target.size();
        let size =
            transform.transform_size(Size::from((width.cast_signed(), height.cast_signed())));
        let drawn = self.damage.frame(elements, size, age, clear);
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
        let copied = match (&rendered, &slot.picture) {
            (Ok(_), Picture::Memory(shared)) => copy_out(gpu, shared, &damage),
            _ => Ok(()),
        };
        if let Err(error) = rendered {
            if !error.is_device_lost() {
                warn!("{} could not be drawn: {error}", self.output.name());
            }
            self.damage.reset();
            return false;
        }
        if let Err(error) = copied {
            if !gpu.renderer.device_lost() {
                warn!("{} could not be handed over: {error}", self.output.name());
            }
            self.damage.reset();
            return false;
        }
        self.surface.attach(Some(&slot.buffer), 0, 0);
        for rect in damage {
            self.surface
                .damage_buffer(rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
        }
        self.surface.frame(&host.queue, self.id);
        self.surface.commit();
        self.buffers.committed(index);
        self.queued = true;
        true
    }
}

fn shared_on(
    node: meridian_kms::drm::node::DrmNode,
    gpu: &Gpu,
    host: &Host,
) -> anyhow::Result<Allocation> {
    let path = node
        .dev_path()
        .ok_or_else(|| anyhow!("the GPU's render node has no path"))?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    let device = gbm::Device::new(file).context("allocating on the GPU")?;
    let rendered = gpu.render_formats();
    let (format, modifiers) = COLOR_FORMATS
        .into_iter()
        .find_map(|code| {
            let fourcc = code as u32;
            let modifiers: Vec<u64> = host
                .formats
                .iter()
                .filter(|&&(format, _)| format == fourcc)
                .map(|&(_, modifier)| modifier)
                .filter(|&modifier| rendered.contains(&Format { fourcc, modifier }))
                .collect();
            (!modifiers.is_empty()).then_some((code, modifiers))
        })
        .ok_or_else(|| anyhow!("the host takes no buffers the GPU draws"))?;
    info!(gpu = %path.display(), ?format, "drawing into windows of the host");
    Ok(Allocation::Gpu {
        device,
        fourcc: format as u32,
        modifiers,
    })
}

fn copy_out(gpu: &mut Gpu, shared: &Shared, damage: &[Rectangle<i32, Physical>]) -> io::Result<()> {
    let Some(bounds) = damage.iter().copied().reduce(Rectangle::merge) else {
        return Ok(());
    };
    let image = crate::renderer::read(&mut gpu.renderer, &shared.texture, bounds)
        .map_err(io::Error::other)?;
    let stride = shared.texture.size().0 as usize * 4;
    let (x, y) = (
        bounds.loc.x.max(0).cast_unsigned() as usize,
        bounds.loc.y.max(0).cast_unsigned() as usize,
    );
    let width = image.width as usize;
    for (line, row) in image.pixels.chunks_exact(width * 4).enumerate() {
        let argb: Vec<u8> = row
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
            .collect();
        let at = (y + line) * stride + x * 4;
        rustix::io::pwrite(&shared.file, &argb, at as u64)?;
    }
    Ok(())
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
            dmabuf: globals.bind(queue, 3..=3, ()).ok(),
            shm: globals.bind(queue, 1..=1, ()).map_err(missing("wl_shm"))?,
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

    fn buffer(&self, picture: &Picture) -> WlBuffer {
        match picture {
            Picture::Dmabuf(dmabuf) => self.dmabuf_buffer(dmabuf),
            Picture::Memory(shared) => {
                let (width, height) = shared.texture.size();
                let (width, height) = (width.cast_signed(), height.cast_signed());
                let pool =
                    self.shm
                        .create_pool(shared.file.as_fd(), width * height * 4, &self.queue, ());
                let buffer = pool.create_buffer(
                    0,
                    width,
                    height,
                    width * 4,
                    wl_shm::Format::Argb8888,
                    &self.queue,
                    (),
                );
                pool.destroy();
                buffer
            }
        }
    }

    fn dmabuf_buffer(&self, dmabuf: &Dmabuf) -> WlBuffer {
        let dmabuf_global = self
            .dmabuf
            .as_ref()
            .expect("dmabufs are made only for a host that takes them");
        let params = dmabuf_global.create_params(&self.queue, ());
        let format = dmabuf.format();
        let (high, low) = ((format.modifier >> 32) as u32, format.modifier as u32);
        for (index, plane) in (0..).zip(dmabuf.planes()) {
            params.add(
                plane.fd.as_fd(),
                index,
                plane.offset,
                plane.stride,
                high,
                low,
            );
        }
        let size = dmabuf.size();
        let buffer = params.create_immed(
            size.w,
            size.h,
            format.fourcc,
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
                        screen.buffers.released(&buffer);
                    }
                }
            }
            Said::Touchscreen(true) => self.add_touchscreen(),
            Said::Touchscreen(false) => self.remove_touchscreen(),
            Said::Pointer { window, at, time } => {
                if let Some(at) = self.nested_at(window, at) {
                    self.pointer_device_used();
                    self.pointer_moved(at, time);
                }
            }
            Said::Button {
                button,
                state,
                time,
            } => {
                self.pointer_device_used();
                self.pointer_button(button, state, time);
            }
            Said::Scroll(frame) => {
                self.pointer_device_used();
                self.pointer_scrolled(frame);
            }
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
delegate_noop!(Host: ignore WlShm);
delegate_noop!(Host: ignore WlShmPool);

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
