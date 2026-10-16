//! The GPU every output is drawn with, and what it draws besides them:
//! pictures of windows and the pixels of client buffers.

use std::{
    cell::RefCell, collections::HashMap, fs::OpenOptions, os::fd::OwnedFd, rc::Rc, time::Instant,
};

use anyhow::{Context, anyhow};
use meridian_vulkan::{self as vulkan, Ended, Renderer, Texture, VulkanError};
use smithay::{
    backend::{
        allocator::{
            Allocator, Fourcc, Modifier,
            dmabuf::{AsDmabuf, Dmabuf, WeakDmabuf},
            format::FormatSet,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{DrmDeviceFd, DrmNode},
    },
    output::Output,
    reexports::{
        wayland_protocols::wp::linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1::TrancheFlags,
        wayland_server::protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
    },
    utils::{DeviceFd, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::{
        dmabuf::{DmabufFeedback, DmabufFeedbackBuilder, get_dmabuf},
        shm::{shm_format_to_fourcc, with_buffer_contents},
    },
};

use crate::{
    capture::write_into,
    control::Image,
    picking::{Pick, pixel_under},
    render::{
        self, Assets, OutputElement, Painted,
        glass::{self, Panes, Pictured},
        loupe,
        snapshot::{self, Snapshot},
        target::Target,
    },
    renderer,
    scene::{self, Tracker},
    shell::output_area,
    state::Shell,
    window::{Window, WindowId},
    workspaces::WorkspaceId,
};

pub struct Gpu {
    pub renderer: Renderer,
    node: DrmNode,
    allocator: Option<GbmAllocator<DrmDeviceFd>>,
    pub assets: Assets,
    targets: HashMap<WeakDmabuf, Texture>,
}

/// A picture of an output waiting for its next frame.
pub struct Capture {
    /// Whether the cursor is drawn into it.
    pub cursor: bool,
    /// Read back for Meridian's own use, as the display shows it, with
    /// nothing black that captures for clients show black.
    pub as_shown: bool,
    pub into: CaptureInto,
}

pub enum CaptureInto {
    /// This region of the output, in its pixels, read back into memory and
    /// handed to `done`, or why there is none.
    Memory {
        region: Rectangle<i32, Physical>,
        done: Box<dyn FnOnce(Result<Image, &'static str>)>,
    },
    /// The whole output, drawn into a client's buffer.
    Buffer(BufferCopy),
}

impl Capture {
    /// Tells whoever waits for the picture why there is none.
    pub fn fail(self, why: &'static str) {
        match self.into {
            CaptureInto::Memory { done, .. } => done(Err(why)),
            CaptureInto::Buffer(copy) => (copy.done)(Err(why)),
        }
    }
}

/// A client's buffer drawn into on the GPU, and what the client was handed
/// before, to tell what changed since.
pub struct BufferCopy {
    pub buffer: WlBuffer,
    pub seen: Rc<Seen>,
    pub done: CopyDone,
}

/// What a client capturing something was handed so far, and how its
/// buffers show it: what is drawn `size` large in its pixels, turned by
/// `transform` into the buffer.
#[derive(Debug)]
pub struct Seen {
    pub tracker: RefCell<Tracker<Texture>>,
    pub size: Size<i32, Physical>,
    pub transform: Transform,
}

impl Seen {
    pub fn new(size: Size<i32, Physical>, transform: Transform) -> Self {
        Self {
            tracker: RefCell::new(Tracker::default()),
            size,
            transform,
        }
    }
}

/// Hears what was drawn, or nothing when nothing changed and the buffer was
/// left alone.
pub type CopyDone = Box<dyn FnOnce(Result<Option<Drawn>, &'static str>)>;

/// What changed since the last copy, in the capture's physical pixels;
/// the run that draws it, none when it is drawn already; and when what it
/// shows is shown.
pub struct Drawn {
    pub damage: Vec<Rectangle<i32, Physical>>,
    pub end: Option<Ended>,
    pub shown: Instant,
}

impl Gpu {
    /// Draws through Vulkan on the GPU with `node`, checked by the
    /// validation layers when `MERIDIAN_VULKAN_VALIDATION` is set.
    pub fn vulkan(node: DrmNode) -> anyhow::Result<Self> {
        let validate = std::env::var_os("MERIDIAN_VULKAN_VALIDATION").is_some();
        let renderer =
            renderer::open(node.dev_id(), validate).context("starting the Vulkan renderer")?;
        let allocator = allocator_on(node)
            .inspect_err(|error| tracing::warn!("cannot allocate buffers for clients: {error:#}"))
            .ok();
        Ok(Self {
            renderer,
            node,
            allocator,
            assets: Assets::default(),
            targets: HashMap::new(),
        })
    }

    /// Draws on the first GPU that has a render node.
    pub fn any() -> anyhow::Result<Self> {
        let node = first_render_node()?;
        tracing::info!(node = ?node.dev_path(), "drawing on the GPU through Vulkan");
        Self::vulkan(node)
    }

    pub fn node(&self) -> DrmNode {
        self.node
    }

    /// Which renderer it is, and on what GPU.
    pub fn describe(&self) -> String {
        format!("Vulkan\n{}", self.renderer.device().name())
    }

    /// The formats clients can hand buffers over in, and the GPU to
    /// allocate them on.
    pub fn dmabuf_feedback(&self) -> Option<DmabufFeedback> {
        DmabufFeedbackBuilder::new(self.node.dev_id(), self.dmabuf_formats())
            .build()
            .inspect_err(|error| tracing::warn!("no dmabuf feedback: {error}"))
            .ok()
    }

    /// As `dmabuf_feedback`, the formats a display's plane shows as they
    /// are put first, on the device `display` driving it.
    pub fn scanout_feedback(
        &self,
        display: libc::dev_t,
        plane: &FormatSet,
    ) -> Option<DmabufFeedback> {
        let formats = self.dmabuf_formats();
        let scanout: Vec<_> = plane.intersection(&formats).copied().collect();
        DmabufFeedbackBuilder::new(self.node.dev_id(), formats.iter().copied())
            .add_preference_tranche(display, TrancheFlags::Scanout, scanout, 3..=6)
            .build()
            .inspect_err(|error| tracing::warn!("no scanout feedback: {error}"))
            .ok()
    }

    pub fn dmabuf_formats(&self) -> FormatSet {
        renderer::dmabuf_formats(&self.renderer, false)
    }

    /// The formats the GPU draws into.
    pub fn render_formats(&self) -> FormatSet {
        renderer::dmabuf_formats(&self.renderer, true)
    }

    /// Whether a client's buffer can be drawn.
    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        renderer::import_dmabuf(&mut self.renderer, dmabuf, false).is_ok()
    }

    /// A client's buffer taken in to draw into, kept while it lives.
    ///
    /// # Errors
    /// When the GPU does not draw into it.
    pub fn target(&mut self, dmabuf: &Dmabuf) -> Result<Texture, VulkanError> {
        let weak = dmabuf.weak();
        if let Some(texture) = self.targets.get(&weak) {
            return Ok(texture.clone());
        }
        let texture = renderer::import_dmabuf(&mut self.renderer, dmabuf, true)?;
        self.targets.retain(|dmabuf, _| !dmabuf.is_gone());
        self.targets.insert(weak, texture.clone());
        Ok(texture)
    }

    /// Lets go of what the GPU finished with, and of the clients' buffers
    /// that are gone.
    pub fn cleanup(&mut self) {
        self.targets.retain(|dmabuf, _| !dmabuf.is_gone());
        self.renderer.cleanup();
    }

    /// A window drawn as it is, at the largest scale it can be shown at.
    pub fn snapshot(&mut self, shell: &mut Shell, id: WindowId) -> Option<Snapshot> {
        let blocked = shell.modal_child(id).is_some();
        let scale = largest_scale(shell);
        let window = shell.windows.iter_mut().find(|window| window.id == id)?;
        Snapshot::take(
            &mut self.renderer,
            &self.assets,
            &shell.desktop.look,
            window,
            blocked,
            scale,
        )
        .inspect_err(|error| tracing::warn!("could not take a snapshot of a window: {error}"))
        .ok()
    }

    /// A picture of a surface and what is on it, the surface at `origin` in
    /// the layout.
    pub fn surface_snapshot(
        &mut self,
        shell: &Shell,
        surface: &WlSurface,
        origin: Point<i32, Logical>,
    ) -> Option<Snapshot> {
        let scale = largest_scale(shell);
        Snapshot::of_surface(&mut self.renderer, surface, origin, scale)
            .inspect_err(|error| tracing::warn!("could not take a snapshot of a surface: {error}"))
            .ok()
    }

    /// A picture of a window as it is, titlebar and all, this size.
    pub fn picture(
        &mut self,
        shell: &mut Shell,
        id: WindowId,
        size: Size<i32, Logical>,
    ) -> Option<Image> {
        let texture = renderer::texture(&mut self.renderer, (size.w, size.h)).ok()?;
        self.draw_picture(shell, id, size, &texture)?;
        renderer::read(
            &mut self.renderer,
            &texture,
            Rectangle::from_size((size.w, size.h).into()),
        )
        .ok()
    }

    /// A buffer `size` large for pictures of windows a client shows: one
    /// plane of argb8888, in rows as they come, which any GPU can read.
    pub fn picture_buffer(&mut self, size: Size<i32, Logical>) -> Option<Dmabuf> {
        let width = u32::try_from(size.w).ok()?;
        let height = u32::try_from(size.h).ok()?;
        self.allocator
            .as_mut()?
            .create_buffer(width, height, Fourcc::Argb8888, &[Modifier::Linear])
            .map_err(anyhow::Error::from)
            .and_then(|buffer| Ok(buffer.export()?))
            .inspect_err(|error| tracing::warn!("no buffer for a picture of a window: {error}"))
            .ok()
    }

    /// Draws a window as it is, titlebar and all, `size` large into
    /// `target`. The GPU may still be drawing when this returns; a client
    /// reading the buffer waits for it.
    pub fn draw_picture(
        &mut self,
        shell: &mut Shell,
        id: WindowId,
        size: Size<i32, Logical>,
        target: &Texture,
    ) -> Option<()> {
        let blocked = shell.modal_child(id).is_some();
        let window = shell.windows.iter_mut().find(|window| window.id == id)?;
        snapshot::picture(
            &mut self.renderer,
            &self.assets,
            &shell.desktop.look,
            window,
            blocked,
            size,
            target,
        )
        .inspect_err(|error| tracing::warn!("could not draw a picture of a window: {error}"))
        .ok()
    }

    /// Draws a window as it is, titlebar and all, into a client's buffer.
    pub fn draw_picture_into(
        &mut self,
        shell: &mut Shell,
        id: WindowId,
        size: Size<i32, Logical>,
        dmabuf: &Dmabuf,
    ) -> Option<()> {
        let target = self
            .target(dmabuf)
            .inspect_err(|error| tracing::warn!("a picture's buffer cannot be drawn into: {error}"))
            .ok()?;
        self.draw_picture(shell, id, size, &target)
    }

    fn sized(&mut self, texture: &mut Option<Texture>, size: (i32, i32)) -> Option<Texture> {
        let wanted = (size.0.max(1).cast_unsigned(), size.1.max(1).cast_unsigned());
        if texture
            .as_ref()
            .is_none_or(|texture| texture.size() != wanted)
        {
            *texture = renderer::texture(&mut self.renderer, size)
                .inspect_err(|error| tracing::warn!("no texture for a picture: {error}"))
                .ok();
        }
        texture.clone()
    }

    /// Draws a window as it is, titlebar and all, into `texture`, made
    /// anew when it is not `size` large. Whether it was drawn.
    pub fn draw_picture_texture(
        &mut self,
        shell: &mut Shell,
        id: WindowId,
        size: Size<i32, Logical>,
        texture: &mut Option<Texture>,
    ) -> bool {
        self.sized(texture, (size.w, size.h))
            .is_some_and(|texture| self.draw_picture(shell, id, size, &texture).is_some())
    }

    /// Draws a workspace as an output shows it, its windows at rest, into
    /// `texture`, made anew when it is not `size` large. Whether it was
    /// drawn.
    pub fn draw_workspace_texture(
        &mut self,
        shell: &mut Shell,
        output: &Output,
        workspace: WorkspaceId,
        hidden: &[WindowId],
        size: Size<i32, Physical>,
        texture: &mut Option<Texture>,
    ) -> bool {
        let Some(texture) = self.sized(texture, (size.w, size.h)) else {
            return false;
        };
        snapshot::workspace(
            &mut self.renderer,
            &self.assets,
            shell,
            output,
            workspace,
            hidden,
            size,
            &texture,
        )
        .inspect_err(|error| tracing::warn!("could not draw a workspace: {error}"))
        .is_ok()
    }

    /// A window drawn alone, with its shadow, on nothing: its pixels, not
    /// premultiplied.
    pub fn window_image(
        &mut self,
        shell: &mut Shell,
        id: WindowId,
    ) -> Option<(Image, Rectangle<i32, Physical>)> {
        let scale = largest_scale(shell);
        let window = shell.windows.iter_mut().find(|window| window.id == id)?;
        let snapshot = Snapshot::take(
            &mut self.renderer,
            &self.assets,
            &shell.desktop.look,
            window,
            false,
            scale,
        )
        .inspect_err(|error| tracing::warn!("could not picture a window: {error}"))
        .ok()?;
        let frame = Rectangle::new(
            Point::<i32, Logical>::from((0, 0)) - snapshot.area().loc,
            window.frame().size,
        )
        .to_f64()
        .to_physical(scale)
        .to_i32_round();
        let texture = snapshot.texture().clone();
        let (width, height) = texture.size();
        let mut image = renderer::read(
            &mut self.renderer,
            &texture,
            Rectangle::from_size((width.cast_signed(), height.cast_signed()).into()),
        )
        .ok()?;
        for pixel in image.pixels.chunks_exact_mut(4) {
            let alpha = u16::from(pixel[3]);
            for channel in &mut pixel[..3] {
                if let Some(straight) = (u16::from(*channel) * 255).checked_div(alpha) {
                    *channel = u8::try_from(straight).unwrap_or(u8::MAX);
                }
            }
        }
        Some((image, frame))
    }

    /// The pixels of a client's shared memory buffer.
    pub fn buffer_image(&mut self, buffer: &WlBuffer) -> Option<Image> {
        let texture = with_buffer_contents(buffer, |pointer, length, data| {
            let fourcc = shm_format_to_fourcc(data.format)?;
            let format = vulkan::format_of(fourcc as u32)?;
            let (width, height) = (data.width.max(0) as u32, data.height.max(0) as u32);
            let (stride, offset) = (data.stride.max(0) as usize, data.offset.max(0) as usize);
            let needed = offset
                + (height as usize).saturating_sub(1) * stride
                + width as usize * format.bytes_per_pixel();
            if needed > length || width == 0 || height == 0 {
                return None;
            }
            // SAFETY: the pool is mapped for `length` bytes through the call,
            // and the buffer was checked to lie within it.
            #[expect(unsafe_code, reason = "shared memory is read through a raw pointer")]
            let pixels = unsafe { std::slice::from_raw_parts(pointer, length) };
            self.renderer
                .import_memory(
                    &pixels[offset..],
                    fourcc as u32,
                    (width, height),
                    stride,
                    false,
                )
                .inspect_err(|error| tracing::debug!("an unreadable buffer: {error}"))
                .ok()
        })
        .ok()
        .flatten()?;
        let (width, height) = texture.size();
        renderer::read(
            &mut self.renderer,
            &texture,
            Rectangle::from_size((width.cast_signed(), height.cast_signed()).into()),
        )
        .ok()
    }

    /// What a window's client drew, without what Meridian draws around it,
    /// minimized or covered as it may be.
    pub fn window_elements(&mut self, window: &Window) -> Vec<OutputElement> {
        let geometry = window.geometry();
        scene::surface_elements(
            &mut self.renderer,
            window.wl_surface(),
            Point::from((-f64::from(geometry.loc.x), -f64::from(geometry.loc.y))),
            Scale::from(1.0),
            1.0,
        )
    }

    /// Draws `elements` over `clear` into a client's buffer, when anything
    /// changed since `seen` last saw them: a GPU buffer is drawn into
    /// directly, shared memory is drawn and read back.
    pub fn copy(
        &mut self,
        buffer: &WlBuffer,
        seen: &Seen,
        elements: Vec<OutputElement>,
        clear: [f32; 4],
    ) -> Result<Option<Drawn>, &'static str> {
        let damage = seen
            .tracker
            .borrow_mut()
            .frame(elements.clone(), seen.size, 1, clear)
            .damage;
        if damage.is_empty() {
            return Ok(None);
        }
        // Drawn whole: the client may hand over any of its buffers.
        let end = if let Ok(dmabuf) = get_dmabuf(buffer) {
            let target = self
                .target(&dmabuf.clone())
                .map_err(|_| "the buffer cannot be drawn into")?;
            let end = scene::draw_into(
                &mut self.renderer,
                &target,
                elements,
                seen.size,
                seen.transform,
                clear,
            )
            .map_err(|_| "the frame could not be drawn")?;
            Some(end)
        } else {
            let buffer_size = seen.transform.transform_size(seen.size);
            let texture = renderer::texture(&mut self.renderer, (buffer_size.w, buffer_size.h))
                .map_err(|_| "no memory to draw the frame in")?;
            scene::draw_into(
                &mut self.renderer,
                &texture,
                elements,
                seen.size,
                seen.transform,
                clear,
            )
            .map_err(|_| "the frame could not be drawn")?;
            let image = renderer::read(
                &mut self.renderer,
                &texture,
                Rectangle::from_size(buffer_size),
            )
            .map_err(|_| "the frame could not be read back")?;
            if !write_into(buffer, &image) {
                return Err("the buffer is too small for the frame");
            }
            None
        };
        Ok(Some(Drawn {
            damage,
            end,
            shown: Instant::now(),
        }))
    }

    /// What an output shows at `now` drawn in `target`, glass panes
    /// frosted, the cursor only when asked for.
    pub fn output_elements(
        &mut self,
        output: &Output,
        target: &Target,
        shell: &mut Shell,
        now: Instant,
        cursor: bool,
        panes: &mut Panes,
    ) -> Painted {
        self.elements_of(output, target, shell, now, cursor, None, panes)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the output, what it shows and what it is drawn in"
    )]
    fn elements_of(
        &mut self,
        output: &Output,
        target: &Target,
        shell: &mut Shell,
        now: Instant,
        cursor: bool,
        blackout: Option<&[WindowId]>,
        panes: &mut Panes,
    ) -> Painted {
        let mut painted = render::output_elements(
            &mut self.renderer,
            &self.assets,
            output,
            target,
            shell,
            now,
            cursor,
            blackout,
        );
        let drawn_panels = glass::panels(shell, output);
        let pictured: Vec<Pictured<'_>> = shell
            .leaving
            .iter()
            .filter_map(|leaving| {
                let (glass, surface) = leaving.glass.as_ref()?;
                Some(Pictured {
                    id: leaving.snapshot.id(),
                    glass,
                    surface: *surface,
                    size: leaving.snapshot.pose().frame.size,
                })
            })
            .chain(drawn_panels.iter().map(|panel| Pictured {
                id: *panel.id,
                glass: &panel.glass,
                surface: Point::default(),
                size: panel.size,
            }))
            .collect();
        let before = painted.elements.len();
        glass::frost(
            &mut self.renderer,
            (output, target),
            &shell.glazed,
            &pictured,
            painted.wallpaper,
            target.color(shell.desktop.look.wallpaper.primary),
            shell.desktop.glass_clarity,
            panes,
            &mut painted.elements,
        );
        painted.wallpaper += painted.elements.len() - before;
        let scale = Scale::from(output.current_scale().fractional_scale());
        let size = output.current_transform().transform_size(
            output
                .current_mode()
                .map(|mode| mode.size)
                .unwrap_or_default(),
        );
        if matches!(shell.pick, Some((Pick::Color, _)))
            && output_area(output).to_f64().contains(shell.pointer)
            && let Some(loupe) = loupe::element(
                &mut self.renderer,
                &painted.without_cursor(),
                pixel_under(output, shell.pointer),
                size,
                scale,
            )
        {
            // Under the cursor, over all else.
            painted.elements.insert(painted.cursor.end, loupe);
            painted.wallpaper += 1;
        }
        if let Some(view) = shell.text_loupe_view(output, now)
            && let Some(loupe) = loupe::text_elements(
                &mut self.renderer,
                &self.assets,
                &painted.without_cursor(),
                view,
                &shell.text_loupe.card,
                (output_area(output).loc, scale),
                target,
                (&shell.desktop.look, shell.desktop.glass),
            )
        {
            // Under the cursor, over all else.
            let at = painted.cursor.end;
            painted.wallpaper += loupe.len();
            painted.elements.splice(at..at, loupe);
        }
        painted
    }

    /// An output as `elements` draw it, from scratch, into a texture of its
    /// logical size at its scale, not turned as the output is: to be drawn
    /// over it as an element.
    pub fn output_texture(
        &mut self,
        output: &Output,
        target: &Target,
        clear: [f32; 4],
        elements: Vec<OutputElement>,
    ) -> Option<Texture> {
        let scale = output.current_scale().fractional_scale();
        let size = output_area(output)
            .size
            .to_f64()
            .to_physical(scale)
            .to_i32_round();
        // HDR in eight bits would band.
        let fourcc = if *target == Target::SDR {
            Fourcc::Abgr8888
        } else {
            Fourcc::Abgr16161616f
        };
        let texture = renderer::texture_of(&mut self.renderer, fourcc, (size.w, size.h))
            .inspect_err(|error| tracing::warn!("no texture for a picture of an output: {error}"))
            .ok()?;
        scene::draw_into(
            &mut self.renderer,
            &texture,
            elements,
            size,
            Transform::Normal,
            clear,
        )
        .inspect_err(|error| tracing::warn!("could not picture an output: {error}"))
        .ok()?;
        Some(texture)
    }

    /// An output as `elements` draw it, from scratch, into memory, and the
    /// `region` of it read back.
    pub fn output_image(
        &mut self,
        output: &Output,
        clear: [f32; 4],
        elements: Vec<OutputElement>,
        region: Rectangle<i32, Physical>,
    ) -> Option<Image> {
        let size = output.current_mode()?.size;
        let transform = output.current_transform();
        let texture = renderer::texture(&mut self.renderer, (size.w, size.h)).ok()?;
        scene::draw_into(
            &mut self.renderer,
            &texture,
            elements,
            transform.transform_size(size),
            transform,
            clear,
        )
        .ok()?;
        renderer::read(&mut self.renderer, &texture, region).ok()
    }

    /// Hands each picture of `output` waiting for a frame what `painted`
    /// shows, or the same without the cursor. Pictures are SDR: of an
    /// output drawn in another `target`, they are drawn again.
    pub fn hand_out(
        &mut self,
        captures: &mut Vec<Capture>,
        output: &Output,
        target: &Target,
        shell: &mut Shell,
        now: Instant,
        painted: &Painted,
    ) {
        if captures.is_empty() {
            return;
        }
        let primary = shell.desktop.look.wallpaper.primary;
        let clear = [primary[0], primary[1], primary[2], 1.0];
        let kept_out = shell.blacks_out(output).then(|| shell.kept_out());
        // With the cursor and without; frosted afresh, so that no glass
        // shows a window blurred that the capture shows black.
        let mut blacked: [Option<Painted>; 2] = [None, None];
        let mut in_sdr: [Option<Painted>; 2] = [None, None];
        let sdr = &Target::SDR;
        for capture in captures.drain(..) {
            let shown = if let Some(kept_out) = kept_out.as_ref().filter(|_| !capture.as_shown) {
                blacked[usize::from(capture.cursor)].get_or_insert_with(|| {
                    let panes = &mut Panes::default();
                    let cursor = capture.cursor;
                    self.elements_of(output, sdr, shell, now, cursor, Some(kept_out), panes)
                })
            } else if target != sdr {
                in_sdr[usize::from(capture.cursor)].get_or_insert_with(|| {
                    let panes = &mut Panes::default();
                    self.output_elements(output, sdr, shell, now, capture.cursor, panes)
                })
            } else {
                painted
            };
            let elements = if capture.cursor {
                shown.elements.clone()
            } else {
                shown.without_cursor()
            };
            match capture.into {
                CaptureInto::Memory { region, done } => done(
                    self.output_image(output, clear, elements, region)
                        .ok_or("the frame could not be read back"),
                ),
                CaptureInto::Buffer(copy) => {
                    // Drawn as the output shows it at `now`.
                    let drawn = self
                        .copy(&copy.buffer, &copy.seen, elements, clear)
                        .map(|drawn| {
                            drawn.map(|drawn| Drawn {
                                shown: now,
                                ..drawn
                            })
                        });
                    (copy.done)(drawn);
                }
            }
        }
    }
}

fn largest_scale(shell: &Shell) -> f64 {
    shell
        .outputs
        .iter()
        .map(|output| output.current_scale().fractional_scale())
        .fold(1.0, f64::max)
}

fn allocator_on(node: DrmNode) -> anyhow::Result<GbmAllocator<DrmDeviceFd>> {
    let path = node
        .dev_path()
        .ok_or_else(|| anyhow!("the render node has no path"))?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    let device = GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file))))
        .with_context(|| format!("allocating on {}", path.display()))?;
    Ok(GbmAllocator::new(device, GbmBufferFlags::RENDERING))
}

fn first_render_node() -> anyhow::Result<DrmNode> {
    let mut paths: Vec<_> = std::fs::read_dir("/dev/dri")
        .context("listing /dev/dri")?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("renderD"))
        })
        .collect();
    paths.sort();
    paths
        .iter()
        .find_map(|path| DrmNode::from_path(path).ok())
        .ok_or_else(|| anyhow!("no GPU with a render node"))
}
