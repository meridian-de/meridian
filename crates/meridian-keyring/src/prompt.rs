//! Secret Service prompts: what a client asked for that needs the user,
//! done once the client calls Prompt, answered with Completed.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gio::RegistrationId;
use glib::{Variant, prelude::*};

use crate::service::{Daemon, PROMPT};

pub enum Action {
    /// Unlock these keyrings; `objects` are the paths the client named.
    Unlock {
        ids: Vec<String>,
        objects: Vec<String>,
    },
    Create {
        label: String,
        alias: String,
    },
    ChangePassword {
        id: String,
    },
}

pub struct Prompt {
    pub path: String,
    pub sender: String,
    action: Action,
    registration: Cell<Option<RegistrationId>>,
    started: Cell<bool>,
    done: Cell<bool>,
    window: RefCell<String>,
}

impl Prompt {
    pub fn new(
        path: String,
        sender: String,
        action: Action,
        registration: RegistrationId,
    ) -> Rc<Self> {
        Rc::new(Self {
            path,
            sender,
            action,
            registration: Cell::new(Some(registration)),
            started: Cell::default(),
            done: Cell::default(),
            window: RefCell::default(),
        })
    }

    pub fn take_registration(&self) -> Option<RegistrationId> {
        self.registration.take()
    }

    pub fn action(&self) -> &Action {
        &self.action
    }

    /// Starts asking the user, once; `window` is the client's window to
    /// put the prompt over, which a full-screen prompt has no use for.
    pub fn start(self: &Rc<Self>, daemon: &Rc<Daemon>, window: String) {
        if self.started.replace(true) {
            return;
        }
        self.window.replace(window);
        tracing::warn!("no prompter to ask the user with; {} dismissed", self.path);
        self.dismiss(daemon);
    }

    pub fn dismiss(&self, daemon: &Daemon) {
        self.complete(daemon, None);
    }

    /// Answers the client: `result` when done, dismissed without one.
    pub fn complete(&self, daemon: &Daemon, result: Option<Variant>) {
        if self.done.replace(true) {
            return;
        }
        let dismissed = result.is_none();
        let result = result.unwrap_or_else(|| "".to_variant());
        let arguments =
            Variant::tuple_from_iter([dismissed.to_variant(), Variant::from_variant(&result)]);
        if let Err(error) = daemon.bus.emit_signal(
            Some(&self.sender),
            &self.path,
            PROMPT,
            "Completed",
            Some(&arguments),
        ) {
            tracing::debug!("Completed not sent to {}: {error}", self.sender);
        }
        daemon.drop_prompt(&self.path);
    }
}
