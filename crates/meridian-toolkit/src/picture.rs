//! Pictures read from files: decoded by Meridian's picture loader, each in
//! a sandbox of its own, and handed to the compositor once, for the canvases
//! of the connection to draw for as long as one of them shows the picture.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::File,
    io::{self, Write},
    os::fd::AsFd,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

fn warn_decode_error(context: &str, error: &meridian_picture::LoadError, quiet: bool) {
    static WARNED_LOADER: AtomicBool = AtomicBool::new(false);
    if matches!(error, meridian_picture::LoadError::Loader { .. }) {
        if WARNED_LOADER.swap(true, Ordering::Relaxed) {
            tracing::debug!("cannot decode {context}: {error}");
        } else {
            tracing::warn!("cannot decode {context}: {error}");
        }
        return;
    }
    if quiet {
        tracing::debug!("cannot decode {context}: {error}");
    } else {
        tracing::warn!("cannot decode {context}: {error}");
    }
}

const MAX_IN_FLIGHT_PICTURES: usize = 4;
const MAX_CACHED_PICTURES: usize = 64;
/// Maximum decoded pixel bytes kept warm across unshown file pictures.
const MAX_CACHED_PICTURES_MEMORY: usize = 64 * 1024 * 1024;
const MAX_IN_FLIGHT_THUMBNAILS: usize = 4;
const MAX_CACHED_THUMBNAILS: usize = 128;
/// Maximum number of in-memory picture decoders running concurrently.
const MAX_IN_FLIGHT_BYTES_PICTURES: usize = 4;
/// Maximum number of unshown decoded in-memory pictures kept warm in LRU cache.
const MAX_CACHED_BYTES_PICTURES: usize = 64;
/// Maximum decoded pixel bytes kept warm across unshown in-memory pictures.
const MAX_CACHED_BYTES_MEMORY: usize = 64 * 1024 * 1024;
/// Maximum cached `Arc` pointer-to-digest entries before pruning dead weak refs.
const MAX_PTR_DIGEST_CACHE: usize = 256;

