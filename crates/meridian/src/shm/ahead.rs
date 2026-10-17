//! Buffers in memory read for the GPU as they are committed, on a thread of
//! their own: a large one read as a frame is drawn holds the frame back by
//! milliseconds. Its commit waits for the read, as a commit of a buffer on
//! the GPU waits for the GPU to draw it.

use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use calloop::{LoopHandle, channel};
use meridian_vulkan::{Region, Staged, Texture};
use tracing::{debug, warn};
use wayland_server::{
    Client, Resource,
    backend::ObjectId,
    protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
};

use super::buffer_of;
use crate::{
    compositor::{
        Barrier, BufferAssignment, Cacheable, Damage, SurfaceAttributes, SurfaceData, add_blocker,
        add_pre_commit_hook, with_states,
    },
    geometry::{Buffer, Rectangle, Size},
    state::State,
};

/// The fewest bytes read ahead: fewer are read sooner as the frame is drawn
/// than handed to the thread, the loop woken again once read.
const LEAST: usize = 1 << 20;

/// How lately a surface was drawn for its buffers to be read ahead: a read
/// is kept until a frame draws it, and one out of sight would keep it in
/// memory the GPU reads from, maybe for good.
const DRAWN_WITHIN: Duration = Duration::from_secs(1);

type Job = Box<dyn FnOnce() + Send>;

/// The thread buffers are read ahead on, and how it tells the loop a read
/// is done: the client, and its surface for the pacing log.
pub struct Reader {
    jobs: mpsc::Sender<Job>,
    done: channel::Sender<(Client, u32)>,
}

impl Reader {
    /// Starts the thread, reads done heard on `handle`; none where it
    /// cannot be, buffers then read as frames are drawn.
    pub fn start(handle: &LoopHandle<'static, State>) -> Option<Self> {
        let (jobs, taken) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("shm reads".to_owned())
            .spawn(move || taken.into_iter().for_each(|job| job()))
            .inspect_err(|error| warn!("buffers in memory are read as frames are drawn: {error}"))
            .ok()?;
        let (done, heard) = channel::channel::<(Client, u32)>();
        handle
            .insert_source(heard, |event, (), state| {
                if let channel::Event::Msg((client, surface)) = event {
                    state
                        .backend
                        .log_event("read", format_args!("surface={surface}"));
                    crate::compositor::blocker_cleared(state, &client);
                }
            })
            .inspect_err(|error| warn!("buffers in memory are read as frames are drawn: {error}"))
            .ok()?;
        Some(Self { jobs, done })
    }
}

/// A buffer being read ahead: which, and what was read once it is.
pub struct Ahead {
    buffer: ObjectId,
    read: Mutex<Option<Read>>,
    done: Barrier,
}

impl Ahead {
    /// What was read of `buffer`, if it was.
    pub fn take(&self, buffer: &WlBuffer) -> Option<Read> {
        if buffer.id() != self.buffer || !self.done.is_signaled() {
            return None;
        }
        self.read
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl std::fmt::Debug for Ahead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ahead")
            .field("buffer", &self.buffer)
            .finish_non_exhaustive()
    }
}

/// Pixels read of a buffer, and where in it they are.
pub struct Read {
    pub staged: Staged,
    regions: Vec<Rectangle<i32, Buffer>>,
}

impl Read {
    /// Whether it makes the texture: into `reused`, where it holds every
    /// pixel `changed` since `reused` was last copied into, else anew, where
    /// it is all of the buffer. `changed` is none when too much changed to
    /// tell.
    pub fn makes(
        &self,
        reused: Option<&Texture>,
        changed: Option<&[Rectangle<i32, Buffer>]>,
    ) -> bool {
        match (reused, changed) {
            (Some(texture), Some(changed)) if self.staged.fits(texture) => {
                changed.iter().all(|rect| {
                    self.regions
                        .iter()
                        .any(|region| region.contains_rect(*rect))
                })
            }
            _ => self.staged.whole(),
        }
    }
}

/// What a commit read ahead of the buffer it attached: whether it attached
/// one, which a read goes with, and the read.
#[derive(Debug, Default)]
pub struct ReadAhead {
    attaches: bool,
    ahead: Option<Arc<Ahead>>,
    unapplied: Option<Unapplied>,
}

impl Cacheable for ReadAhead {
    fn commit(&mut self) -> Self {
        std::mem::take(self)
    }

    fn merge_into(self, into: &mut Self) {
        if self.attaches {
            *into = self;
        }
    }
}

/// Marks a read ahead whose commit is not applied yet: a surface has one at
/// most, so that a client committing faster than it is read has its
/// buffers read as frames are drawn instead of piling up in memory.
#[derive(Debug)]
struct Unapplied(Arc<AtomicBool>);

impl Drop for Unapplied {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Default)]
struct Unapplying(Arc<AtomicBool>);

#[derive(Default)]
struct Shape(Mutex<Option<(Size<i32, Buffer>, u32)>>);

