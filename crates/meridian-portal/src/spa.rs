//! A stream's buffers and the one stream event pipewire-rs has no builder
//! for, reached through PipeWire's C structures. Everything that
//! dereferences them is here.

#![expect(
    unsafe_code,
    reason = "PipeWire's buffers are C structures shared with the consumer"
)]

use std::{
    ffi::c_void,
    os::fd::RawFd,
    pin::Pin,
    ptr::{self, NonNull},
};

use pipewire::{
    spa::{self, sys as spa_sys},
    stream::Stream,
    sys as pw_sys,
};

/// One plane of a buffer, as the app is to find it.
pub struct Plane {
    /// One of the `SPA_DATA_` memory types.
    pub kind: u32,
    pub fd: RawFd,
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
    pub mappable: bool,
}

/// Where the pointer is over a frame, and its image when that is new.
pub enum Cursor<'a> {
    Hidden,
    Shown {
        position: (i32, i32),
        hotspot: (i32, i32),
        image: Option<CursorImage<'a>>,
    },
}

pub struct CursorImage<'a> {
    /// One of the `SPA_VIDEO_FORMAT_` formats.
    pub format: u32,
    pub size: (u32, u32),
    pub stride: i32,
    pub pixels: &'a [u8],
}

/// A buffer of a stream's, between the stream adding it and removing it.
pub struct RawBuffer {
    buffer: NonNull<pw_sys::pw_buffer>,
    dequeued: bool,
}

impl RawBuffer {
    /// # Safety
    /// `buffer` is one the stream handed to its `add_buffer` event, and
    /// this is dropped by the time the stream hands it to `remove_buffer`.
    pub unsafe fn new(buffer: *mut pw_sys::pw_buffer) -> Option<Self> {
        let buffer = NonNull::new(buffer)?;
        // SAFETY: the stream's buffer is valid until removed, per above.
        let spa = unsafe { buffer.as_ref().buffer };
        (!spa.is_null()).then_some(Self {
            buffer,
            dequeued: false,
        })
    }

    pub fn is(&self, buffer: NonNull<pw_sys::pw_buffer>) -> bool {
        self.buffer == buffer
    }

    fn spa(&mut self) -> &mut spa_sys::spa_buffer {
        // SAFETY: checked non-null when made, and valid while this is.
        unsafe { &mut *self.buffer.as_ref().buffer }
    }

    fn datas(&mut self) -> &mut [spa_sys::spa_data] {
        let spa = self.spa();
        if spa.datas.is_null() {
            return &mut [];
        }
        // SAFETY: PipeWire allocates `n_datas` of them with the buffer.
        unsafe { std::slice::from_raw_parts_mut(spa.datas, spa.n_datas as usize) }
    }

    fn metas(&mut self) -> &mut [spa_sys::spa_meta] {
        let spa = self.spa();
        if spa.metas.is_null() {
            return &mut [];
        }
        // SAFETY: as for the datas.
        unsafe { std::slice::from_raw_parts_mut(spa.metas, spa.n_metas as usize) }
    }

    /// The memory of the metadata of `kind`, as a `T` at its start, when
    /// the buffer has at least `size` bytes of it, aligned for a `T`.
    fn meta<T>(&mut self, kind: u32, size: usize) -> Option<(*mut T, usize)> {
        self.metas()
            .iter()
            .find(|meta| {
                meta.type_ == kind
                    && meta.size as usize >= size
                    && !meta.data.is_null()
                    && meta.data.cast::<T>().is_aligned()
            })
            .map(|meta| (meta.data.cast::<T>(), meta.size as usize))
    }

    /// The memory types the stream would take for the first plane, as a
    /// mask of `1 << SPA_DATA_` bits.
    pub fn data_types(&mut self) -> u32 {
        self.datas().first().map_or(0, |data| data.type_)
    }

    pub fn planes(&mut self) -> usize {
        self.datas().len()
    }

    /// False when the buffer has no plane at `index`.
    pub fn set_plane(&mut self, index: usize, plane: &Plane) -> bool {
        let Some(data) = self.datas().get_mut(index) else {
            return false;
        };
        data.type_ = plane.kind;
        data.flags = spa_sys::SPA_DATA_FLAG_READABLE
            | if plane.mappable {
                spa_sys::SPA_DATA_FLAG_MAPPABLE
            } else {
                0
            };
        data.fd = i64::from(plane.fd);
        data.mapoffset = 0;
        data.maxsize = plane.size;
        data.data = ptr::null_mut();
        // SAFETY: every data of the buffer comes with its chunk.
        if let Some(chunk) = unsafe { data.chunk.as_mut() } {
            chunk.offset = plane.offset;
            chunk.size = plane.size;
            chunk.stride = plane.stride;
            chunk.flags = 0;
        }
        true
    }

    /// How much of each plane a frame fills; none for a buffer that only
    /// carries news of the pointer.
    pub fn set_filled(&mut self, sizes: &[u32]) {
        for (index, data) in self.datas().iter_mut().enumerate() {
            // SAFETY: as in `set_plane`.
            if let Some(chunk) = unsafe { data.chunk.as_mut() } {
                chunk.size = sizes.get(index).copied().unwrap_or(0);
            }
        }
    }

