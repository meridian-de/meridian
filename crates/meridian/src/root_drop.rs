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

/// A drag's source, told whether it was let go where no window is.
pub struct RootDrop<S> {
    source: S,
    over_nothing: Arc<AtomicBool>,
}

impl<S: Source> RootDrop<S> {
    /// The source, and what to set once the drag is let go: whether that
    /// was where no window is.
    pub fn new(source: S) -> (Self, Arc<AtomicBool>) {
        let over_nothing = Arc::new(AtomicBool::new(false));
        let source = Self {
            source,
            over_nothing: Arc::clone(&over_nothing),
        };
        (source, over_nothing)
    }

    fn taken_by_the_desktop(&self) -> bool {
        self.over_nothing.load(Ordering::Relaxed)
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
