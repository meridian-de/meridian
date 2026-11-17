//! Work that keeps running for a component while its state lists it: a
//! clock, a followed service, a stream of signals, files watched.
//!
//! A component lists its subscriptions from its state in
//! [`Component::subscriptions`](crate::Component::subscriptions). After
//! each update the toolkit starts those new to the list, keeps running
//! those still on it and stops those gone from it. A subscription is told
//! from the others by its data and the function that starts it, so one
//! made from other data is other work, started anew in its place.

use std::{
    any::{Any, TypeId},
    os::fd::AsFd,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use futures_util::{Stream, StreamExt};

use crate::sender::{Sender, Task};

/// Work telling a component messages for as long as the component lists
/// it.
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
pub fn files(paths: Vec<PathBuf>) -> Subscription<Vec<PathBuf>> {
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

pub(crate) struct Subscribed(Vec<(Identity, Box<dyn Any>)>);

impl Subscribed {
    pub(crate) const fn new() -> Self {
        Self(Vec::new())
    }

    pub(crate) fn follow<M: 'static>(&mut self, listed: Vec<Subscription<M>>, sender: &Sender<M>) {
        let mut running = std::mem::take(&mut self.0);
        for subscription in listed {
            if self
                .0
                .iter()
                .any(|(kept, _)| *kept == subscription.identity)
            {
                continue;
            }
            let kept = match running
                .iter()
                .position(|(kept, _)| *kept == subscription.identity)
            {
                Some(at) => running.swap_remove(at),
                None => (subscription.identity, (subscription.start)(sender.clone())),
            };
            self.0.push(kept);
        }
    }
}