pub(crate) type BytesKey = (u64, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PathId(u64);

use meridian_canvas::ImageId;
use rustix::fs::MemfdFlags;
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{
        wl_buffer::WlBuffer,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
    },
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;

use crate::{
    display::{Canvases, Display, Heard, Shared},
    draw,
    image::Handed,
    protocol::meridian_canvas_image_v1::{self, MeridianCanvasImageV1},
};

pub(crate) struct Pictures {
    pub(crate) canvases: Canvases,
    pub(crate) shm: Option<WlShm>,
    pub(crate) dmabuf: Option<ZwpLinuxDmabufV1>,
    pub(crate) handle: QueueHandle<Heard>,
    shared: Weak<Shared>,
    next_path_id: u64,
    path_to_id: HashMap<PathBuf, PathId>,
    id_to_path: HashMap<PathId, (PathBuf, usize)>,
    kept: HashMap<PathId, Kept>,
    picture_queue: VecDeque<(PathId, Option<u32>, bool)>,
    picture_in_flight: usize,
    picture_lru: VecDeque<PathId>,
    picture_lru_memory: usize,
    largest: Option<u32>,
    pub(crate) picturing: HashMap<ImageId, Picturing>,
    next: u32,
    files: Option<Files>,
    thumbnails: HashMap<(PathId, u32), KeptThumb>,
    thumb_queue: VecDeque<(PathId, u32)>,
    thumb_in_flight: usize,
    thumb_lru: VecDeque<(PathId, u32)>,
    bytes_kept: HashMap<BytesKey, KeptBytes>,
    /// Fast pointer-to-digest cache avoiding repeated hashing of the same `Arc<[u8]>`.
    bytes_ptr_ids: HashMap<usize, (std::sync::Weak<[u8]>, BytesKey)>,
    bytes_queue: VecDeque<QueuedBytes>,
    bytes_in_flight: usize,
    bytes_lru: VecDeque<BytesKey>,
    bytes_lru_memory: usize,
}

type QueuedBytes = (BytesKey, Arc<[u8]>, Option<u32>, bool);
type DecodedPicture = (ImageId, (u32, u32));

struct KeptBytes {
    shown: usize,
    drawing: bool,
    side: Option<u32>,
    again: Option<meridian_loop::Task>,
    state: BytesState,
}

enum BytesState {
    Queued,
    Reading(#[expect(dead_code, reason = "held for cancellation on drop")] meridian_loop::Task),
    Read {
        id: ImageId,
        size: (u32, u32),
        memory: usize,
        object: Handed,
    },
    Unreadable,
}

struct KeptThumb {
    shown: usize,
    state: ThumbState,
}

enum ThumbState {
    Queued,
    Reading(#[expect(dead_code, reason = "held for cancellation on drop")] meridian_loop::Task),
    Read {
        id: ImageId,
        size: (u32, u32),
        object: Handed,
    },
    Unreadable,
}

struct Files {
    watch: meridian_files::Watch,
    _source: meridian_loop::Source,
}

struct Kept {
    shown: usize,
    picture: Picture,
    waiting: Vec<Ready>,
    generation: u64,
    drawn: usize,
    earlier: Vec<(u64, Handed, usize)>,
    again: Option<meridian_loop::Task>,
    drawing: bool,
    side: Option<u32>,
}

type Ready = Box<dyn FnOnce(bool)>;

pub(crate) struct Picturing {
    pub(crate) object: MeridianCanvasImageV1,
    pub(crate) ready: Box<dyn FnOnce(Option<crate::Image>)>,
}

enum Picture {
    Queued,
    Reading(#[expect(dead_code, reason = "held for its drop")] meridian_loop::Task),
    Read {
        id: ImageId,
        size: (u32, u32),
        memory: usize,
        object: Handed,
    },
    Unreadable,
}

impl Pictures {
    pub(crate) fn new(
        canvases: Canvases,
        (shm, dmabuf): (Option<WlShm>, Option<ZwpLinuxDmabufV1>),
        handle: QueueHandle<Heard>,
        shared: Weak<Shared>,
    ) -> Self {
        Self {
            canvases,
            shm,
            dmabuf,
            handle,
            shared,
            next_path_id: 0,
            path_to_id: HashMap::new(),
            id_to_path: HashMap::new(),
            kept: HashMap::new(),
            picture_queue: VecDeque::new(),
            picture_in_flight: 0,
            picture_lru: VecDeque::new(),
            picture_lru_memory: 0,
            largest: None,
            picturing: HashMap::new(),
            next: 0,
            files: None,
            thumbnails: HashMap::new(),
            thumb_queue: VecDeque::new(),
            thumb_in_flight: 0,
            thumb_lru: VecDeque::new(),
            bytes_kept: HashMap::new(),
            bytes_ptr_ids: HashMap::new(),
            bytes_queue: VecDeque::new(),
            bytes_in_flight: 0,
            bytes_lru: VecDeque::new(),
            bytes_lru_memory: 0,
        }
    }

    fn intern_retain(&mut self, path: &Path) -> PathId {
        if let Some(&id) = self.path_to_id.get(path) {
            if let Some((_, refs)) = self.id_to_path.get_mut(&id) {
                *refs += 1;
            }
            return id;
        }
        let id = PathId(self.next_path_id);
        self.next_path_id += 1;
        let owned = path.to_path_buf();
        self.path_to_id.insert(owned.clone(), id);
        self.id_to_path.insert(id, (owned, 1));
        id
    }

    fn intern_release(&mut self, id: PathId) {
        let remove = if let Some((_, refs)) = self.id_to_path.get_mut(&id) {
            *refs = refs.saturating_sub(1);
            *refs == 0
        } else {
            false
        };
        if remove && let Some((path, _)) = self.id_to_path.remove(&id) {
            self.path_to_id.remove(&path);
        }
    }

    fn path_of(&self, id: PathId) -> Option<&Path> {
        self.id_to_path.get(&id).map(|(path, _)| path.as_path())
    }

    fn claim_from_lru(&mut self, id: PathId) {
        let Some(kept) = self.kept.get(&id) else {
            return;
        };
        let prev_len = self.picture_lru.len();
        self.picture_lru.retain(|&cached| cached != id);
        if self.picture_lru.len() < prev_len
            && let Picture::Read { memory, .. } = kept.picture
        {
            self.picture_lru_memory = self.picture_lru_memory.saturating_sub(memory);
        }
    }

    fn shown(&mut self, before: &HashMap<PathId, u64>, now: &HashMap<PathId, u64>) {
        for (&id, &generation) in now {
            let became_shown = if let Some(kept) = self.kept.get_mut(&id) {
                let was_unshown = kept.shown == 0;
                let was_present = before.contains_key(&id);
                if !was_present {
                    kept.shown += 1;
                }
                if before.get(&id) != Some(&generation) && kept.generation == generation {
                    kept.drawn += 1;
                }
                !was_present && was_unshown
            } else {
                false
            };
            if became_shown {
                self.claim_from_lru(id);
            }
        }
        for (&id, &generation) in before {
            if now.get(&id) != Some(&generation) {
                self.undrawn(id, generation);
            }
            if !now.contains_key(&id) {
                self.let_go(id);
            }
        }
    }

    fn undrawn(&mut self, id: PathId, generation: u64) {
        let Some(kept) = self.kept.get_mut(&id) else {
            return;
        };
        if kept.generation == generation {
            kept.drawn = kept.drawn.saturating_sub(1);
            return;
        }
        let Some(at) = kept
            .earlier
            .iter()
            .position(|(earlier, ..)| *earlier == generation)
        else {
            return;
        };
        let surfaces = &mut kept.earlier[at].2;
        *surfaces = surfaces.saturating_sub(1);
        if *surfaces == 0 {
            kept.earlier.remove(at).1.destroy();
        }
    }

    fn let_go(&mut self, id: PathId) {
        let Some(kept) = self.kept.get_mut(&id) else {
            return;
        };
        kept.shown = kept.shown.saturating_sub(1);
        if kept.shown > 0 {
            return;
        }
        let cancelled_again = kept.again.take().is_some();
        self.picture_queue.retain(|&(queued, ..)| queued != id);
        match kept.picture {
            Picture::Read { memory, .. } => {
                if cancelled_again {
                    self.picture_in_flight = self.picture_in_flight.saturating_sub(1);
                    self.pump_pictures();
                }
                let prev_len = self.picture_lru.len();
                self.picture_lru.retain(|&cached| cached != id);
                if self.picture_lru.len() == prev_len {
                    self.picture_lru_memory = self.picture_lru_memory.saturating_add(memory);
                }
                self.picture_lru.push_back(id);
                self.evict_pictures();
            }
            Picture::Queued | Picture::Unreadable => {
                self.remove_picture(id);
            }
            Picture::Reading(_) => {
                self.remove_picture(id);
                self.picture_in_flight = self
                    .picture_in_flight
                    .saturating_sub(1 + usize::from(cancelled_again));
                self.pump_pictures();
            }
        }
    }

    fn remove_picture(&mut self, id: PathId) {
        let Some(kept) = self.kept.remove(&id) else {
            return;
        };
        if let Some(files) = &mut self.files
            && let Some((path, _)) = self.id_to_path.get(&id)
        {
            files.watch.forget(path);
        }
        if let Picture::Read { object, .. } = kept.picture {
            object.destroy();
        }
        for (_, object, _) in kept.earlier {
            object.destroy();
        }
        self.intern_release(id);
    }

    fn evict_pictures(&mut self) {
        while self.picture_lru.len() > MAX_CACHED_PICTURES
            || self.picture_lru_memory > MAX_CACHED_PICTURES_MEMORY
        {
            let Some(oldest) = self.picture_lru.pop_front() else {
                self.picture_lru_memory = 0;
                break;
            };
            if let Some(kept) = self.kept.get(&oldest)
                && kept.shown == 0
                && let Picture::Read { memory, .. } = kept.picture
            {
                self.picture_lru_memory = self.picture_lru_memory.saturating_sub(memory);
                self.remove_picture(oldest);
            }
        }
    }

    fn enqueue_picture(&mut self, id: PathId, side: Option<u32>, again: bool) {
        self.picture_queue
            .retain(|&(queued, _, queued_again)| !(queued == id && queued_again == again));
        self.picture_queue.push_back((id, side, again));
        self.pump_pictures();
    }

    fn pump_pictures(&mut self) {
        while self.picture_in_flight < MAX_IN_FLIGHT_PICTURES {
            let Some((id, side, again)) = self.picture_queue.pop_front() else {
                break;
            };
            let should_start = self.kept.get(&id).is_some_and(|kept| {
                if again {
                    matches!(kept.picture, Picture::Read { .. })
                } else {
                    matches!(kept.picture, Picture::Queued)
                }
            });
            if !should_start {
                continue;
            }
            let Some(path) = self.path_of(id).map(Path::to_path_buf) else {
                continue;
            };
            self.picture_in_flight += 1;
            let task = self.read(id, path, again, side);
            if let Some(kept) = self.kept.get_mut(&id) {
                if again {
                    if kept.again.replace(task).is_some() {
                        self.picture_in_flight = self.picture_in_flight.saturating_sub(1);
                    }
                } else {
                    kept.picture = Picture::Reading(task);
                }
            }
        }
    }

    fn shown_thumbnails(&mut self, before: &HashSet<(PathId, u32)>, now: &HashSet<(PathId, u32)>) {
        for &key in now {
            if !before.contains(&key)
                && let Some(kept) = self.thumbnails.get_mut(&key)
            {
                kept.shown += 1;
                self.thumb_lru.retain(|&cached| cached != key);
            }
        }
        for &key in before {
            if !now.contains(&key) {
                self.let_go_thumbnail(key);
            }
        }
    }

    fn remove_thumbnail(&mut self, key: (PathId, u32)) {
        let Some(kept) = self.thumbnails.remove(&key) else {
            return;
        };
        if let ThumbState::Read { object, .. } = kept.state {
            object.destroy();
        }
        self.intern_release(key.0);
    }

    fn let_go_thumbnail(&mut self, key: (PathId, u32)) {
        let Some(kept) = self.thumbnails.get_mut(&key) else {
            return;
        };
        kept.shown = kept.shown.saturating_sub(1);
        if kept.shown > 0 {
            return;
        }
        match kept.state {
            ThumbState::Queued => {
                self.remove_thumbnail(key);
                self.thumb_queue.retain(|&queued| queued != key);
            }
            ThumbState::Reading(_) => {
                self.remove_thumbnail(key);
                self.thumb_in_flight = self.thumb_in_flight.saturating_sub(1);
                self.pump_thumbnails();
            }
            ThumbState::Read { .. } => {
                self.thumb_lru.retain(|&cached| cached != key);
                self.thumb_lru.push_back(key);
                self.evict_thumbnails();
            }
            ThumbState::Unreadable => {
                self.remove_thumbnail(key);
            }
        }
    }

    fn evict_thumbnails(&mut self) {
        while self.thumb_lru.len() > MAX_CACHED_THUMBNAILS {
            let Some(oldest) = self.thumb_lru.pop_front() else {
                break;
            };
            if self
                .thumbnails
                .get(&oldest)
                .is_some_and(|kept| kept.shown == 0)
            {
                self.remove_thumbnail(oldest);
            }
        }
    }

    fn pump_thumbnails(&mut self) {
        while self.thumb_in_flight < MAX_IN_FLIGHT_THUMBNAILS {
            let Some(key) = self.thumb_queue.pop_front() else {
                break;
            };
            let Some(kept) = self.thumbnails.get(&key) else {
                continue;
            };
            if !matches!(kept.state, ThumbState::Queued) {
                continue;
            }
            let Some(path) = self.path_of(key.0).map(Path::to_path_buf) else {
                continue;
            };
            self.thumb_in_flight += 1;
            let task = self.read_thumbnail(key.0, path, key.1);
            if let Some(kept) = self.thumbnails.get_mut(&key) {
                kept.state = ThumbState::Reading(task);
            }
        }
    }

    fn read_thumbnail(&self, id: PathId, path: PathBuf, max_side: u32) -> meridian_loop::Task {
        let shared = self.shared.clone();
        meridian_loop::Task::start(async move {
            let decoded = decode(&path, Some(max_side), Some(max_side)).await;
            let Some(shared) = shared.upgrade() else {
                return;
            };
            {
                let mut pictures = shared.pictures.borrow_mut();
                pictures.thumb_in_flight = pictures.thumb_in_flight.saturating_sub(1);
                let key = (id, max_side);
                if pictures.thumbnails.contains_key(&key) {
                    let state = match decoded {
                        Ok(pixels) => match pictures.hand_over(&path, &pixels) {
                            Ok(Picture::Read {
                                id, size, object, ..
                            }) => ThumbState::Read { id, size, object },
                            Ok(_) => ThumbState::Unreadable,
                            Err(error) => {
                                tracing::debug!(
                                    "cannot hand thumbnail {} over: {error}",
                                    path.display()
                                );
                                ThumbState::Unreadable
                            }
                        },
                        Err(error) => {
                            warn_decode_error(
                                &format!("thumbnail {}", path.display()),
                                &error,
                                true,
                            );
                            ThumbState::Unreadable
                        }
                    };
                    if let Some(kept) = pictures.thumbnails.get_mut(&key) {
                        kept.state = state;
                    }
                }
                pictures.pump_thumbnails();
            }
            shared.heard.borrow_mut().changed = true;
            let display = Display(shared);
            display.flush();
            display.tell();
        })
    }

    fn request_thumbnail_key(
        &mut self,
        path: &Path,
        max_side: u32,
    ) -> Option<((PathId, u32), Option<DecodedPicture>)> {
        let side = max_side.max(1);
        let key = if let Some(&id) = self.path_to_id.get(path)
            && self.thumbnails.contains_key(&(id, side))
        {
            (id, side)
        } else {
            if self.shm.is_none() && matches!(self.canvases, Canvases::Compositor(_)) {
                return None;
            }
            let id = self.intern_retain(path);
            let key = (id, side);
            self.thumbnails.insert(
                key,
                KeptThumb {
                    shown: 0,
                    state: ThumbState::Queued,
                },
            );
            self.thumb_queue.push_back(key);
            self.pump_thumbnails();
            key
        };
        let decoded = match self.thumbnails.get(&key)?.state {
            ThumbState::Read { id, size, .. } => Some((id, size)),
            ThumbState::Queued | ThumbState::Reading(_) | ThumbState::Unreadable => None,
        };
        Some((key, decoded))
    }

    fn bytes_key(&mut self, bytes: &Arc<[u8]>) -> BytesKey {
        let ptr = Arc::as_ptr(bytes).cast::<()>() as usize;
        if let Some((weak, key)) = self.bytes_ptr_ids.get(&ptr)
            && weak.upgrade().is_some_and(|live| Arc::ptr_eq(&live, bytes))
        {
            return *key;
        }
        if self.bytes_ptr_ids.len() >= MAX_PTR_DIGEST_CACHE {
            self.bytes_ptr_ids
                .retain(|_, (weak, _)| weak.strong_count() > 0);
        }
        let key = (bytes_digest(bytes), bytes.len());
        self.bytes_ptr_ids.insert(ptr, (Arc::downgrade(bytes), key));
        key
    }

    fn shown_bytes(&mut self, before: &HashSet<BytesKey>, now: &HashSet<BytesKey>) {
        for &key in now {
            if !before.contains(&key)
                && let Some(kept) = self.bytes_kept.get_mut(&key)
            {
                let was_unshown = kept.shown == 0;
                kept.shown += 1;
                if was_unshown {
                    let prev_len = self.bytes_lru.len();
                    self.bytes_lru.retain(|&cached| cached != key);
                    if self.bytes_lru.len() < prev_len
                        && let BytesState::Read { memory, .. } = kept.state
                    {
                        self.bytes_lru_memory = self.bytes_lru_memory.saturating_sub(memory);
                    }
                }
            }
        }
        for &key in before {
            if !now.contains(&key) {
                self.let_go_bytes(key);
            }
        }
    }

    fn let_go_bytes(&mut self, key: BytesKey) {
        let Some(kept) = self.bytes_kept.get_mut(&key) else {
            return;
        };
        kept.shown = kept.shown.saturating_sub(1);
        if kept.shown > 0 {
            return;
        }
        let canceled_again = kept.again.take().is_some();
        let prev_queue_len = self.bytes_queue.len();
        self.bytes_queue.retain(|(queued, ..)| *queued != key);
        let pruned_again = self.bytes_queue.len() < prev_queue_len;
        match kept.state {
            BytesState::Read { memory, .. } => {
                if canceled_again || pruned_again {
                    kept.side = None;
                }
                if canceled_again {
                    self.bytes_in_flight = self.bytes_in_flight.saturating_sub(1);
                    self.pump_bytes_queue();
                }
                let prev_len = self.bytes_lru.len();
                self.bytes_lru.retain(|&cached| cached != key);
                if self.bytes_lru.len() == prev_len {
                    self.bytes_lru_memory = self.bytes_lru_memory.saturating_add(memory);
                }
                self.bytes_lru.push_back(key);
                self.evict_bytes();
            }
            BytesState::Queued | BytesState::Unreadable => {
                self.bytes_kept.remove(&key);
            }
            BytesState::Reading(_) => {
                self.bytes_kept.remove(&key);
                self.bytes_in_flight = self
                    .bytes_in_flight
                    .saturating_sub(1 + usize::from(canceled_again));
                self.pump_bytes_queue();
            }
        }
    }

    fn evict_bytes(&mut self) {
        while self.bytes_lru.len() > MAX_CACHED_BYTES_PICTURES
            || self.bytes_lru_memory > MAX_CACHED_BYTES_MEMORY
        {
            let Some(oldest) = self.bytes_lru.pop_front() else {
                self.bytes_lru_memory = 0;
                break;
            };
            if self
                .bytes_kept
                .get(&oldest)
                .is_some_and(|kept| kept.shown == 0)
                && let Some(kept) = self.bytes_kept.remove(&oldest)
                && let BytesState::Read { memory, object, .. } = kept.state
            {
                self.bytes_lru_memory = self.bytes_lru_memory.saturating_sub(memory);
                object.destroy();
            }
        }
    }

    fn enqueue_bytes(&mut self, key: BytesKey, bytes: Arc<[u8]>, side: Option<u32>, again: bool) {
        self.bytes_queue
            .retain(|(queued, _, _, queued_again)| !(*queued == key && *queued_again == again));
        self.bytes_queue.push_back((key, bytes, side, again));
        self.pump_bytes_queue();
    }

    fn pump_bytes_queue(&mut self) {
        while self.bytes_in_flight < MAX_IN_FLIGHT_BYTES_PICTURES {
            let Some((key, bytes, side, again)) = self.bytes_queue.pop_front() else {
                break;
            };
            let should_start = self.bytes_kept.get(&key).is_some_and(|kept| {
                if again {
                    matches!(kept.state, BytesState::Read { .. })
                } else {
                    matches!(kept.state, BytesState::Queued)
                }
            });
            if !should_start {
                continue;
            }
            self.bytes_in_flight += 1;
            let task = self.read_bytes(key, bytes, side, again);
            if let Some(kept) = self.bytes_kept.get_mut(&key) {
                if again {
                    if kept.again.replace(task).is_some() {
                        self.bytes_in_flight = self.bytes_in_flight.saturating_sub(1);
                    }
                } else {
                    kept.state = BytesState::Reading(task);
                }
            }
        }
    }

    fn read_bytes(
        &self,
        key: BytesKey,
        bytes: Arc<[u8]>,
        side: Option<u32>,
        again: bool,
    ) -> meridian_loop::Task {
        let (shared, largest) = (self.shared.clone(), self.largest);
        meridian_loop::Task::start(async move {
            let decoded = decode_bytes(bytes, largest, side).await;
            let Some(shared) = shared.upgrade() else {
                return;
            };
            {
                let mut pictures = shared.pictures.borrow_mut();
                pictures.bytes_in_flight = pictures.bytes_in_flight.saturating_sub(1);
                pictures.finish_bytes_decode(key, decoded, again);
                pictures.pump_bytes_queue();
            }
            shared.heard.borrow_mut().changed = true;
            let display = Display(shared);
            display.flush();
            display.tell();
        })
    }

    fn finish_bytes_decode(
        &mut self,
        key: BytesKey,
        decoded: Result<Pixels, meridian_picture::LoadError>,
        again: bool,
    ) {
        if !self.bytes_kept.contains_key(&key) {
            return;
        }
        let drawing = decoded.as_ref().is_ok_and(|pixels| pixels.drawing);
        let label = PathBuf::from(format!("memory:{:016x}", key.0));
        let next = match decoded {
            Ok(pixels) => {
                let memory = pixels.bytes.len();
                match self.hand_over(&label, &pixels) {
                    Ok(Picture::Read {
                        id, size, object, ..
                    }) => BytesState::Read {
                        id,
                        size,
                        memory,
                        object,
                    },
                    Ok(_) => BytesState::Unreadable,
                    Err(error) => {
                        tracing::warn!("cannot hand memory image {:016x} over: {error}", key.0);
                        BytesState::Unreadable
                    }
                }
            }
            Err(error) => {
                warn_decode_error(&format!("memory image {:016x}", key.0), &error, false);
                BytesState::Unreadable
            }
        };
        let Some(kept) = self.bytes_kept.get_mut(&key) else {
            if let BytesState::Read { object, .. } = next {
                object.destroy();
            }
            return;
        };
        if again {
            kept.again = None;
            if !matches!(next, BytesState::Read { .. }) {
                return;
            }
        }
        let next_memory = match next {
            BytesState::Read { memory, .. } => {
                kept.drawing = drawing;
                Some(memory)
            }
            _ => None,
        };
        let in_lru = kept.shown == 0 && self.bytes_lru.contains(&key);
        let old = std::mem::replace(&mut kept.state, next);
        if let BytesState::Read {
            memory: old_memory,
            object,
            ..
        } = old
        {
            if in_lru {
                self.bytes_lru_memory = self.bytes_lru_memory.saturating_sub(old_memory);
                if let Some(added) = next_memory {
                    self.bytes_lru_memory = self.bytes_lru_memory.saturating_add(added);
                }
            }
            object.destroy();
        }
        if in_lru {
            self.evict_bytes();
        }
    }

    fn request_bytes(
        &mut self,
        bytes: &Arc<[u8]>,
        room: (f32, f32),
        covering: bool,
    ) -> (BytesKey, Option<DecodedPicture>) {
        let key = self.bytes_key(bytes);
        if !self.bytes_kept.contains_key(&key) {
            if self.shm.is_none() && matches!(self.canvases, Canvases::Compositor(_)) {
                return (key, None);
            }
            let side = drawn_side(None, room, covering);
            self.bytes_kept.insert(
                key,
                KeptBytes {
                    shown: 0,
                    drawing: false,
                    side,
                    again: None,
                    state: BytesState::Queued,
                },
            );
            self.enqueue_bytes(key, Arc::clone(bytes), side, false);
        }
        let Some(kept) = self.bytes_kept.get_mut(&key) else {
            return (key, None);
        };
        let (id, size) = match kept.state {
            BytesState::Read { id, size, .. } => (id, size),
            BytesState::Queued | BytesState::Reading(_) | BytesState::Unreadable => {
                return (key, None);
            }
        };
        let asked = kept.side.unwrap_or(size.0.max(size.1));
        if kept.drawing
            && kept.again.is_none()
            && let Some(wanted) =
                drawn_side(Some(size), room, covering).filter(|&wanted| wanted > asked)
        {
            kept.side = Some(wanted);
            self.enqueue_bytes(key, Arc::clone(bytes), Some(wanted), true);
        }
        (key, Some((id, size)))
    }

    fn changed(&mut self, path: &Path) {
        let Some(&id) = self.path_to_id.get(path) else {
            return;
        };
        let Some(kept) = self.kept.get(&id) else {
            return;
        };
        if kept.shown == 0 {
            let cancelled = usize::from(matches!(kept.picture, Picture::Reading(_)))
                + usize::from(kept.again.is_some());
            self.claim_from_lru(id);
            self.picture_queue.retain(|&(queued, ..)| queued != id);
            self.remove_picture(id);
            if cancelled > 0 {
                self.picture_in_flight = self.picture_in_flight.saturating_sub(cancelled);
                self.pump_pictures();
            }
            return;
        }
        let read = matches!(kept.picture, Picture::Read { .. });
        let side = kept.side;
        if let Some(kept) = self.kept.get_mut(&id) {
            if !read {
                let was_reading = matches!(kept.picture, Picture::Reading(_));
                kept.picture = Picture::Queued;
                if was_reading {
                    self.picture_in_flight = self.picture_in_flight.saturating_sub(1);
                }
            } else if kept.again.take().is_some() {
                self.picture_in_flight = self.picture_in_flight.saturating_sub(1);
            }
        }
        self.enqueue_picture(id, side, read);
    }

    fn read(
        &self,
        id: PathId,
        path: PathBuf,
        again: bool,
        side: Option<u32>,
    ) -> meridian_loop::Task {
        let (shared, largest) = (self.shared.clone(), self.largest);
        meridian_loop::Task::start(async move {
            let decoded = decode(&path, largest, side).await;
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let (read, waiting) = shared
                .pictures
                .borrow_mut()
                .decoded(id, &path, decoded, again);
            shared.heard.borrow_mut().changed = true;
            let display = Display(shared);
            display.flush();
            for ready in waiting {
                ready(read);
            }
            display.tell();
        })
    }

    fn decoded(
        &mut self,
        id: PathId,
        path: &Path,
        decoded: Result<Pixels, meridian_picture::LoadError>,
        again: bool,
    ) -> (bool, Vec<Ready>) {
        self.picture_in_flight = self.picture_in_flight.saturating_sub(1);
        if !self.kept.contains_key(&id) {
            self.pump_pictures();
            return (false, Vec::new());
        }
        let drawing = decoded.as_ref().is_ok_and(|pixels| pixels.drawing);
        let picture = match decoded {
            Ok(pixels) => match self.hand_over(path, &pixels) {
                Ok(picture) => picture,
                Err(error) => {
                    tracing::warn!("cannot hand {} over: {error}", path.display());
                    Picture::Unreadable
                }
            },
            Err(error) => {
                warn_decode_error(&path.display().to_string(), &error, false);
                Picture::Unreadable
            }
        };
        let (read, waiting) = self.apply_decoded(id, picture, drawing, again);
        self.pump_pictures();
        (read, waiting)
    }

    fn apply_decoded(
        &mut self,
        id: PathId,
        picture: Picture,
        drawing: bool,
        again: bool,
    ) -> (bool, Vec<Ready>) {
        let read = matches!(picture, Picture::Read { .. });
        let Some(kept) = self.kept.get_mut(&id) else {
            if let Picture::Read { object, .. } = picture {
                object.destroy();
            }
            return (false, Vec::new());
        };
        if read {
            kept.drawing = drawing;
        }
        if !again {
            kept.picture = picture;
            return (read, std::mem::take(&mut kept.waiting));
        }
        kept.again = None;
        if !read {
            return (false, Vec::new());
        }
        if let Picture::Read { object, .. } = std::mem::replace(&mut kept.picture, picture) {
            if kept.drawn > 0 {
                kept.earlier.push((kept.generation, object, kept.drawn));
            } else {
                object.destroy();
            }
        }
        kept.generation += 1;
        kept.drawn = 0;
        (true, Vec::new())
    }

    fn ensure_kept(&mut self, path: &Path, side: Option<u32>) -> PathId {
        if let Some(&id) = self.path_to_id.get(path)
            && self.kept.contains_key(&id)
        {
            return id;
        }
        let unreadable = self.shm.is_none() && matches!(self.canvases, Canvases::Compositor(_));
        let picture = if unreadable {
            tracing::warn!("cannot hand {} over without wl_shm", path.display());
            Picture::Unreadable
        } else {
            Picture::Queued
        };
        let id = self.intern_retain(path);
        self.kept.insert(
            id,
            Kept {
                shown: 0,
                picture,
                waiting: Vec::new(),
                generation: 0,
                drawn: 0,
                earlier: Vec::new(),
                again: None,
                drawing: false,
                side,
            },
        );
        if !unreadable {
            self.follow(path);
            self.enqueue_picture(id, side, false);
        }
        id
    }

    fn read_ahead(
        &mut self,
        path: &Path,
        ready: impl FnOnce(bool) + 'static,
    ) -> (PathId, Option<(bool, impl FnOnce(bool) + 'static)>) {
        let id = self.ensure_kept(path, None);
        self.claim_from_lru(id);
        let kept = self.kept.get_mut(&id).expect("kept");
        kept.shown += 1;
        let immediate = match kept.picture {
            Picture::Queued | Picture::Reading(_) => {
                kept.waiting.push(Box::new(ready));
                None
            }
            Picture::Read { .. } => Some((true, ready)),
            Picture::Unreadable => Some((false, ready)),
        };
        (id, immediate)
    }

    fn request_picture(
        &mut self,
        path: &Path,
        room: (f32, f32),
        covering: bool,
    ) -> (PathId, u64, Option<DecodedPicture>) {
        let id = self.ensure_kept(path, drawn_side(None, room, covering));
        let kept = self.kept.get_mut(&id).expect("kept");
        let generation = kept.generation;
        let (image_id, size) = match kept.picture {
            Picture::Read { id, size, .. } => (id, size),
            Picture::Queued | Picture::Reading(_) | Picture::Unreadable => {
                return (id, generation, None);
            }
        };
        let asked = kept.side.unwrap_or(size.0.max(size.1));
        if kept.drawing
            && kept.again.is_none()
            && let Some(wanted) =
                drawn_side(Some(size), room, covering).filter(|&wanted| wanted > asked)
        {
            kept.side = Some(wanted);
            self.enqueue_picture(id, Some(wanted), true);
        }
        (id, generation, Some((image_id, size)))
    }

    fn follow(&mut self, path: &Path) {
        if self.files.is_none() {
            self.files = self.start_following();
        }
        if let Some(files) = &mut self.files
            && let Err(error) = files.watch.file(path)
        {
            tracing::debug!("{} is not watched: {error}", path.display());
        }
    }

    fn start_following(&self) -> Option<Files> {
        let watch = meridian_files::Watch::new()
            .inspect_err(|error| tracing::debug!("pictures' files are not watched: {error}"))
            .ok()?;
        let waited = watch
            .as_fd()
            .try_clone_to_owned()
            .inspect_err(|error| tracing::debug!("pictures' files are not watched: {error}"))
            .ok()?;
        let shared = self.shared.clone();
        let source = meridian_loop::readable(waited, move || {
            // The source goes with the watch, before what it is in.
            if let Some(shared) = shared.upgrade() {
                let mut pictures = shared.pictures.borrow_mut();
                let changed = pictures
                    .files
                    .as_mut()
                    .map(|files| files.watch.changes())
                    .unwrap_or_default();
                for path in changed.iter().filter(|path| path.exists()) {
                    pictures.changed(path);
                }
            }
            true
        })
        .inspect_err(|error| tracing::debug!("pictures' files are not watched: {error}"))
        .ok()?;
        Some(Files {
            watch,
            _source: source,
        })
    }

    pub(crate) fn next_handle(&mut self) -> io::Result<ImageId> {
        let next = self
            .next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("no image handles are left"))?;
        Ok(ImageId(std::mem::replace(&mut self.next, next)))
    }

    fn hand_over(&mut self, path: &Path, pixels: &Pixels) -> io::Result<Picture> {
        let (width, height, stride) = (pixels.width, pixels.height, pixels.stride);
        let manager = match &self.canvases {
            Canvases::Compositor(manager) => manager.clone(),
            #[cfg(feature = "own-drawing")]
            Canvases::Own(drawing) => {
                let drawing = Rc::clone(drawing);
                let id = self.next_handle()?;
                drawing
                    .image(id.0, (width, height), stride, &pixels.bytes)
                    .map_err(|error| io::Error::other(error.to_string()))?;
                return Ok(Picture::Read {
                    id,
                    size: (width, height),
                    memory: pixels.bytes.len(),
                    object: Handed::Own {
                        id: id.0,
                        drawing: Rc::downgrade(&drawing),
                        released: std::cell::RefCell::new(None),
                    },
                });
            }
        };
        let buffer = self.shm_buffer("picture", width, height, stride, &pixels.bytes)?;
        let id = self.next_handle()?;
        let object = manager.create_image(id.0, &buffer, &self.handle, path.to_owned());
        buffer.destroy();
        Ok(Picture::Read {
            id,
            size: (width, height),
            memory: pixels.bytes.len(),
            object: Handed::Compositor(object),
        })
    }

    pub(crate) fn shm_buffer(
        &self,
        name: &str,
        width: u32,
        height: u32,
        stride: u32,
        pixels: &[u8],
    ) -> io::Result<WlBuffer> {
        let shm = self
            .shm
            .as_ref()
            .ok_or_else(|| io::Error::other("no wl_shm"))?;
        let too_large = || io::Error::other(format!("{width}x{height} is too large"));
        let length =
            i32::try_from(u64::from(stride) * u64::from(height)).map_err(|_| too_large())?;
        let (Ok(shown_width), Ok(shown_height), Ok(row)) = (
            i32::try_from(width),
            i32::try_from(height),
            i32::try_from(stride),
        ) else {
            return Err(too_large());
        };
        let mut file = File::from(rustix::fs::memfd_create(name, MemfdFlags::CLOEXEC)?);
        file.set_len(length.unsigned_abs().into())?;
        // The last row can stop short of the stride.
        file.write_all(&pixels[..pixels.len().min(length.unsigned_abs() as usize)])?;
        let pool = shm.create_pool(file.as_fd(), length, &self.handle, ());
        let buffer = pool.create_buffer(
            0,
            shown_width,
            shown_height,
            row,
            wl_shm::Format::Argb8888,
            &self.handle,
            (),
        );
        pool.destroy();
        Ok(buffer)
    }
}

impl draw::Pictures for Pictures {
    fn picture(
        &mut self,
        path: &Path,
        room: (f32, f32),
        covering: bool,
    ) -> Option<(ImageId, (u32, u32))> {
        self.request_picture(path, room, covering).2
    }

    fn thumbnail(&mut self, path: &Path, max_side: u32) -> Option<(ImageId, (u32, u32))> {
        self.request_thumbnail_key(path, max_side)
            .and_then(|(_, decoded)| decoded)
    }

    fn picture_bytes(
        &mut self,
        bytes: &Arc<[u8]>,
        room: (f32, f32),
        covering: bool,
    ) -> Option<(ImageId, (u32, u32))> {
        self.request_bytes(bytes, room, covering).1
    }
}

fn bytes_digest(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn drawn_side(size: Option<(u32, u32)>, room: (f32, f32), covering: bool) -> Option<u32> {
    let longest = match size {
        Some((width, height)) if width > 0 && height > 0 => {
            let (width, height) = (width as f32, height as f32);
            let (across, down) = (room.0 / width, room.1 / height);
            let scale = if covering {
                across.max(down)
            } else {
                across.min(down)
            };
            width.max(height) * scale
        }
        _ => room.0.max(room.1),
    };
    (longest.round() >= 1.0).then(|| longest.round().min(u32::MAX as f32) as u32)
}

/// A picture read ahead of a surface showing it, kept read for as long as
/// this is held.
pub struct KeptPicture {
    id: PathId,
    shared: Weak<Shared>,
}

impl Display {
    /// Reads the picture in the file at `path` ahead of showing it, and
    /// tells `ready` whether it could be read once it is: at once, when it
    /// was read before. It stays read while what this returns is held, so
    /// a view showing it shows it from its first frame.
    pub fn read_picture(&self, path: &Path, ready: impl FnOnce(bool) + 'static) -> KeptPicture {
        let (id, read) = self.0.pictures.borrow_mut().read_ahead(path, ready);
        self.flush();
        if let Some((read, ready)) = read {
            ready(read);
        }
        KeptPicture {
            id,
            shared: Rc::downgrade(&self.0),
        }
    }
}

impl Display {
    /// Has every picture read from now on decoded at most `largest` pixels
    /// a side, scaled down by its loader: for a program that shows
    /// pictures others name, as large as they may be.
    pub fn limit_pictures(&self, largest: u32) {
        self.0.pictures.borrow_mut().largest = Some(largest);
    }
}

impl Display {
    /// How many pixels across and down the picture in the file at `path`
    /// is, once it is read, while a surface shows it or it is kept read.
    pub fn picture_size(&self, path: &Path) -> Option<(u32, u32)> {
        let pictures = self.0.pictures.borrow();
        let &id = pictures.path_to_id.get(path)?;
        match pictures.kept.get(&id)?.picture {
            Picture::Read { size, .. } => Some(size),
            Picture::Queued | Picture::Reading(_) | Picture::Unreadable => None,
        }
    }
}

impl Drop for KeptPicture {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.pictures.borrow_mut().let_go(self.id);
        }
    }
}

struct Pixels {
    width: u32,
    height: u32,
    stride: u32,
    bytes: Vec<u8>,
    drawing: bool,
}

async fn decode(
    path: &Path,
    largest: Option<u32>,
    side: Option<u32>,
) -> Result<Pixels, meridian_picture::LoadError> {
    let picture = meridian_picture::load_drawn(path, largest, side).await?;
    convert_decoded(picture).await
}

async fn decode_bytes(
    bytes: Arc<[u8]>,
    largest: Option<u32>,
    side: Option<u32>,
) -> Result<Pixels, meridian_picture::LoadError> {
    let picture = meridian_picture::load_bytes(bytes, largest, side).await?;
    convert_decoded(picture).await
}

async fn convert_decoded(
    picture: meridian_picture::Picture,
) -> Result<Pixels, meridian_picture::LoadError> {
    meridian_loop::off_thread(move || in_shared_memory_order(picture))
        .await
        .map_err(|_| {
            meridian_picture::LoadError::Handover(std::io::Error::other(
                "picture conversion panicked",
            ))
        })
}

fn in_shared_memory_order(mut picture: meridian_picture::Picture) -> Pixels {
    picture.premultiply();
    for pixel in picture.pixels.as_chunks_mut::<4>().0 {
        let [red, green, blue, alpha] = [pixel[0], pixel[1], pixel[2], pixel[3]];
        let ordered = if cfg!(target_endian = "little") {
            [blue, green, red, alpha]
        } else {
            [alpha, red, green, blue]
        };
        pixel.copy_from_slice(&ordered);
    }
    Pixels {
        width: picture.width,
        height: picture.height,
        stride: picture.width * 4,
        bytes: picture.pixels,
        drawing: picture.drawing,
    }
}

#[derive(Default)]
pub(crate) struct Shown {
    paths: HashMap<PathId, u64>,
    thumbnails: HashSet<(PathId, u32)>,
    bytes: HashSet<BytesKey>,
    asked_paths: HashMap<PathId, u64>,
    asked_thumbnails: HashSet<(PathId, u32)>,
    asked_bytes: HashSet<BytesKey>,
    shared: Weak<Shared>,
}

pub(crate) struct Asking<'a> {
    pictures: &'a mut Pictures,
    shown: &'a mut Shown,
    paths_changed: bool,
    thumbnails_changed: bool,
    bytes_changed: bool,
}

impl draw::Pictures for Asking<'_> {
    fn picture(
        &mut self,
        path: &Path,
        room: (f32, f32),
        covering: bool,
    ) -> Option<(ImageId, (u32, u32))> {
        let (id, generation, picture) = self.pictures.request_picture(path, room, covering);
        if let std::collections::hash_map::Entry::Vacant(entry) = self.shown.asked_paths.entry(id) {
            entry.insert(generation);
            if self.shown.paths.get(&id) != Some(&generation) {
                self.paths_changed = true;
            }
        }
        picture
    }

    fn thumbnail(&mut self, path: &Path, max_side: u32) -> Option<(ImageId, (u32, u32))> {
        let (key, picture) = self.pictures.request_thumbnail_key(path, max_side)?;
        if self.shown.asked_thumbnails.insert(key) && !self.shown.thumbnails.contains(&key) {
            self.thumbnails_changed = true;
        }
        picture
    }

    fn picture_bytes(
        &mut self,
        bytes: &Arc<[u8]>,
        room: (f32, f32),
        covering: bool,
    ) -> Option<(ImageId, (u32, u32))> {
        let (key, picture) = self.pictures.request_bytes(bytes, room, covering);
        if self.shown.asked_bytes.insert(key) && !self.shown.bytes.contains(&key) {
            self.bytes_changed = true;
        }
        picture
    }
}

impl Asking<'_> {
    pub(crate) fn finish(mut self, display: &Display) {
        let non_empty = self.commit();
        if non_empty && self.shown.shared.strong_count() == 0 {
            self.shown.shared = Rc::downgrade(&display.0);
        }
    }

    fn commit(&mut self) -> bool {
        if self.paths_changed || self.shown.asked_paths.len() != self.shown.paths.len() {
            self.pictures
                .shown(&self.shown.paths, &self.shown.asked_paths);
            std::mem::swap(&mut self.shown.paths, &mut self.shown.asked_paths);
        }
        if self.thumbnails_changed
            || self.shown.asked_thumbnails.len() != self.shown.thumbnails.len()
        {
            self.pictures
                .shown_thumbnails(&self.shown.thumbnails, &self.shown.asked_thumbnails);
            std::mem::swap(&mut self.shown.thumbnails, &mut self.shown.asked_thumbnails);
        }
        if self.bytes_changed || self.shown.asked_bytes.len() != self.shown.bytes.len() {
            self.pictures
                .shown_bytes(&self.shown.bytes, &self.shown.asked_bytes);
            std::mem::swap(&mut self.shown.bytes, &mut self.shown.asked_bytes);
        }
        !self.shown.paths.is_empty()
            || !self.shown.thumbnails.is_empty()
            || !self.shown.bytes.is_empty()
    }
}

