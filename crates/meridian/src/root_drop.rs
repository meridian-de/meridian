//! A drag let go where no window is, of data that says the desktop may
//! take it, counts as dropped there rather than canceled: apps read that
//! as a tab or a toolbar dragged out of their window, and make it a window
//! of its own.

use std::{
    any::Any,
    os::fd::OwnedFd,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use smithay::{
    input::dnd::{DndAction, Source, SourceMetadata},
    utils::IsAlive,
};

const ROOT_WINDOW_DROP: &str = "application/x-rootwindow-drop";

/// How a drag ends, as the compositor and the drag's source tell each
/// other.
#[derive(Debug, Default)]
pub struct Ending {
    /// Let go where no window is: set as the button is released.
    pub over_nothing: AtomicBool,
    /// Taken by the desktop there: set by the source once it is told
    /// nothing else took the drag.
    pub taken: AtomicBool,
}

/// A drag's source, told whether it was let go where no window is.
pub struct RootDrop<S> {
    source: S,
    ending: Arc<Ending>,
}

impl<S: Source> RootDrop<S> {
    /// The source, and how its drag ends.
    pub fn new(source: S) -> (Self, Arc<Ending>) {
        let ending = Arc::new(Ending::default());
        let source = Self {
            source,
            ending: Arc::clone(&ending),
        };
        (source, ending)
    }

    fn taken_by_the_desktop(&self) -> bool {
        self.ending.over_nothing.load(Ordering::Relaxed)
            && self.source.metadata().is_some_and(|metadata| {
                metadata
                    .mime_types
                    .iter()
                    .any(|mime_type| mime_type == ROOT_WINDOW_DROP)
            })
    }
}

impl<S: Source> IsAlive for RootDrop<S> {
    fn alive(&self) -> bool {
        self.source.alive()
    }
}

impl<S: Source> Source for RootDrop<S> {
    fn is_client_local(&self, target: &dyn Any) -> bool {
        self.source.is_client_local(target)
    }

    fn metadata(&self) -> Option<SourceMetadata> {
        self.source.metadata()
    }

    fn accepted(&self, mime_type: Option<String>) {
        self.source.accepted(mime_type);
    }

    fn choose_action(&self, action: DndAction) {
        self.source.choose_action(action);
    }

    fn send(&self, mime_type: &str, fd: OwnedFd) {
        self.source.send(mime_type, fd);
    }

    fn drop_performed(&self) {
        self.source.drop_performed();
    }

    fn cancel(&self) {
        if self.taken_by_the_desktop() {
            self.ending.taken.store(true, Ordering::Relaxed);
            self.source.drop_performed();
            self.source.finished();
        } else {
            self.source.cancel();
        }
    }

    fn finished(&self) {
        self.source.finished();
    }
}