    /// Takes the planes' descriptors back before the buffer goes, so that
    /// PipeWire does not close what it did not open.
    pub fn forget_planes(&mut self) {
        for data in self.datas() {
            data.fd = -1;
        }
    }

    pub fn set_transform(&mut self, transform: u32) {
        let kind = spa_sys::SPA_META_VideoTransform;
        let size = size_of::<spa_sys::spa_meta_videotransform>();
        if let Some((data, _)) = self.meta::<spa_sys::spa_meta_videotransform>(kind, size) {
            // SAFETY: the metadata is at least that large and aligned, per
            // `meta`.
            unsafe { (*data).transform = transform };
        }
    }

    /// What a frame changed, as x, y, width and height; a region with no
    /// size ends the list when there is room for one.
    pub fn set_damage(&mut self, changed: &[(i32, i32, u32, u32)]) {
        let region = size_of::<spa_sys::spa_meta_region>();
        let Some((data, size)) =
            self.meta::<spa_sys::spa_meta_region>(spa_sys::SPA_META_VideoDamage, region)
        else {
            return;
        };
        // SAFETY: the metadata holds `size / region` regions, aligned.
        let regions = unsafe { std::slice::from_raw_parts_mut(data, size / region) };
        let ending = [(0, 0, 0, 0)];
        for (slot, &(x, y, width, height)) in regions.iter_mut().zip(changed.iter().chain(&ending))
        {
            slot.region = spa_sys::spa_region {
                position: spa_sys::spa_point { x, y },
                size: spa_sys::spa_rectangle { width, height },
            };
        }
    }

    pub fn timeline(&mut self) -> Option<&mut spa_sys::spa_meta_sync_timeline> {
        let kind = spa_sys::SPA_META_SyncTimeline;
        let size = size_of::<spa_sys::spa_meta_sync_timeline>();
        let (data, _) = self.meta::<spa_sys::spa_meta_sync_timeline>(kind, size)?;
        // SAFETY: the metadata is at least that large and aligned, per
        // `meta`.
        Some(unsafe { &mut *data })
    }

    /// Whether the buffer carries the pointer; false if it has no room.
    pub fn set_cursor(&mut self, cursor: &Cursor) -> bool {
        let header = size_of::<spa_sys::spa_meta_cursor>();
        let bitmap = size_of::<spa_sys::spa_meta_bitmap>();
        let Some((meta, size)) =
            self.meta::<spa_sys::spa_meta_cursor>(spa_sys::SPA_META_Cursor, header + bitmap)
        else {
            return false;
        };
        let (position, hotspot, image) = match cursor {
            Cursor::Hidden => ((0, 0), (0, 0), None),
            Cursor::Shown {
                position,
                hotspot,
                image,
            } => (*position, *hotspot, image.as_ref()),
        };
        if image.is_some_and(|image| size < header + bitmap + image.pixels.len()) {
            return false;
        }
        let point = |(x, y): (i32, i32)| spa_sys::spa_point { x, y };
        // SAFETY: the metadata, aligned, has room for the header and a
        // bitmap, which is as aligned after it, and for the image's pixels
        // after them, checked above.
        unsafe {
            meta.write(spa_sys::spa_meta_cursor {
                id: 1,
                flags: 0,
                position: point(position),
                hotspot: point(hotspot),
                bitmap_offset: 0,
            });
            let hidden = matches!(cursor, Cursor::Hidden);
            if hidden || image.is_some() {
                // A bitmap with no image hides the pointer.
                (*meta).bitmap_offset = header as u32;
                let described = meta.byte_add(header).cast::<spa_sys::spa_meta_bitmap>();
                described.write(spa_sys::spa_meta_bitmap {
                    format: image.map_or(spa_sys::SPA_VIDEO_FORMAT_BGRA, |image| image.format),
                    size: image.map_or(
                        spa_sys::spa_rectangle {
                            width: 0,
                            height: 0,
                        },
                        |image| spa_sys::spa_rectangle {
                            width: image.size.0,
                            height: image.size.1,
                        },
                    ),
                    stride: image.map_or(0, |image| image.stride),
                    offset: if image.is_some() { bitmap as u32 } else { 0 },
                });
                if let Some(image) = image {
                    ptr::copy_nonoverlapping(
                        image.pixels.as_ptr(),
                        described.byte_add(bitmap).cast::<u8>(),
                        image.pixels.len(),
                    );
                }
            }
        }
        true
    }
}

/// The buffers of a stream, taken off it and given back.
pub struct Buffers<T> {
    held: Vec<(RawBuffer, T)>,
}

impl<T> Default for Buffers<T> {
    fn default() -> Self {
        Self { held: Vec::new() }
    }
}

impl<T> Buffers<T> {
    pub fn add(&mut self, buffer: RawBuffer, value: T) {
        self.held.push((buffer, value));
    }