impl Shown {
    pub(crate) fn begin<'a>(&'a mut self, pictures: &'a mut Pictures) -> Asking<'a> {
        self.asked_paths.clear();
        self.asked_thumbnails.clear();
        self.asked_bytes.clear();
        Asking {
            pictures,
            shown: self,
            paths_changed: false,
            thumbnails_changed: false,
            bytes_changed: false,
        }
    }
}

impl Shown {
    pub(crate) fn read(&self, display: &Display) -> bool {
        let pictures = display.shared().pictures.borrow();
        let full = self.paths.keys().all(|id| {
            !matches!(
                pictures.kept.get(id).map(|kept| &kept.picture),
                Some(Picture::Queued | Picture::Reading(_))
            )
        });
        let thumbs = self.thumbnails.iter().all(|key| {
            !matches!(
                pictures.thumbnails.get(key).map(|kept| &kept.state),
                Some(ThumbState::Queued | ThumbState::Reading(_))
            )
        });
        let bytes = self.bytes.iter().all(|key| {
            !matches!(
                pictures.bytes_kept.get(key).map(|kept| &kept.state),
                Some(BytesState::Queued | BytesState::Reading(_))
            )
        });
        full && thumbs && bytes
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        if self.paths.is_empty() && self.thumbnails.is_empty() && self.bytes.is_empty() {
            return;
        }
        if let Some(shared) = self.shared.upgrade() {
            let mut pictures = shared.pictures.borrow_mut();
            pictures.shown(&self.paths, &HashMap::new());
            pictures.shown_thumbnails(&self.thumbnails, &HashSet::new());
            pictures.shown_bytes(&self.bytes, &HashSet::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_read_premultiplied_in_the_order_shared_memory_takes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("half.png");
        let file = std::fs::File::create(&path).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 3, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&[0xFF, 0x80, 0x00, 0x80].repeat(6)))
            .unwrap();
        let pixels = zbus::block_on(decode(&path, None, None)).unwrap();
        assert_eq!((pixels.width, pixels.height), (3, 2));
        let pixel = &pixels.bytes[..4];
        let expected: [u8; 4] = if cfg!(target_endian = "little") {
            [0x00, 0x40, 0x80, 0x80]
        } else {
            [0x80, 0x80, 0x40, 0x00]
        };
        for (channel, expected) in pixel.iter().zip(expected) {
            assert!(channel.abs_diff(expected) <= 1, "{pixel:02x?}");
        }
    }

