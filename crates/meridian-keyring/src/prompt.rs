//! Secret Service prompts: what a client asked for that needs the user,
//! done through the system prompter once the client calls Prompt, and
//! answered with Completed.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gio::RegistrationId;
use glib::{Variant, prelude::*};
use meridian_i18n::{gettext, gettext_f};

use crate::{
    keyring::{self, KeyringError},
    prompter::{Prompter, Reply, Stopper, Text},
    service::{self, ChangeError, DEFAULT_ALIAS, Daemon, LOGIN_ID, PROMPT},
    unlocking::LOGIN_LABEL,
};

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
    stopper: RefCell<Option<Stopper>>,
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
            stopper: RefCell::default(),
        })
    }

    pub fn take_registration(&self) -> Option<RegistrationId> {
        self.registration.take()
    }

    /// Starts asking the user, once. The client's window id is of no use
    /// to a prompt over everything.
    pub fn start(self: &Rc<Self>, daemon: &Rc<Daemon>) {
        if self.started.replace(true) {
            return;
        }
        let (prompt, daemon) = (Rc::clone(self), Rc::clone(daemon));
        glib::spawn_future_local(async move {
            let result = prompt.run(&daemon).await;
            prompt.complete(&daemon, result);
        });
    }

    async fn run(&self, daemon: &Rc<Daemon>) -> Option<Variant> {
        let mut prompter = match Prompter::begin(&daemon.bus, daemon.fresh_number()).await {
            Ok(prompter) => prompter,
            Err(error) => {
                tracing::warn!("cannot ask the user: {error}");
                return None;
            }
        };
        if self.done.get() {
            return None;
        }
        self.stopper.replace(Some(prompter.stopper()));
        let result = match &self.action {
            Action::Unlock { ids, objects } => unlock(daemon, &mut prompter, ids, objects).await,
            Action::Create { label, alias } => create(daemon, &mut prompter, label, alias).await,
            Action::ChangePassword { id } => change_password(daemon, &mut prompter, id).await,
        };
        prompter.stop();
        self.stopper.replace(None);
        result
    }

    pub fn dismiss(&self, daemon: &Daemon) {
        if let Some(stopper) = self.stopper.take() {
            stopper.stop();
        }
        self.complete(daemon, None);
    }

    /// Answers the client: `result` when done, dismissed without one.
    pub fn complete(&self, daemon: &Daemon, result: Option<Variant>) {
        if self.done.replace(true) {
            return;
        }
        let dismissed = result.is_none();
        // Clients check the result's type even when dismissed.
        let result = result.unwrap_or_else(|| match &self.action {
            Action::Unlock { .. } => service::object_paths(Vec::new()),
            Action::Create { .. } => service::object_path("/").to_variant(),
            Action::ChangePassword { .. } => "".to_variant(),
        });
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

fn label_of(daemon: &Daemon, id: &str) -> String {
    daemon
        .with_keyring(id, |keyring| keyring.label().to_owned())
        .unwrap_or_default()
}

async fn unlock(
    daemon: &Rc<Daemon>,
    prompter: &mut Prompter,
    ids: &[String],
    objects: &[String],
) -> Option<Variant> {
    for id in ids {
        let mut warning = String::new();
        while daemon.with_keyring(id, keyring::Keyring::is_locked)? {
            let previous = id == LOGIN_ID && daemon.login_password.borrow().is_some();
            let text = unlock_text(&label_of(daemon, id), id == LOGIN_ID, previous, warning);
            let password = match prompter.password(&text).await.ok()? {
                Reply::Yes {
                    password: Some(password),
                    ..
                } => password,
                Reply::Other if previous => {
                    warning = match start_over(daemon).await {
                        Ok(()) => break,
                        Err(ChangeError::NoLoginPassword) => {
                            gettext("There is no login password to start over with.")
                        }
                        Err(error) => error.to_string(),
                    };
                    continue;
                }
                _ => return None,
            };
            glib::timeout_future(daemon.backoff(id)).await;
            warning = match daemon.unlock_keyring(id, password).await {
                Ok(()) => {
                    if previous
                        && let Some(current) = daemon.login_password.take()
                        && let Err(error) = daemon.rewrap(LOGIN_ID, current).await
                    {
                        tracing::warn!("cannot wrap the login keyring anew: {error}");
                    }
                    break;
                }
                Err(KeyringError::WrongPassword) => gettext("That password did not unlock it."),
                Err(error) => error.to_string(),
            };
        }
    }
    let unlocked: Vec<String> = objects
        .iter()
        .filter(|path| {
            daemon.resolve(path).and_then(|target| match target {
                service::Target::Collection(id) | service::Target::Item(id, _) => {
                    daemon.with_keyring(&id, keyring::Keyring::is_locked)
                }
            }) == Some(false)
        })
        .cloned()
        .collect();
    Some(service::object_paths(unlocked))
}

fn unlock_text(label: &str, login: bool, previous: bool, warning: String) -> Text {
    let (message, description) = match (login, previous) {
        (true, true) => (
            gettext("Unlock Your Login Keyring"),
            gettext(
                "It is still locked with your previous login password. Enter that once, and it \
                 opens with your current one from then on.",
            ),
        ),
        (true, false) => (
            gettext("Unlock Your Login Keyring"),
            gettext("An app wants to use your login keyring, but it is locked."),
        ),
        (false, _) => (
            gettext_f("Unlock the Keyring “{label}”", &[("label", label)]),
            gettext("An app wants to use this keyring, but it is locked."),
        ),
    };
    Text {
        title: gettext("Unlock Keyring"),
        message,
        description,
        warning,
        continue_label: gettext("Unlock"),
        other_label: if previous {
            gettext("Start Over")
        } else {
            String::new()
        },
        ..Text::default()
    }
}

async fn start_over(daemon: &Rc<Daemon>) -> Result<(), ChangeError> {
    let Some(password) = daemon.login_password.take() else {
        return Err(ChangeError::NoLoginPassword);
    };
    let removed = {
        let mut keyrings = daemon.keyrings.borrow_mut();
        let at = keyrings.iter().position(|keyring| keyring.id() == LOGIN_ID);
        at.map(|at| keyrings.remove(at))
    };
    if let Some(old) = &removed {
        match daemon.store.set_aside(old) {
            Ok(aside) => tracing::info!("the old login keyring is kept as {}", aside.display()),
            Err(error) => {
                daemon.keyrings.borrow_mut().extend(removed);
                daemon.login_password.replace(Some(password));
                return Err(ChangeError::SetAside(error));
            }
        }
    }
    daemon.sync_objects();
    daemon
        .create_keyring(LOGIN_ID.to_owned(), LOGIN_LABEL.to_owned(), password)
        .await?;
    daemon.set_alias(DEFAULT_ALIAS, Some(LOGIN_ID))
}

async fn create(
    daemon: &Rc<Daemon>,
    prompter: &mut Prompter,
    label: &str,
    alias: &str,
) -> Option<Variant> {
    let login = alias == DEFAULT_ALIAS && !daemon.has_keyring(LOGIN_ID);
    let label = match (login, label.is_empty()) {
        (true, _) => LOGIN_LABEL.to_owned(),
        (false, true) => gettext("Keyring"),
        (false, false) => label.to_owned(),
    };
    let id = if login {
        LOGIN_ID.to_owned()
    } else {
        daemon.store.fresh_id(&label, |id| daemon.has_keyring(id))
    };
    let (message, description) = if login {
        (
            gettext("Choose a Password for Your Login Keyring"),
            gettext("Use your login password, and it opens by itself when you log in."),
        )
    } else {
        (
            gettext_f("Choose a Password for “{label}”", &[("label", &label)]),
            gettext("An app wants to keep passwords in a new keyring."),
        )
    };
    let mut warning = String::new();
    loop {
        let text = Text {
            title: gettext("New Keyring"),
            message: message.clone(),
            description: description.clone(),
            warning,
            continue_label: gettext("Create"),
            new_password: true,
            ..Text::default()
        };
        let Reply::Yes {
            password: Some(password),
            ..
        } = prompter.password(&text).await.ok()?
        else {
            return None;
        };
        if password.is_empty() {
            warning = gettext("A keyring needs a password.");
            continue;
        }
        match daemon
            .create_keyring(id.clone(), label.clone(), password)
            .await
        {
            Ok(()) => {
                if !alias.is_empty()
                    && let Err(error) = daemon.set_alias(alias, Some(&id))
                {
                    tracing::warn!("{error}");
                }
                return Some(service::object_path(&service::collection_path(&id)).to_variant());
            }
            Err(error) => warning = error.to_string(),
        }
    }
}

async fn change_password(
    daemon: &Rc<Daemon>,
    prompter: &mut Prompter,
    id: &str,
) -> Option<Variant> {
    let label = label_of(daemon, id);
    let message = gettext_f("Change the Password of “{label}”", &[("label", &label)]);
    let mut warning = String::new();
    loop {
        let text = Text {
            title: gettext("Change Keyring Password"),
            message: message.clone(),
            description: gettext("Enter its password as it is now."),
            warning,
            continue_label: gettext("Continue"),
            ..Text::default()
        };
        let Reply::Yes {
            password: Some(password),
            ..
        } = prompter.password(&text).await.ok()?
        else {
            return None;
        };
        glib::timeout_future(daemon.backoff(id)).await;
        warning = match daemon.check_password(id, password).await {
            Ok(()) => break,
            Err(KeyringError::WrongPassword) => gettext("That is not its password."),
            Err(error) => error.to_string(),
        };
    }
    let description = if id == LOGIN_ID {
        gettext("Your login keyring opens by itself when its password is your login password.")
    } else {
        String::new()
    };
    let mut warning = String::new();
    loop {
        let text = Text {
            title: gettext("Change Keyring Password"),
            message: message.clone(),
            description: description.clone(),
            warning,
            continue_label: gettext("Change"),
            new_password: true,
            ..Text::default()
        };
        let Reply::Yes {
            password: Some(password),
            ..
        } = prompter.password(&text).await.ok()?
        else {
            return None;
        };
        if password.is_empty() {
            warning = gettext("A keyring needs a password.");
            continue;
        }
        match daemon.rewrap(id, password).await {
            Ok(()) => return Some("".to_variant()),
            Err(error) => warning = error.to_string(),
        }
    }
}
