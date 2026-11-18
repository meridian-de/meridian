//! The buffers a canvas is drawn into, shared with the compositor or in
//! shared memory.

use std::{
    fs::File,
    io,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::fs::FileExt,
    },
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use drm_fourcc::DrmFourcc;
use meridian_renderer::geometry::{Buffer, Physical, Rectangle, Size};
use meridian_vulkan::{Region, Renderer, Texture, VulkanError};
use rustix::fs::MemfdFlags;
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_shm,
    },
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::Flags as DmabufFlags;

use super::{CanvasBuffer, DrawError, MOST_BUFFERS, Memory, OwnCanvas, presented};
use crate::display::Heard;

impl OwnCanvas {
    pub(super) fn copy_behind(
        &self,
        renderer: &mut Renderer,
        target: &Texture,
        file: &File,
        count: u64,
    ) -> Result<(), DrawError> {
        let (width, height) = target.size();
        let size = Size::<i32, Physical>::from((width.cast_signed(), height.cast_signed()));
        let whole = vec![Rectangle::<i32, Buffer>::from_size(Size::from((
            size.w, size.h,
        )))];
        let behind = self
            .history
            .borrow()
            .since(count)
            .filter(|_| count > 0)
            .unwrap_or(whole);
        let (top, bottom) = behind.iter().fold((size.h, 0), |(top, bottom), rect| {
            (top.min(rect.loc.y), bottom.max(rect.loc.y + rect.size.h))
        });
        let (top, bottom) = (top.clamp(0, size.h), bottom.clamp(0, size.h));
        if bottom > top {
            let readback = renderer.read(
                target,
                Region {
                    x: 0,
                    y: top.cast_unsigned(),
                    width,
                    height: (bottom - top).cast_unsigned(),
                },
            )?;
            let stride = u64::from(width) * 4;
            file.write_all_at(readback.stored()?, u64::from(top.cast_unsigned()) * stride)?;
        }
        Ok(())
    }

