//! A lock over the session: once the compositor says it is locked, only
//! the surfaces put on its outputs show and take input, until the lock is
//! let go of. A lock dropped while it holds leaves the session locked.

use std::{
    cell::{Cell, RefCell},
    fmt,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError},
};

use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_v1::{self, ExtSessionLockV1},
};

use crate::{
    app::Sender,
    display::{Display, Heard},
};

/// What became of a lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locking {
    /// Every output shows its lock surface, or is blank: nothing of the
    /// session shows.
    Locked,
    /// The compositor will not lock, or holds the lock no more: another
    /// locker holds it, or the session was unlocked some other way.
    Finished,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct State {
    locked: bool,
    finished: bool,
}

/// A lock over the session, asked of the compositor as it is made. The
/// surfaces a component describes on it with [`crate::surface::lock_surface`] show
/// once it holds.
#[derive(Clone)]
pub struct SessionLock(Rc<Held>);

impl fmt::Debug for SessionLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionLock")
            .field("locked", &self.locked())
            .finish()
    }
}

pub(crate) struct Held {
    display: Display,
    object: Option<ExtSessionLockV1>,
    heard: Arc<Mutex<State>>,
    said: Cell<State>,
    gone: Cell<bool>,
    told: RefCell<Option<Tell>>,
}

type Tell = Box<dyn Fn(Locking)>;

impl SessionLock {
    /// Asks to lock the session, telling the component through `sender`
    /// what came of it as `told` makes a message of it. With no lock to
    /// ask for, it is finished at once.
    pub fn new<M: 'static>(
        display: &Display,
        sender: &Sender<M>,
        told: impl Fn(Locking) -> M + 'static,
    ) -> Self {
        let sender = sender.clone();
        let heard = Arc::new(Mutex::new(State::default()));
        let shared = display.shared();
        let manager = shared.heard.borrow().session_lock.clone();
        let object = manager.map(|manager| manager.lock(&shared.handle, Arc::clone(&heard)));
        if object.is_none() {
            tracing::warn!("the compositor cannot lock the session");
            heard
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .finished = true;
        }
        let held = Rc::new(Held {
            display: display.clone(),
            object,
            heard,
            said: Cell::default(),
            gone: Cell::new(false),
            told: RefCell::new(Some(Box::new(move |locking| sender.send(told(locking))))),
        });
        shared.locks.borrow_mut().push(Rc::downgrade(&held));
        display.flush();
        held.tell();
        Self(held)
    }

    /// Whether the compositor said the session is locked, and the lock was
    /// not let go of since.
    pub fn locked(&self) -> bool {
        !self.0.gone.get() && self.0.heard().locked
    }

    /// Unlocks the session, or gives up on locking it once the compositor
    /// says it will not, and waits for the compositor to have heard. The
    /// component is told nothing more of the lock.
    pub fn unlock(&self) {
        let held = &self.0;
        let Some(object) = &held.object else {
            return;
        };
        if held.gone.replace(true) {
            return;
        }
        held.told.take();
        if held.said().locked {
            object.unlock_and_destroy();
        } else {
            object.destroy();
        }
        // Gone at once, the client could leave before the compositor read
        // the unlock, and the session would stay locked.
        held.display.roundtrip();
    }

    pub(crate) fn object(&self) -> Option<&ExtSessionLockV1> {
        self.0.object.as_ref().filter(|_| !self.0.gone.get())
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Held {
    fn heard(&self) -> State {
        *self.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn said(&self) -> State {
        self.display.roundtrip();
        self.display.dispatch_until(|_| {
            let heard = self.heard();
            heard.locked || heard.finished
        });
        self.heard()
    }

    /// Tells the component what the compositor said since it was last
    /// told.
    pub(crate) fn tell(&self) {
        let heard = self.heard();
        let said = self.said.replace(heard);
        let told = self.told.borrow();
        let Some(told) = told.as_ref() else {
            return;
        };
        if heard.locked && !said.locked {
            told(Locking::Locked);
        }
        if heard.finished && !said.finished {
            told(Locking::Finished);
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // One that holds stays, as the protocol asks: the session stays
        // locked when the connection goes.
        if let Some(object) = &self.object
            && !self.gone.get()
            && !self.said().locked
        {
            object.destroy();
            self.display.flush();
        }
    }
}

impl Dispatch<ExtSessionLockV1, Arc<Mutex<State>>> for Heard {
    fn event(
        heard: &mut Self,
        _: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        state: &Arc<Mutex<State>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            ext_session_lock_v1::Event::Locked => state.locked = true,
            ext_session_lock_v1::Event::Finished => state.finished = true,
            _ => return,
        }
        heard.changed = true;
    }
}

wayland_client::delegate_noop!(Heard: ignore ExtSessionLockManagerV1);
