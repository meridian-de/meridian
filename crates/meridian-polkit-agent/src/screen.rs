//! Polkit's requests and the prompter's prompts take turns: one card over
//! everything at a time, the other side waiting until it is let go.

use std::cell::{Cell, RefCell};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asker {
    Polkit,
    Prompter,
}

#[derive(Default)]
pub struct Screen {
    holder: Cell<Option<Asker>>,
    on_release: RefCell<Vec<Box<dyn Fn()>>>,
}

impl Screen {
    /// Whether `asker` has the screen, taking it if it is free.
    pub fn take(&self, asker: Asker) -> bool {
        match self.holder.get() {
            None => {
                self.holder.set(Some(asker));
                true
            }
            Some(holder) => holder == asker,
        }
    }

    /// Lets the screen go, if `asker` has it, telling whoever waits.
    pub fn release(&self, asker: Asker) {
        if self.holder.get() != Some(asker) {
            return;
        }
        self.holder.set(None);
        for waiting in self.on_release.borrow().iter() {
            waiting();
        }
    }

    /// `waiting` is called each time the screen is let go.
    pub fn connect_release(&self, waiting: impl Fn() + 'static) {
        self.on_release.borrow_mut().push(Box::new(waiting));
    }
}