    pub(super) fn attach(
        &self,
        buffer: &mut CanvasBuffer,
        damage: &[Rectangle<i32, Physical>],
        fence: Option<BorrowedFd<'_>>,
    ) {
        self.sync(buffer, fence);
        buffer.busy.store(true, Ordering::Relaxed);
        self.surface.attach(Some(&buffer.buffer), 0, 0);
        for rect in damage {
            self.surface
                .damage_buffer(rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
        }
        self.framed.ask(&self.surface, &self.drawing.handle);
        if let (Some((presentation, clock)), Some(aiming)) =
            (&self.drawing.bound.presentation, self.aiming.take())
            && let Some(&clock) = clock.get()
        {
            presented::ask(
                (presentation, clock),
                &self.surface,
                &self.drawing.handle,
                aiming,
                &self.presented,
            );
        }
        self.attached.set(true);
    }

    fn sync(&self, buffer: &mut CanvasBuffer, fence: Option<BorrowedFd<'_>>) {
        let drawing = &*self.drawing;
        let synced = {
            let explicit = drawing.explicit.borrow();
            explicit
                .as_ref()
                .zip(buffer.release.as_mut())
                .map(|(explicit, release)| {
                    let mut synced = self.synced.borrow_mut();
                    let synced = synced
                        .get_or_insert_with(|| explicit.surface(&self.surface, &drawing.handle));
                    explicit.sync(synced, release, fence)
                })
        };
        match synced {
            Some(Ok(())) => return,
            Some(Err(error)) => {
                tracing::warn!("dmabufs are synced by their fences: {error}");
                drawing.explicit.replace(None);
            }
            None => {}
        }
        if let Some(synced) = self.synced.take() {
            synced.destroy();
        }
        buffer.release = None;
    }

    pub(super) fn free_buffer(
        &self,
        buffers: &mut Vec<CanvasBuffer>,
        renderer: &mut Renderer,
        size: (i32, i32),
    ) -> Result<usize, DrawError> {
        let free = CanvasBuffer::free;
        // Buffers of a size no longer drawn are kept until this size has
        // one free, each a memory to take in the meantime.
        if buffers
            .iter()
            .any(|buffer| buffer.size == size && free(buffer))
        {
            buffers.retain(|buffer| buffer.size == size || !free(buffer));
        }
        if let Some(at) = buffers
            .iter()
            .position(|buffer| buffer.size == size && free(buffer))
        {
            return Ok(at);
        }
        // The oldest buffer of another size let go of gives up its memory,
        // where the driver lets an image of the new size take it.
        let replaced = buffers.iter().position(free).map(|at| buffers.remove(at));
        let reusing = replaced.as_ref().and_then(|buffer| match &buffer.memory {
            Memory::Shared(texture) => Some(texture),
            Memory::Shm(_) => None,
        });
        // Past the most, the oldest let go of goes first.
        while buffers.len() >= MOST_BUFFERS {
            let Some(oldest) = buffers.iter().position(free) else {
                break;
            };
            buffers.remove(oldest);
        }
        let shared = self.shared_buffer(renderer, size, reusing).transpose();
        let buffer = match shared {
            Some(Ok(buffer)) => buffer,
            Some(Err(error)) => {
                tracing::warn!("canvases are drawn into shared memory: {error}");
                self.drawing.shareable.borrow_mut().clear();
                self.shm_buffer(size)?
            }
            None => self.shm_buffer(size)?,
        };
        buffers.push(buffer);
        Ok(buffers.len() - 1)
    }

    fn shared_buffer(
        &self,
        renderer: &mut Renderer,
        (width, height): (i32, i32),
        reusing: Option<&Texture>,
    ) -> Result<Option<CanvasBuffer>, VulkanError> {
        let drawing = &*self.drawing;
        let shareable = drawing.shareable.borrow();
        let Some(dmabuf) = drawing
            .bound
            .dmabuf
            .as_ref()
            .filter(|_| !shareable.is_empty())
        else {
            return Ok(None);
        };
        let fourcc = DrmFourcc::Argb8888 as u32;
        let (texture, exported) = renderer.export_dmabuf(
            fourcc,
            (width.cast_unsigned(), height.cast_unsigned()),
            &shareable,
            reusing,
        )?;
        let params = dmabuf.create_params(&drawing.handle, ());
        for (plane, &(offset, stride)) in (0..).zip(&exported.planes) {
            params.add(
                exported.file.as_fd(),
                plane,
                offset,
                stride,
                (exported.modifier >> 32) as u32,
                (exported.modifier & 0xffff_ffff) as u32,
            );
        }
        let busy = Arc::new(AtomicBool::new(false));
        let buffer = params.create_immed(
            width,
            height,
            fourcc,
            DmabufFlags::empty(),
            &drawing.handle,
            Arc::clone(&busy),
        );
        params.destroy();
        let release = drawing.explicit.borrow().as_ref().and_then(|explicit| {
            explicit
                .release(&drawing.handle)
                .inspect_err(|error| tracing::warn!("a dmabuf is synced by its fences: {error}"))
                .ok()
        });
        Ok(Some(CanvasBuffer {
            buffer,
            memory: Memory::Shared(texture),
            size: (width, height),
            busy,
            release,
            count: 0,
        }))
    }

    fn shm_buffer(&self, size: (i32, i32)) -> Result<CanvasBuffer, DrawError> {
        let drawing = &*self.drawing;
        let shm = drawing.bound.shm.as_ref().ok_or(DrawError::NoShm)?;
        let (width, height) = size;
        let stride = width.checked_mul(4);
        let length = stride.and_then(|stride| stride.checked_mul(height));
        let (Some(stride), Some(length)) = (stride, length) else {
            return Err(DrawError::TooLarge(
                width.cast_unsigned(),
                height.cast_unsigned(),
                120,
            ));
        };
        let file = File::from(
            rustix::fs::memfd_create("canvas", MemfdFlags::CLOEXEC).map_err(io::Error::from)?,
        );
        file.set_len(u64::from(length.cast_unsigned()))?;
        let pool = shm.create_pool(file.as_fd(), length, &drawing.handle, ());
        let busy = Arc::new(AtomicBool::new(false));
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Argb8888,
            &drawing.handle,
            Arc::clone(&busy),
        );
        pool.destroy();
        Ok(CanvasBuffer {
            buffer,
            memory: Memory::Shm(file),
            size,
            busy,
            release: None,
            count: 0,
        })
    }
}

impl CanvasBuffer {
    fn free(&self) -> bool {
        match &self.release {
            Some(release) => release.given_back(),
            None => !self.busy.load(Ordering::Relaxed),
        }
    }
}

impl Drop for CanvasBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

impl Dispatch<WlBuffer, Arc<AtomicBool>> for Heard {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        busy: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            busy.store(false, Ordering::Relaxed);
        }
    }
}
