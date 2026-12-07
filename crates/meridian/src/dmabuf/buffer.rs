//! Buffers on the GPU shared through file descriptors, a client's or one
//! Meridian allocated, and the wait for the GPU to finish writing one.

use std::{
    fmt,
    fs::File,
    hash::{Hash, Hasher},
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::{Arc, Mutex, Weak},
};

use calloop::{
    EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory, generic::Generic,
};
use gbm::{BufferObject, BufferObjectFlags};
use meridian_kms::{
    Format, MOD_INVALID, MOD_LINEAR,
    drm::buffer::{DrmFourcc, DrmModifier},
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::geometry::{Buffer, Size};

/// A buffer on the GPU. Clones share it; two are equal when they are the
/// same buffer.
#[derive(Clone)]
pub struct Dmabuf(Arc<Shared>);

/// A dmabuf held without keeping it.
#[derive(Clone)]
pub struct WeakDmabuf(Weak<Shared>);

struct Shared {
    size: Size<i32, Buffer>,
    format: Format,
    y_inverted: bool,
    planes: Vec<Plane>,
    imported: Mutex<Option<meridian_vulkan::Texture>>,
}

#[derive(Debug)]
pub struct Plane {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

impl Dmabuf {
    /// A dmabuf of `planes`, none without any or with more than
    /// linux-dmabuf allows.
    pub fn new(
        size: Size<i32, Buffer>,
        format: Format,
        y_inverted: bool,
        planes: Vec<Plane>,
    ) -> Option<Self> {
        if planes.is_empty() || planes.len() > super::MAX_PLANES as usize {
            return None;
        }
        Some(Self(Arc::new(Shared {
            size,
            format,
            y_inverted,
            planes,
            imported: Mutex::new(None),
        })))
    }

    pub fn size(&self) -> Size<i32, Buffer> {
        self.0.size
    }

    pub fn format(&self) -> Format {
        self.0.format
    }

    /// Whether its rows go bottom first.
    pub fn y_inverted(&self) -> bool {
        self.0.y_inverted
    }

    pub fn planes(&self) -> &[Plane] {
        &self.0.planes
    }

    pub fn weak(&self) -> WeakDmabuf {
        WeakDmabuf(Arc::downgrade(&self.0))
    }

    pub fn set_imported(&self, texture: meridian_vulkan::Texture) {
        *self.0.imported.lock().expect("imported dmabuf") = Some(texture);
    }

    pub fn take_imported(&self) -> Option<meridian_vulkan::Texture> {
        self.0.imported.lock().expect("imported dmabuf").take()
    }

    /// Whether the GPU work queued on it is done: every plane's implicit
    /// fence is signaled, which polls as readable.
    pub fn written(&self) -> bool {
        self.0.planes.iter().all(|plane| readable(plane.fd.as_fd()))
    }

    /// A buffer of `size` in `fourcc`, laid out in one of `modifiers`.
    /// When the driver takes no modifiers, a linear buffer, or one laid out
    /// as it likes, stands in if `modifiers` allows it.
    ///
    /// # Errors
    /// When the buffer cannot be made, or shared.
    pub fn allocate(
        device: &gbm::Device<File>,
        (width, height): (u32, u32),
        fourcc: u32,
        modifiers: &[u64],
        usage: BufferObjectFlags,
    ) -> io::Result<Self> {
        let code = DrmFourcc::try_from(fourcc)
            .map_err(|_| io::Error::other(format!("no fourcc {fourcc:#x}")))?;
        let explicit = device.create_buffer_object_with_modifiers2::<()>(
            width,
            height,
            code,
            modifiers
                .iter()
                .map(|&modifier| DrmModifier::from(modifier)),
            usage,
        );
        let (bo, modifier) = match explicit {
            Ok(bo) => {
                let modifier = u64::from(bo.modifier());
                (bo, modifier)
            }
            Err(error) => {
                let Some((layout, modifier)) = implicit(modifiers) else {
                    return Err(error);
                };
                let bo = device.create_buffer_object(width, height, code, usage | layout)?;
                (bo, modifier)
            }
        };
        Self::exported(&bo, Format { fourcc, modifier })
    }

    fn exported(bo: &BufferObject<()>, format: Format) -> io::Result<Self> {
        let planes = (0..bo.plane_count().cast_signed())
            .map(|plane| {
                Ok(Plane {
                    fd: bo.fd_for_plane(plane).map_err(io::Error::other)?,
                    offset: bo.offset(plane),
                    stride: bo.stride_for_plane(plane),
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let size = Size::new(bo.width().cast_signed(), bo.height().cast_signed());
        Self::new(size, format, false, planes)
            .ok_or_else(|| io::Error::other(format!("{} planes", bo.plane_count())))
    }
}

fn implicit(modifiers: &[u64]) -> Option<(BufferObjectFlags, u64)> {
    if modifiers.contains(&MOD_LINEAR) {
        Some((BufferObjectFlags::LINEAR, MOD_LINEAR))
    } else if modifiers.contains(&MOD_INVALID) {
        Some((BufferObjectFlags::empty(), MOD_INVALID))
    } else {
        None
    }
}

fn readable(fd: BorrowedFd<'_>) -> bool {
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    matches!(poll(&mut fds, Some(&Timespec::default())), Ok(1))
}

impl PartialEq for Dmabuf {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Dmabuf {}

impl Hash for Dmabuf {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl fmt::Debug for Dmabuf {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Dmabuf")
            .field("size", &self.0.size)
            .field("format", &self.0.format)
            .field("planes", &self.0.planes.len())
            .finish_non_exhaustive()
    }
}

impl WeakDmabuf {
    pub fn is_gone(&self) -> bool {
        self.0.strong_count() == 0
    }

    pub fn has_imported(&self) -> bool {
        self.0
            .upgrade()
            .is_some_and(|shared| shared.imported.lock().expect("imported dmabuf").is_some())
    }

    pub fn drop_imported(&self) {
        if let Some(shared) = self.0.upgrade() {
            drop(shared.imported.lock().expect("imported dmabuf").take());
        }
    }
}

impl PartialEq for WeakDmabuf {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for WeakDmabuf {}

impl Hash for WeakDmabuf {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_ptr().hash(state);
    }
}

impl fmt::Debug for WeakDmabuf {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("WeakDmabuf")
    }
}

/// Fires once the GPU work queued on a dmabuf is done.
pub struct Written {
    dmabuf: Dmabuf,
    unwritten: Vec<(Generic<PlaneOf>, bool)>,
}

struct PlaneOf(Dmabuf, usize);

impl AsFd for PlaneOf {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.planes()[self.1].fd.as_fd()
    }
}

impl Written {
    /// Waits on the planes not written yet; none when all are.
    pub fn new(dmabuf: &Dmabuf) -> Option<Self> {
        let unwritten: Vec<_> = (0..dmabuf.planes().len())
            .filter(|&plane| !readable(dmabuf.planes()[plane].fd.as_fd()))
            .map(|plane| {
                let watched = Generic::new(
                    PlaneOf(dmabuf.clone(), plane),
                    Interest::READ,
                    Mode::OneShot,
                );
                (watched, false)
            })
            .collect();
        (!unwritten.is_empty()).then(|| Self {
            dmabuf: dmabuf.clone(),
            unwritten,
        })
    }
}

impl EventSource for Written {
    type Event = ();
    type Metadata = ();
    type Ret = io::Result<()>;
    type Error = io::Error;

    fn process_events<F>(
        &mut self,
        _: Readiness,
        _: Token,
        mut callback: F,
    ) -> io::Result<PostAction>
    where
        F: FnMut((), &mut ()) -> io::Result<()>,
    {
        // Any plane waking is a reason to look at them all.
        for (plane, written) in &mut self.unwritten {
            *written = readable(plane.get_ref().as_fd());
        }
        if !self.dmabuf.written() {
            return Ok(PostAction::Reregister);
        }
        callback((), &mut ())?;
        Ok(PostAction::Remove)
    }

    fn register(&mut self, poll: &mut Poll, tokens: &mut TokenFactory) -> calloop::Result<()> {
        self.unwritten
            .iter_mut()
            .try_for_each(|(plane, _)| plane.register(poll, tokens))
    }

    fn reregister(&mut self, poll: &mut Poll, tokens: &mut TokenFactory) -> calloop::Result<()> {
        let mut kept = Vec::with_capacity(self.unwritten.len());
        for (mut plane, written) in self.unwritten.drain(..) {
            if written {
                plane.unregister(poll)?;
            } else {
                plane.reregister(poll, tokens)?;
                kept.push((plane, false));
            }
        }
        self.unwritten = kept;
        Ok(())
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.unwritten
            .iter_mut()
            .try_for_each(|(plane, _)| plane.unregister(poll))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        rc::Rc,
        time::{Duration, Instant},
    };

    use calloop::EventLoop;
    use rustix::{io::write, pipe::pipe};

    use super::*;

    fn fence() -> (Plane, OwnedFd) {
        let (read, write) = pipe().expect("a pipe");
        let plane = Plane {
            fd: read,
            offset: 0,
            stride: 256,
        };
        (plane, write)
    }

    fn dmabuf(planes: Vec<Plane>) -> Option<Dmabuf> {
        let format = Format {
            fourcc: DrmFourcc::Argb8888 as u32,
            modifier: MOD_LINEAR,
        };
        Dmabuf::new(Size::new(64, 32), format, false, planes)
    }

    #[test]
    fn a_dmabuf_has_one_to_four_planes() {
        assert!(dmabuf(Vec::new()).is_none());
        let planes = |count| (0..count).map(|_| fence().0).collect();
        assert!(dmabuf(planes(4)).is_some());
        assert!(dmabuf(planes(5)).is_none());
    }

    #[test]
    fn dmabufs_are_the_same_only_when_they_are_one_buffer() {
        let one = dmabuf(vec![fence().0]).expect("a dmabuf");
        let other = dmabuf(vec![fence().0]).expect("a dmabuf");
        assert_eq!(one, one.clone());
        assert_ne!(one, other);
        let weak = one.weak();
        assert_eq!(weak, one.clone().weak());
        assert_ne!(weak, other.weak());
        assert!(!weak.is_gone());
        drop(one);
        assert!(weak.is_gone());
    }

    #[test]
    fn written_fires_once_every_plane_is_written() {
        let ((first, first_fence), (second, second_fence)) = (fence(), fence());
        let dmabuf = dmabuf(vec![first, second]).expect("a dmabuf");
        let mut events = EventLoop::<()>::try_new().expect("an event loop");
        let fired = Rc::new(Cell::new(0));
        let source = Written::new(&dmabuf).expect("unwritten");
        let counted = Rc::clone(&fired);
        events
            .handle()
            .insert_source(source, move |(), (), ()| {
                counted.set(counted.get() + 1);
                Ok(())
            })
            .expect("watched");
        let turn = |events: &mut EventLoop<()>| {
            events
                .dispatch(Some(Duration::from_millis(10)), &mut ())
                .expect("a turn");
        };
        turn(&mut events);
        write(&first_fence, b"1").expect("a write");
        turn(&mut events);
        // The plane written is no longer watched: nothing wakes the loop.
        let waited = Instant::now();
        turn(&mut events);
        assert!(waited.elapsed() >= Duration::from_millis(9));
        assert!(!dmabuf.written());
        assert_eq!(fired.get(), 0);
        write(&second_fence, b"1").expect("a write");
        turn(&mut events);
        turn(&mut events);
        assert!(dmabuf.written());
        assert_eq!(fired.get(), 1);
        assert!(Written::new(&dmabuf).is_none());
    }

    #[test]
    fn without_modifiers_a_buffer_is_laid_out_only_as_asked() {
        let linear = Some((BufferObjectFlags::LINEAR, MOD_LINEAR));
        assert_eq!(implicit(&[MOD_LINEAR]), linear);
        assert_eq!(implicit(&[MOD_INVALID, MOD_LINEAR]), linear);
        assert_eq!(
            implicit(&[MOD_INVALID]),
            Some((BufferObjectFlags::empty(), MOD_INVALID))
        );
        assert_eq!(implicit(&[0x0200_0000_0000_0001]), None);
    }

    #[test]
    fn a_linear_buffer_is_allocated_on_the_gpu() {
        let Some(node) = crate::backend::gpu::test_node() else {
            return;
        };
        let file = File::options()
            .read(true)
            .write(true)
            .open(node)
            .expect("the render node opens");
        let device = gbm::Device::new(file).expect("gbm on the render node");
        let fourcc = DrmFourcc::Argb8888 as u32;
        let dmabuf = Dmabuf::allocate(
            &device,
            (64, 32),
            fourcc,
            &[MOD_LINEAR],
            BufferObjectFlags::RENDERING,
        )
        .expect("a buffer");
        assert_eq!(
            (dmabuf.size(), dmabuf.format()),
            (
                Size::new(64, 32),
                Format {
                    fourcc,
                    modifier: MOD_LINEAR
                }
            )
        );
        assert_eq!(dmabuf.planes().len(), 1);
        assert!(dmabuf.planes()[0].stride >= 64 * 4);
        assert!(dmabuf.written());
    }
}
