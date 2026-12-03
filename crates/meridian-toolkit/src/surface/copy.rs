//! Copies of a surface's canvas for another surface.

use std::{
    fs::File,
    io,
    os::{fd::AsFd, unix::fs::FileExt},
    sync::{Arc, PoisonError},
    time::Instant,
};

use meridian_canvas::Edit;
use rustix::fs::MemfdFlags;
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{wl_buffer::WlBuffer, wl_shm, wl_surface::WlSurface},
};

#[cfg(feature = "own-drawing")]
use super::Canvas;
use super::{CopyError, CopySurface, CopyTold, Painted, Showing};
use crate::{
    display::{Display, Heard},
    image::Pixels,
    protocol::{meridian_canvas_copy_v1, meridian_canvas_copy_v1::MeridianCanvasCopyV1},
    seat::Input,
    view::Cursor,
};

pub(super) enum Copying {
    Asked {
        object: MeridianCanvasCopyV1,
        buffer: WlBuffer,
        file: File,
        pixels: (u32, u32, u32),
        told: CopyTold,
    },
    #[cfg(feature = "own-drawing")]
    Drawn(Option<Result<Pixels, CopyError>>),
}

impl CopySurface {
    pub(crate) fn new(display: &Display, size: (u32, u32), scale: u32) -> Self {
        let mut painted = Painted::new(display);
        painted.paint_shown(false);
        Self {
            painted,
            size,
            scale,
            copying: None,
        }
    }

    pub(crate) fn sized(&self) -> ((u32, u32), u32) {
        (self.size, self.scale)
    }

    pub(crate) fn asked(&self) -> bool {
        self.copying.is_some()
    }

    pub(crate) fn copy(&mut self) -> Result<(), CopyError> {
        let (width, height) = self.size;
        let too_large = || CopyError::TooLarge {
            width,
            height,
            scale: self.scale,
        };
        let pixels = |side: u32| {
            u32::try_from(
                (u64::from(side) * u64::from(self.scale))
                    .div_ceil(120)
                    .max(1),
            )
            .map_err(|_| too_large())
        };
        let (shown_width, shown_height) = (pixels(width)?, pixels(height)?);
        let stride = shown_width.checked_mul(4).ok_or_else(too_large)?;
        let (Ok(pool_length), Ok(buffer_width), Ok(buffer_height), Ok(row)) = (
            i32::try_from(u64::from(stride) * u64::from(shown_height)),
            i32::try_from(shown_width),
            i32::try_from(shown_height),
            i32::try_from(stride),
        ) else {
            return Err(too_large());
        };
        #[cfg(feature = "own-drawing")]
        if let Some(Canvas::Own(canvas)) = &self.painted.canvas {
            let drawn = canvas
                .pixels(self.scale, self.size)
                .map_err(|error| CopyError::Undrawn(error.to_string()));
            self.copying = Some(Copying::Drawn(Some(drawn)));
            self.painted.display.shared().heard.borrow_mut().changed = true;
            return Ok(());
        }
        let display = &self.painted.display;
        let shared = display.shared();
        let canvas = self.painted.compositor(2).ok_or(CopyError::NotCopied)?;
        let pictures = shared.pictures.borrow();
        let shm = pictures.shm.as_ref().ok_or(CopyError::NoShm)?;
        let file = rustix::fs::memfd_create("copy", MemfdFlags::CLOEXEC)
            .map(File::from)
            .map_err(io::Error::from)
            .and_then(|file| {
                file.set_len(pool_length.unsigned_abs().into())
                    .map(|()| file)
            })
            .map_err(|error| CopyError::NoMemory(Arc::new(error)))?;
        let pool = shm.create_pool(file.as_fd(), pool_length, &pictures.handle, ());
        let buffer = pool.create_buffer(
            0,
            buffer_width,
            buffer_height,
            row,
            wl_shm::Format::Argb8888,
            &pictures.handle,
            (),
        );
        pool.destroy();
        let told = Arc::default();
        let object = canvas.copy(&buffer, 0, 0, self.scale, &shared.handle, Arc::clone(&told));
        display.flush();
        self.copying = Some(Copying::Asked {
            object,
            buffer,
            file,
            pixels: (shown_width, shown_height, stride),
            told,
        });
        Ok(())
    }

    pub(crate) fn take_copied(&mut self) -> Option<Result<Pixels, CopyError>> {
        let (file, (width, height, stride), told) = match self.copying.as_mut()? {
            Copying::Asked {
                file, pixels, told, ..
            } => (file, *pixels, told),
            #[cfg(feature = "own-drawing")]
            Copying::Drawn(drawn) => return drawn.take(),
        };
        let told = told.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        Some(told.and_then(|()| {
            let mut bytes = vec![0; stride as usize * height as usize];
            file.read_exact_at(&mut bytes, 0)
                .map_err(|error| CopyError::Unread(Arc::new(error)))?;
            Ok(Pixels {
                width,
                height,
                stride,
                bytes,
            })
        }))
    }
}

impl Drop for Copying {
    fn drop(&mut self) {
        #[cfg_attr(
            not(feature = "own-drawing"),
            expect(
                irrefutable_let_patterns,
                reason = "only Asked exists without own-drawing"
            )
        )]
        if let Self::Asked { object, buffer, .. } = self {
            object.destroy();
            buffer.destroy();
        }
    }
}

impl Showing for CopySurface {
    fn size(&self) -> Option<(u32, u32)> {
        Some(self.size)
    }

    fn closed(&self) -> bool {
        false
    }

    fn pending(&self) -> bool {
        false
    }

    fn take_settled(&self) -> Vec<u32> {
        std::mem::take(&mut self.painted.told().settled)
    }

    fn take_input(&self) -> Vec<(Input, Instant)> {
        Vec::new()
    }

    fn put_back(&self, _: Vec<(Input, Instant)>) {}

    fn edit(&self, edits: &[Edit]) {
        self.painted.edit(edits, |_| {});
    }

    fn take_frame(&self) -> bool {
        self.painted.take_frame()
    }

    fn await_frame(&self) {
        self.painted.await_frame();
    }

    fn wl_surface(&self) -> &WlSurface {
        &self.painted.surface
    }

    fn want_cursor(&self, _: Option<Cursor>) {}
}

impl Dispatch<MeridianCanvasCopyV1, CopyTold> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianCanvasCopyV1,
        event: meridian_canvas_copy_v1::Event,
        told: &CopyTold,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let copied = match event {
            meridian_canvas_copy_v1::Event::Done => Ok(()),
            meridian_canvas_copy_v1::Event::Failed { reason } => Err(CopyError::Refused(reason)),
            _ => return,
        };
        *told.lock().unwrap_or_else(PoisonError::into_inner) = Some(copied);
        heard.changed = true;
    }
}