    pub fn remove(&mut self, buffer: *mut pw_sys::pw_buffer) -> Option<(RawBuffer, T)> {
        let buffer = NonNull::new(buffer)?;
        let index = self.held.iter().position(|(held, _)| held.is(buffer))?;
        Some(self.held.swap_remove(index))
    }

    pub fn clear(&mut self) -> Vec<(RawBuffer, T)> {
        std::mem::take(&mut self.held)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<(&mut RawBuffer, &mut T)> {
        self.held
            .get_mut(index)
            .map(|(buffer, value)| (buffer, value))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&mut RawBuffer, &mut T)> {
        self.held.iter_mut().map(|(buffer, value)| (buffer, value))
    }

    /// Takes a buffer off `stream` to fill, by its place here; none when
    /// the app holds them all, or it is not one of these.
    pub fn dequeue(&mut self, stream: &Stream) -> Option<usize> {
        // SAFETY: the stream is live; the buffer only goes to `queue`.
        let buffer = NonNull::new(unsafe { stream.dequeue_raw_buffer() })?;
        let Some(index) = self.held.iter().position(|(held, _)| held.is(buffer)) else {
            // SAFETY: just dequeued from this very stream.
            unsafe { stream.queue_raw_buffer(buffer.as_ptr()) };
            return None;
        };
        self.held[index].0.dequeued = true;
        Some(index)
    }

    /// Gives the buffer at `index` back to `stream`, if it was taken off.
    pub fn queue(&mut self, stream: &Stream, index: usize) {
        if let Some((buffer, _)) = self.held.get_mut(index)
            && std::mem::take(&mut buffer.dequeued)
        {
            // SAFETY: dequeued from the stream these buffers belong to.
            unsafe { stream.queue_raw_buffer(buffer.buffer.as_ptr()) };
        }
    }
}

/// Listens for a stream's graph cycles being done.
pub struct TriggerDone {
    hook: Pin<Box<spa_sys::spa_hook>>,
    _events: Pin<Box<pw_sys::pw_stream_events>>,
    callback: NonNull<Box<dyn FnMut()>>,
}

unsafe extern "C" fn trigger_done(data: *mut c_void) {
    // SAFETY: the data is the callback, alive until the hook is removed.
    let callback = unsafe { &mut *data.cast::<Box<dyn FnMut()>>() };
    callback();
}

impl TriggerDone {
    pub fn listen(stream: &Stream, callback: impl FnMut() + 'static) -> Self {
        // SAFETY: both are plain C structures, valid when zeroed.
        let mut hook: Pin<Box<spa_sys::spa_hook>> = Box::pin(unsafe { std::mem::zeroed() });
        // SAFETY: as above.
        let mut events: pw_sys::pw_stream_events = unsafe { std::mem::zeroed() };
        events.version = pw_sys::PW_VERSION_STREAM_EVENTS;
        events.trigger_done = Some(trigger_done);
        let events = Box::pin(events);
        let callback: Box<Box<dyn FnMut()>> = Box::new(Box::new(callback));
        let callback = NonNull::from(Box::leak(callback));
        // SAFETY: the hook and the events are pinned, and they and the
        // callback outlive the listener, which is removed on drop.
        unsafe {
            pw_sys::pw_stream_add_listener(
                stream.as_raw_ptr(),
                hook.as_mut().get_unchecked_mut(),
                ptr::from_ref(events.as_ref().get_ref()),
                callback.as_ptr().cast(),
            );
        }
        Self {
            hook,
            _events: events,
            callback,
        }
    }
}

impl Drop for TriggerDone {
    fn drop(&mut self) {
        spa::utils::hook::remove(*self.hook);
        // SAFETY: leaked in `listen`, and no longer called once removed.
        drop(unsafe { Box::from_raw(self.callback.as_ptr()) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_not_aligned_for_what_it_holds_is_left_alone() {
        let mut room = [0u64; 8];
        for (offset, aligned) in [(0, true), (8, true), (4, false), (1, false)] {
            let data = room.as_mut_ptr().cast::<u8>().wrapping_add(offset);
            let mut metas = [
                spa_sys::spa_meta {
                    type_: spa_sys::SPA_META_SyncTimeline,
                    size: 24,
                    data: data.cast(),
                },
                spa_sys::spa_meta {
                    type_: spa_sys::SPA_META_VideoTransform,
                    size: 4,
                    data: data.wrapping_add(1).cast(),
                },
            ];
            // SAFETY: zeroed is a buffer with no metadata and no planes.
            let mut spa: spa_sys::spa_buffer = unsafe { std::mem::zeroed() };
            spa.n_metas = 2;
            spa.metas = metas.as_mut_ptr();
            // SAFETY: as above.
            let mut held: pw_sys::pw_buffer = unsafe { std::mem::zeroed() };
            held.buffer = &raw mut spa;
            // SAFETY: the buffer and what it points at outlive this one.
            let mut buffer = unsafe { RawBuffer::new(&raw mut held) }.expect("a buffer");
            assert_eq!(buffer.timeline().is_some(), aligned, "at {offset}");
            buffer.set_transform(3);
        }
        assert_eq!(room, [0; 8], "a transform one byte in is not written");
    }
}
