//! Declarative background work that stays active while an [`App`](crate::App)
//! (or [`surface::Component`](crate::surface::Component)) lists it: timers,
//! D-Bus signal streams, watched files, and custom async sources.
//!
//! Return the active list from [`App::subscriptions`](crate::App::subscriptions)
//! (or [`surface::Component::subscriptions`](crate::surface::Component::subscriptions)).
//! After each update, the runtime starts added subscriptions, keeps matching
//! ones running, and cancels those omitted from the list. Identity is keyed by
//! `(data, builder function)` so changing `data` restarts the stream.
//!
//! ```
//! use std::time::Duration;
//! use meridian_toolkit::{Subscription, subscription};
//!
//! let ticks: Subscription<()> = subscription::every(Duration::from_secs(1)).map(|_| ());
//! let mapped: Subscription<u32> = ticks.map_with(1_u32, |step, ()| *step);
//! drop(mapped);
//! ```

use std::{
    any::{Any, TypeId},
    os::fd::AsFd,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

pub use futures_util::Stream;
use futures_util::StreamExt;

use crate::sender::{Sender, Task};

/// Work telling a component messages for as long as the component lists
/// it.
#[must_use]
pub struct Subscription<M> {
    identity: Identity,
    start: Box<dyn FnOnce(Sender<M>) -> Box<dyn Any>>,
}

struct Identity {
    made: Vec<TypeId>,
    data: Rc<dyn Data>,
}

impl PartialEq for Identity {
    fn eq(&self, other: &Self) -> bool {
        self.made == other.made && self.data.same(&*other.data)
    }
}

trait Data {
    fn same(&self, other: &dyn Data) -> bool;
    fn as_any(&self) -> &dyn Any;
}

impl<D: PartialEq + 'static> Data for D {
    fn same(&self, other: &dyn Data) -> bool {
        other.as_any().downcast_ref::<D>() == Some(self)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct MappedData<D>(Rc<dyn Data>, D);

impl<D: PartialEq + 'static> Data for MappedData<D> {
    fn same(&self, other: &dyn Data) -> bool {
        other
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|other| self.0.same(&*other.0) && self.1 == other.1)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A function named, or a closure that captures nothing: one whose type
/// is all there is of it, so that it can tell work apart.
const fn plain<F>() {
    const {
        assert!(
            size_of::<F>() == 0,
            "a subscription is made with a named function or a closure that captures nothing: \
             what it depends on goes in its data"
        );
    }
}

impl<M: 'static> Subscription<M> {
    /// Work that `start` begins with `data` and the component's sender,
    /// running until what it returns is dropped: a [`Task`], a
    /// [`Timer`](crate::Timer), a proxy's stream.
    pub fn new<D, R, F>(data: D, start: F) -> Self
    where
        D: Clone + PartialEq + 'static,
        R: 'static,
        F: Fn(D, Sender<M>) -> R + Copy + 'static,
    {
        plain::<F>();
        Self::made(TypeId::of::<F>(), data, start)
    }

    fn made<D, R>(made: TypeId, data: D, start: impl FnOnce(D, Sender<M>) -> R + 'static) -> Self
    where
        D: Clone + PartialEq + 'static,
        R: 'static,
    {
        let data = Rc::new(data);
        Self {
            identity: Identity {
                made: vec![made],
                data: Rc::clone(&data) as Rc<dyn Data>,
            },
            start: Box::new(move |sender| Box::new(start(D::clone(&data), sender))),
        }
    }

    /// The same work telling what `told` makes of its messages: for a part
    /// of a component that has messages of its own.
    pub fn map<N, F>(self, told: F) -> Subscription<N>
    where
        N: 'static,
        F: Fn(M) -> N + Copy + 'static,
    {
        plain::<F>();
        let Self {
            mut identity,
            start,
        } = self;
        identity.made.push(TypeId::of::<F>());
        Subscription {
            identity,
            start: Box::new(move |sender: Sender<N>| start(sender.map(told))),
        }
    }

    /// The same work, pairing extra `data` into the subscription identity so
    /// parameterized mappers (for example a room or tab id) stay distinct and
    /// restart whenever `data` changes.
    pub fn map_with<D, N, F>(self, data: D, told: F) -> Subscription<N>
    where
        D: Clone + PartialEq + 'static,
        N: 'static,
        F: Fn(&D, M) -> N + Copy + 'static,
    {
        plain::<F>();
        let Self {
            mut identity,
            start,
        } = self;
        identity.made.push(TypeId::of::<F>());
        identity.data = Rc::new(MappedData(identity.data, data.clone()));
        Subscription {
            identity,
            start: Box::new(move |sender: Sender<N>| {
                start(sender.map(move |message| told(&data, message)))
            }),
        }
    }
}

/// Tells the time every `period`.
pub fn every(period: Duration) -> Subscription<Instant> {
    Subscription::new(period, |period, sender| {
        meridian_loop::every(period, move || sender.send(Instant::now()))
    })
}

/// Tells each time the wall clock turns a whole minute, and whenever the
/// clock is set. It keeps to the wall clock across a suspend, which
/// [`every`] does not count.
pub fn each_minute() -> Subscription<()> {
    Subscription::new((), |(), sender| sender.each_minute(()))
}

/// Tells each item of the stream `make` makes of `data`: a bus's signals,
/// what a thread sends down a channel, a service's changes.
pub fn stream<D, S, F>(data: D, make: F) -> Subscription<S::Item>
where
    D: Clone + PartialEq + 'static,
    S: Stream + 'static,
    S::Item: 'static,
    F: Fn(D) -> S + Copy + 'static,
{
    plain::<F>();
    Subscription::made(TypeId::of::<F>(), data, move |data, sender| {
        let mut items = Box::pin(make(data));
        Task::start(async move {
            while let Some(item) = items.next().await {
                sender.send(item);
            }
        })
    })
}

/// Tells the paths among `paths` that changed, each time some did: a file
/// written, made, taken away or moved over, or for a folder what is in it.
/// One that cannot be watched, as when it is not there, is told nothing
/// of, with a warning.
pub fn files(paths: impl IntoIterator<Item = impl Into<PathBuf>>) -> Subscription<Vec<PathBuf>> {
    let paths: Vec<PathBuf> = paths.into_iter().map(Into::into).collect();
    Subscription::new(paths, |paths, sender| {
        let mut watch = match meridian_files::Watch::new() {
            Ok(watch) => watch,
            Err(error) => {
                tracing::warn!("no watch for files: {error}");
                return None;
            }
        };
        for path in &paths {
            let watched = if path.is_dir() {
                watch.folder(path)
            } else {
                watch.file(path)
            };
            if let Err(error) = watched {
                tracing::warn!("{} cannot be watched: {error}", path.display());
            }
        }
        let watching = watch.as_fd().try_clone_to_owned().and_then(|fd| {
            meridian_loop::readable(fd, move || {
                let changes = watch.changes();
                if !changes.is_empty() {
                    sender.send(changes);
                }
                true
            })
        });
        watching
            .inspect_err(|error| tracing::warn!("no watch for files: {error}"))
            .ok()
    })
}

pub(crate) struct Subscribed {
    running: Vec<(Identity, Box<dyn Any>)>,
    #[cfg(debug_assertions)]
    warned_duplicate: bool,
}

impl Subscribed {
    pub(crate) const fn new() -> Self {
        Self {
            running: Vec::new(),
            #[cfg(debug_assertions)]
            warned_duplicate: false,
        }
    }

    pub(crate) fn follow<M: 'static>(&mut self, listed: Vec<Subscription<M>>, sender: &Sender<M>) {
        let mut running = std::mem::take(&mut self.running);
        for subscription in listed {
            if self
                .running
                .iter()
                .any(|(kept, _)| *kept == subscription.identity)
            {
                #[cfg(debug_assertions)]
                if !self.warned_duplicate {
                    self.warned_duplicate = true;
                    tracing::warn!(
                        "duplicate subscription identity skipped; distinguish siblings with different data or Subscription::map_with"
                    );
                }
                continue;
            }
            let kept = match running
                .iter()
                .position(|(kept, _)| *kept == subscription.identity)
            {
                Some(at) => running.swap_remove(at),
                None => (subscription.identity, (subscription.start)(sender.clone())),
            };
            self.running.push(kept);
        }
    }
}