/// The read ahead of the buffer the commit just applied attached, if one
/// was.
pub fn take_read_ahead(states: &SurfaceData) -> Option<Arc<Ahead>> {
    let mut part = states.cached_state.get::<ReadAhead>();
    let current = part.current();
    current.unapplied = None;
    current.ahead.take()
}

struct Finish {
    ahead: Arc<Ahead>,
    client: Client,
    surface: u32,
    done: channel::Sender<(Client, u32)>,
}

impl Drop for Finish {
    fn drop(&mut self) {
        self.ahead.done.signal();
        let _ = self.done.send((self.client.clone(), self.surface));
    }
}

struct ToRead {
    pixels: super::Reading,
    size: (u32, u32),
    fourcc: u32,
    stride: usize,
    regions: Vec<Rectangle<i32, Buffer>>,
}

impl State {
    pub(crate) fn read_buffers_ahead(surface: &WlSurface) {
        add_pre_commit_hook(surface, |state, surface| {
            let (Some(reader), Some(client)) = (&state.shm_reader, surface.client()) else {
                return;
            };
            let Some((ahead, reading)) = with_states(surface, ahead_of) else {
                return;
            };
            add_blocker(surface, ahead.done.clone());
            let reads = state.backend.gpu().renderer.stager();
            let finish = Finish {
                ahead,
                client,
                surface: surface.id().protocol_id(),
                done: reader.done.clone(),
            };
            let job: Job = Box::new(move || {
                let ToRead {
                    mut pixels,
                    size,
                    fourcc,
                    stride,
                    regions,
                } = reading;
                let areas: Vec<Region> = regions
                    .iter()
                    .map(|rect| Region {
                        x: rect.loc.x.max(0).cast_unsigned(),
                        y: rect.loc.y.max(0).cast_unsigned(),
                        width: rect.size.w.max(0).cast_unsigned(),
                        height: rect.size.h.max(0).cast_unsigned(),
                    })
                    .collect();
                match reads.stage(&mut pixels, fourcc, size, stride, &areas) {
                    Ok(staged) => {
                        *finish
                            .ahead
                            .read
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) =
                            Some(Read { staged, regions });
                    }
                    // Read again as the frame is drawn, where the error is
                    // dealt with.
                    Err(error) => debug!("a buffer in memory was not read ahead: {error}"),
                }
            });
            // A job not taken ends its read as it is dropped.
            let _ = reader.jobs.send(job);
        });
    }
}

fn ahead_of(states: &SurfaceData) -> Option<(Arc<Ahead>, ToRead)> {
    let mut part = states.cached_state.get::<ReadAhead>();
    // What a commit refused before this one left.
    *part.pending() = ReadAhead::default();
    let mut attributes = states.cached_state.get::<SurfaceAttributes>();
    let attributes = attributes.pending();
    let buffer = match &attributes.buffer {
        Some(BufferAssignment::NewBuffer(buffer)) => Some(buffer),
        Some(BufferAssignment::Removed) => None,
        None => return None,
    };
    part.pending().attaches = true;
    let shm = buffer.and_then(buffer_of);
    let shape = shm.map(|shm| (shm.size(), shm.fourcc()));
    let last = std::mem::replace(
        &mut *states
            .data_map
            .get_or_insert(Shape::default)
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        shape,
    );
    let (buffer, shm) = buffer.zip(shm)?;
    let whole = Rectangle::from_size(shm.size());
    // Where surface damage lies in the buffer is up to state applied later.
    let regions = if last != shape
        || attributes
            .damage
            .iter()
            .any(|damage| matches!(damage, Damage::Surface(_)))
    {
        vec![whole]
    } else {
        attributes
            .damage
            .iter()
            .filter_map(|damage| match damage {
                Damage::Buffer(rect) => rect.intersection(whole),
                Damage::Surface(_) => None,
            })
            .collect()
    };
    let pixel = meridian_vulkan::format_of(shm.fourcc())?.bytes_per_pixel();
    let bytes: usize = regions
        .iter()
        .map(|rect| rect.size.w.max(0) as usize * rect.size.h.max(0) as usize * pixel)
        .sum();
    if bytes < LEAST
        || !Instant::now()
            .checked_sub(DRAWN_WITHIN)
            .is_some_and(|since| crate::scene::drawn_since(states, since))
    {
        return None;
    }
    let unapplying = &states.data_map.get_or_insert(Unapplying::default).0;
    if unapplying.swap(true, Ordering::AcqRel) {
        return None;
    }
    let ahead = Arc::new(Ahead {
        buffer: buffer.id(),
        read: Mutex::new(None),
        done: Barrier::new(false),
    });
    let pending = part.pending();
    pending.ahead = Some(Arc::clone(&ahead));
    pending.unapplied = Some(Unapplied(Arc::clone(unapplying)));
    let size = shm.size();
    let reading = ToRead {
        pixels: shm.pixels(),
        size: (size.w.unsigned_abs(), size.h.unsigned_abs()),
        fourcc: shm.fourcc(),
        stride: shm.stride(),
        regions,
    };
    Some((ahead, reading))
}