    #[test]
    fn a_picture_is_decoded_within_its_limit_and_from_files_alone() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("wide.png");
        let file = std::fs::File::create(&path).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 200, 100);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&[0xFF; 4].repeat(200 * 100)))
            .unwrap();
        let pixels = zbus::block_on(decode(&path, Some(32), None)).unwrap();
        assert_eq!((pixels.width, pixels.height, pixels.stride), (32, 16, 128));
        let pipe = directory.path().join("pipe.png");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            &pipe,
            rustix::fs::Mode::from_raw_mode(0o600),
        )
        .unwrap();
        assert!(matches!(
            zbus::block_on(decode(&pipe, Some(32), None)),
            Err(meridian_picture::LoadError::NotFile)
        ));
    }

    #[test]
    fn picture_bytes_decodes_in_memory_without_disk_file_and_enforces_limit() {
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 40, 20);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .and_then(|mut writer| {
                    writer.write_image_data(&[0xFF, 0x00, 0x80, 0xFF].repeat(800))
                })
                .unwrap();
        }
        let pixels = zbus::block_on(decode_bytes(Arc::from(png_bytes), Some(20), None)).unwrap();
        assert_eq!((pixels.width, pixels.height, pixels.stride), (20, 10, 80));

        // Corrupt bytes return an error without panicking.
        assert!(zbus::block_on(decode_bytes(Arc::from(&b"not an image"[..]), None, None)).is_err());

        // Oversized input is rejected before invoking the loader.
        let oversized: Arc<[u8]> = vec![0_u8; 64 * 1024 * 1024 + 1].into();
        assert!(matches!(
            zbus::block_on(decode_bytes(oversized, None, None)),
            Err(meridian_picture::LoadError::Refused(_))
        ));
    }

    fn test_pictures() -> (meridian_loop::Loop, Connection, Pictures) {
        use wayland_client::Proxy;

        let event_loop = meridian_loop::Loop::new().expect("event loop");
        let (client, _server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let connection = Connection::from_socket(client).expect("wayland connection");
        let weak = connection.backend().downgrade();
        let canvases = Canvases::Compositor(
            crate::protocol::meridian_canvas_manager_v1::MeridianCanvasManagerV1::inert(
                weak.clone(),
            ),
        );
        let shm = Some(WlShm::inert(weak));
        let queue = connection.new_event_queue::<Heard>();
        let pictures = Pictures::new(canvases, (shm, None), queue.handle(), Weak::new());
        (event_loop, connection, pictures)
    }

    fn insert_read_vector(
        pictures: &mut Pictures,
        connection: &Connection,
        bytes: &Arc<[u8]>,
        side: u32,
        memory: usize,
    ) -> BytesKey {
        use wayland_client::Proxy;

        let key = pictures.bytes_key(bytes);
        let id = pictures.next_handle().expect("image handle");
        let object = Handed::Compositor(MeridianCanvasImageV1::inert(
            connection.backend().downgrade(),
        ));
        pictures.bytes_kept.insert(
            key,
            KeptBytes {
                shown: 1,
                drawing: true,
                side: Some(side),
                again: None,
                state: BytesState::Read {
                    id,
                    size: (side, side),
                    memory,
                    object,
                },
            },
        );
        key
    }

    #[test]
    fn let_go_bytes_releases_again_slot_and_prunes_queue() {
        let (_event_loop, connection, mut pictures) = test_pictures();
        for index in 0..5_u8 {
            let bytes: Arc<[u8]> = Arc::from([index; 8]);
            let key = insert_read_vector(&mut pictures, &connection, &bytes, 32, 1024);
            let _ = pictures.request_bytes(&bytes, (128.0, 128.0), false);
            assert!(
                pictures.bytes_kept[&key].again.is_some(),
                "vector re-decode {index} should start immediately"
            );
            pictures.let_go_bytes(key);
            assert_eq!(
                pictures.bytes_in_flight, 0,
                "canceling in-flight re-decode {index} must release its slot"
            );
        }

        let mut active_keys = Vec::new();
        for index in 10..14_u8 {
            let bytes: Arc<[u8]> = Arc::from([index; 8]);
            let key = insert_read_vector(&mut pictures, &connection, &bytes, 32, 1024);
            let _ = pictures.request_bytes(&bytes, (128.0, 128.0), false);
            active_keys.push(key);
        }
        assert_eq!(pictures.bytes_in_flight, MAX_IN_FLIGHT_BYTES_PICTURES);

        let queued_bytes: Arc<[u8]> = Arc::from([20_u8; 8]);
        let queued_key = insert_read_vector(&mut pictures, &connection, &queued_bytes, 32, 1024);
        let _ = pictures.request_bytes(&queued_bytes, (128.0, 128.0), false);
        assert!(pictures.bytes_queue.iter().any(|(q, ..)| *q == queued_key));
        pictures.let_go_bytes(queued_key);
        assert!(
            !pictures.bytes_queue.iter().any(|(q, ..)| *q == queued_key),
            "hiding an entry must prune its queued re-decode"
        );

        let waiting_bytes: Arc<[u8]> = Arc::from([21_u8; 8]);
        let waiting_key = insert_read_vector(&mut pictures, &connection, &waiting_bytes, 32, 1024);
        let _ = pictures.request_bytes(&waiting_bytes, (128.0, 128.0), false);
        pictures.let_go_bytes(active_keys[0]);
        assert!(
            pictures.bytes_kept[&waiting_key].again.is_some(),
            "releasing an active re-decode slot must pump queued work"
        );
    }

    #[test]
    fn request_bytes_deduplicates_queue_and_pump_decrements_replaced_again() {
        let (_event_loop, connection, mut pictures) = test_pictures();
        pictures.bytes_in_flight = MAX_IN_FLIGHT_BYTES_PICTURES;
        let bytes: Arc<[u8]> = Arc::from([30_u8; 8]);
        let key = insert_read_vector(&mut pictures, &connection, &bytes, 32, 1024);

        let _ = pictures.request_bytes(&bytes, (128.0, 128.0), false);
        let _ = pictures.request_bytes(&bytes, (256.0, 256.0), false);
        assert_eq!(
            pictures.bytes_queue.len(),
            1,
            "repeated re-decode requests must deduplicate bytes_queue"
        );
        assert_eq!(pictures.bytes_queue[0].2, Some(256));

        pictures.bytes_queue.clear();
        pictures.bytes_kept.get_mut(&key).expect("kept entry").again =
            Some(meridian_loop::Task::start(async {}));
        pictures.bytes_in_flight = 1;
        pictures
            .bytes_queue
            .push_back((key, Arc::clone(&bytes), Some(512), true));
        pictures.pump_bytes_queue();
        assert_eq!(
            pictures.bytes_in_flight, 1,
            "replacing an existing again task must not leak a decoder slot"
        );
    }

    #[test]
    fn finish_bytes_decode_adjusts_lru_memory_for_unshown_entry() {
        let (_event_loop, connection, mut pictures) = test_pictures();
        let bytes: Arc<[u8]> = Arc::from([40_u8; 8]);
        let key = insert_read_vector(&mut pictures, &connection, &bytes, 32, 1000);
        pictures.let_go_bytes(key);
        assert_eq!(pictures.bytes_lru_memory, 1000);

        pictures.finish_bytes_decode(
            key,
            Ok(Pixels {
                width: 20,
                height: 50,
                stride: 80,
                bytes: vec![0_u8; 4000],
                drawing: true,
            }),
            true,
        );
        let current_memory = match pictures.bytes_kept.get(&key).map(|kept| &kept.state) {
            Some(BytesState::Read { memory, .. }) => *memory,
            _ => unreachable!("cached read entry"),
        };
        assert_eq!(
            pictures.bytes_lru_memory, current_memory,
            "bytes_lru_memory must stay synchronized with cached Read entry memory"
        );

        pictures.shown_bytes(&HashSet::new(), &HashSet::from([key]));
        assert_eq!(
            pictures.bytes_lru_memory, 0,
            "reclaiming the entry from LRU must subtract its full current memory"
        );
    }

    fn insert_read_picture(
        pictures: &mut Pictures,
        connection: &Connection,
        path: &Path,
        size: (u32, u32),
        memory: usize,
        drawing: bool,
    ) -> PathId {
        use wayland_client::Proxy;

        let id = pictures.intern_retain(path);
        let image_id = pictures.next_handle().expect("image handle");
        let object = Handed::Compositor(MeridianCanvasImageV1::inert(
            connection.backend().downgrade(),
        ));
        pictures.kept.insert(
            id,
            Kept {
                shown: 0,
                picture: Picture::Read {
                    id: image_id,
                    size,
                    memory,
                    object,
                },
                waiting: Vec::new(),
                generation: 0,
                drawn: 0,
                earlier: Vec::new(),
                again: None,
                drawing,
                side: Some(size.0.max(size.1)),
            },
        );
        id
    }

    #[test]
    fn shown_steady_frames_preserve_counts_and_apply_generation_bumps() {
        use crate::draw::Pictures as _;

        let (_event_loop, connection, mut pictures) = test_pictures();
        let path_a = Path::new("/tmp/steady_a.png");
        let path_b = Path::new("/tmp/steady_b.png");
        let id_a = insert_read_picture(&mut pictures, &connection, path_a, (64, 64), 4096, false);
        let id_b = insert_read_picture(&mut pictures, &connection, path_b, (64, 64), 4096, false);

        let mut shown = Shown::default();
        {
            let mut asking = shown.begin(&mut pictures);
            assert!(asking.picture(path_a, (64.0, 64.0), false).is_some());
            assert!(asking.picture(path_b, (64.0, 64.0), false).is_some());
            assert!(asking.paths_changed);
            asking.commit();
        }
        assert_eq!(pictures.kept[&id_a].shown, 1);
        assert_eq!(pictures.kept[&id_a].drawn, 1);
        assert_eq!(pictures.kept[&id_b].shown, 1);
        assert_eq!(pictures.kept[&id_b].drawn, 1);

        // Steady frames with the same paths skip diffing and reuse scratch map capacity.
        let mut steady_capacity = 0;
        for frame in 0..5 {
            let mut asking = shown.begin(&mut pictures);
            assert!(asking.picture(path_a, (64.0, 64.0), false).is_some());
            assert!(asking.picture(path_b, (64.0, 64.0), false).is_some());
            assert!(!asking.paths_changed);
            asking.commit();
            if frame == 0 {
                steady_capacity = shown.asked_paths.capacity();
                assert!(steady_capacity >= 2);
            } else {
                assert_eq!(shown.asked_paths.capacity(), steady_capacity);
            }
        }
        assert_eq!(pictures.kept[&id_a].shown, 1);
        assert_eq!(pictures.kept[&id_a].drawn, 1);

        // Reloading path_a advances its generation and parks the previous object in `earlier`.
        let replacement = {
            use wayland_client::Proxy;
            let image_id = pictures.next_handle().expect("replacement handle");
            let object = Handed::Compositor(MeridianCanvasImageV1::inert(
                connection.backend().downgrade(),
            ));
            Picture::Read {
                id: image_id,
                size: (128, 128),
                memory: 16384,
                object,
            }
        };
        pictures.apply_decoded(id_a, replacement, false, true);
        assert_eq!(pictures.kept[&id_a].generation, 1);
        assert_eq!(pictures.kept[&id_a].earlier.len(), 1);
        assert_eq!(pictures.kept[&id_a].drawn, 0);

        // Drawing the next frame detects the generation change and retires the earlier object.
        {
            let mut asking = shown.begin(&mut pictures);
            assert!(asking.picture(path_a, (64.0, 64.0), false).is_some());
            assert!(asking.picture(path_b, (64.0, 64.0), false).is_some());
            assert!(asking.paths_changed);
            asking.commit();
        }
        assert_eq!(pictures.kept[&id_a].shown, 1);
        assert_eq!(pictures.kept[&id_a].drawn, 1);
        assert!(pictures.kept[&id_a].earlier.is_empty());
    }

    #[test]
    fn shown_retention_eviction_and_uninterning_stay_in_sync() {
        use crate::draw::Pictures as _;

        let (_event_loop, connection, mut pictures) = test_pictures();
        let path_a = Path::new("/tmp/evict_a.png");
        let path_b = Path::new("/tmp/evict_b.png");
        let half_cap = MAX_CACHED_PICTURES_MEMORY / 2 + 1024;
        let id_a = insert_read_picture(
            &mut pictures,
            &connection,
            path_a,
            (64, 64),
            half_cap,
            false,
        );
        let id_b = insert_read_picture(
            &mut pictures,
            &connection,
            path_b,
            (64, 64),
            half_cap,
            false,
        );

        let mut shown = Shown::default();
        {
            let mut asking = shown.begin(&mut pictures);
            assert!(asking.picture(path_a, (64.0, 64.0), false).is_some());
            asking.commit();
        }
        assert_eq!(pictures.kept[&id_a].shown, 1);
        assert!(pictures.picture_lru.is_empty());

        {
            let mut asking = shown.begin(&mut pictures);
            assert!(asking.picture(path_b, (64.0, 64.0), false).is_some());
            asking.commit();
        }
        assert_eq!(pictures.kept[&id_a].shown, 0);
        assert_eq!(pictures.kept[&id_b].shown, 1);
        assert_eq!(pictures.picture_lru_memory, half_cap);

        {
            let mut asking = shown.begin(&mut pictures);
            asking.commit();
        }
        assert!(!pictures.kept.contains_key(&id_a));
        assert!(!pictures.path_to_id.contains_key(path_a));
        assert!(!pictures.id_to_path.contains_key(&id_a));
        assert!(pictures.kept.contains_key(&id_b));
        assert_eq!(pictures.picture_lru_memory, half_cap);

        {
            let mut asking = shown.begin(&mut pictures);
            assert!(asking.picture(path_b, (64.0, 64.0), false).is_some());
            asking.commit();
        }
        assert_eq!(pictures.kept[&id_b].shown, 1);
        assert_eq!(pictures.picture_lru_memory, 0);
        assert!(pictures.picture_lru.is_empty());
    }

    #[test]
    fn shown_multi_size_picture_and_thumbnails_share_one_path_id() {
        use crate::draw::Pictures as _;

        let (_event_loop, connection, mut pictures) = test_pictures();
        let path = Path::new("/tmp/multi_size.svg");
        let id = insert_read_picture(&mut pictures, &connection, path, (32, 32), 2048, true);

        let mut shown = Shown::default();
        // Same path drawn at two sizes triggers a larger re-decode while tracking one PathId.
        // Two thumbnail sizes share that same PathId without duplicating path storage.
        {
            let mut asking = shown.begin(&mut pictures);
            assert!(asking.picture(path, (32.0, 32.0), false).is_some());
            assert!(asking.picture(path, (128.0, 128.0), false).is_some());
            let _ = asking.thumbnail(path, 64);
            let _ = asking.thumbnail(path, 128);
            asking.commit();
        }
        assert_eq!(shown.paths.len(), 1);
        assert_eq!(shown.thumbnails.len(), 2);
        assert_eq!(pictures.kept[&id].side, Some(128));
        assert!(pictures.kept[&id].again.is_some());
        assert_eq!(pictures.path_to_id.len(), 1);
        assert_eq!(pictures.id_to_path[&id].1, 3);

        // Steady frame with the same two thumbnails skips thumbnail diffing.
        {
            let mut asking = shown.begin(&mut pictures);
            assert!(asking.picture(path, (32.0, 32.0), false).is_some());
            let _ = asking.thumbnail(path, 64);
            let _ = asking.thumbnail(path, 128);
            assert!(!asking.paths_changed);
            assert!(!asking.thumbnails_changed);
            asking.commit();
        }

        // Drop one thumbnail size; the PathId stays interned for the remaining thumbnail and picture.
        {
            let mut asking = shown.begin(&mut pictures);
            assert!(asking.picture(path, (32.0, 32.0), false).is_some());
            let _ = asking.thumbnail(path, 64);
            asking.commit();
        }
        assert_eq!(shown.thumbnails.len(), 1);
        assert_eq!(pictures.id_to_path[&id].1, 2);
    }
}

wayland_client::delegate_noop!(Heard: ignore WlShm);
wayland_client::delegate_noop!(Heard: ignore WlShmPool);
wayland_client::delegate_noop!(Heard: ignore WlBuffer);
impl Dispatch<MeridianCanvasImageV1, PathBuf> for Heard {
    fn event(
        _: &mut Self,
        _: &MeridianCanvasImageV1,
        event: meridian_canvas_image_v1::Event,
        path: &PathBuf,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let meridian_canvas_image_v1::Event::Failed { reason } = event {
            tracing::warn!("the compositor cannot draw {}: {reason}", path.display());
        }
    }
}
