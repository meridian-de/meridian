use std::{path::PathBuf, process::ExitCode};

use meridian_toolkit::{
    Display, LaunchError, PortalError,
    files::{self, Asked, Saving},
    notifications::{Notification, NotificationAction, NotificationError, Notifier, Priority},
    prelude::*,
    secrets::{SecretBytes, SecretError, SecretStore},
    settings::{Group, Keys, Settings, SettingsError},
};
use serde::{Deserialize, Serialize};

const APP_ID: &str = "com.example.GuideServices";

// ANCHOR: settings_group
#[derive(Clone, Default, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
struct ServicePrefs {
    /// Save exported documents in the last chosen folder.
    remember_folder: bool,
}

impl Group for ServicePrefs {
    const NAME: &'static str = "preferences";
}
// ANCHOR_END: settings_group

#[derive(Clone)]
enum Message {
    PickFile,
    Picked(Result<Vec<PathBuf>, PortalError>),
    SaveFile,
    Saved(Result<Option<PathBuf>, PortalError>),
    CopySummary,
    CopyChosenPath,
    PasteClipboard,
    ClipboardRead(Option<String>),
    SendNotice,
    NoticeSent(Result<(), NotificationError>),
    NoticeAction(NotificationAction),
    LoadSecret,
    SecretLoaded(Result<SecretBytes, SecretError>),
    ToggleRemember,
    VerifyWrite,
    PrefsWritten(Result<ServicePrefs, SettingsError>),
    PrefsChanged(ServicePrefs),
    OpenDocs,
    Launched(Result<(), LaunchError>),
}

struct ServicesApp {
    sender: Sender<Message>,
    display: Display,
    notifier: Notifier,
    secrets: SecretStore,
    settings: Settings,
    prefs: ServicePrefs,
    last_path: Option<PathBuf>,
    status: String,
    active_task: Option<Task>,
}

impl ServicesApp {
    fn new(sender: Sender<Message>, display: &Display) -> Self {
        let settings = Settings::of(APP_ID);
        let prefs = settings.get();
        Self {
            sender,
            display: display.clone(),
            notifier: Notifier::new(APP_ID, "Services Guide"),
            secrets: SecretStore::new(APP_ID),
            settings,
            prefs,
            last_path: None,
            status: "Idle".to_owned(),
            active_task: None,
        }
    }

    // ANCHOR: files
    fn pick_file(&mut self) {
        let request = Asked::new("Choose Document")
            .multiple(false)
            .filter("Documents", ["*.txt", "*.md"]);
        self.active_task = Some(
            self.sender
                .spawn(async move { Message::Picked(files::open(request).await) }),
        );
    }

    fn save_file(&mut self) {
        let request = Saving::new("Export Summary", "summary.txt")
            .accept_label("Export")
            .filter("Text files", ["*.txt"]);
        self.active_task = Some(
            self.sender
                .spawn(async move { Message::Saved(files::save(request).await) }),
        );
    }
    // ANCHOR_END: files

    // ANCHOR: clipboard
    fn copy_summary(&self) {
        self.sender.copy_text(self.status.as_str());
        self.sender.toast("Copied status");
    }

    fn copy_chosen_file(&self) {
        if let Some(path) = &self.last_path {
            let uri = format!("file://{}", path.display());
            self.sender.copy_files([uri], false);
        }
    }

    fn read_clipboard(&self) {
        self.sender.read_clipboard_text(Message::ClipboardRead);
    }
    // ANCHOR_END: clipboard

    // ANCHOR: notifications
    fn send_notification(&mut self) {
        let notifier = self.notifier.clone();
        let notice = Notification::new("export-ready", "Export Finished")
            .body("Your summary file is ready to open.")
            .priority(Priority::Normal)
            .button("Open", "open-export");
        self.active_task = Some(
            self.sender
                .spawn(async move { Message::NoticeSent(notifier.send(&notice).await) }),
        );
    }
    // ANCHOR_END: notifications

    // ANCHOR: secrets
    fn load_app_secret(&mut self) {
        let store = self.secrets.clone();
        self.active_task = Some(
            self.sender
                .spawn(async move { Message::SecretLoaded(store.retrieve_app_secret().await) }),
        );
    }
    // ANCHOR_END: secrets

    // ANCHOR: settings_write
    fn toggle_remember(&mut self) {
        let next = !self.prefs.remember_folder;
        self.prefs.remember_folder = next;
        self.settings.change::<ServicePrefs>(move |prefs| {
            prefs.remember_folder = next;
        });
    }

    fn verify_write(&mut self) {
        let settings = self.settings.clone();
        let value = self.prefs.remember_folder;
        self.active_task = Some(self.sender.spawn(async move {
            let outcome = settings
                .try_change::<ServicePrefs>(move |prefs| {
                    prefs.remember_folder = value;
                })
                .await;
            Message::PrefsWritten(outcome)
        }));
    }
    // ANCHOR_END: settings_write

    // ANCHOR: launch
    fn open_documentation(&mut self) {
        let opening = self.display.open_uri("https://example.org");
        self.active_task = Some(
            self.sender
                .spawn(async move { Message::Launched(opening.await) }),
        );
    }
    // ANCHOR_END: launch
}

impl App for ServicesApp {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::PickFile => self.pick_file(),
            Message::Picked(Ok(paths)) => {
                if let Some(path) = paths.into_iter().next() {
                    self.status = format!("Chosen: {}", path.display());
                    self.last_path = Some(path);
                }
            }
            Message::Picked(Err(error)) => self.status = format!("Open failed: {error}"),
            Message::SaveFile => self.save_file(),
            Message::Saved(Ok(Some(path))) => {
                self.status = format!("Save path: {}", path.display());
                self.last_path = Some(path);
            }
            Message::Saved(Ok(None)) => {}
            Message::Saved(Err(error)) => self.status = format!("Save failed: {error}"),
            Message::CopySummary => self.copy_summary(),
            Message::CopyChosenPath => self.copy_chosen_file(),
            Message::PasteClipboard => self.read_clipboard(),
            Message::ClipboardRead(text) => {
                self.status = text.unwrap_or_else(|| "Clipboard has no text".to_owned());
            }
            Message::SendNotice => self.send_notification(),
            Message::NoticeSent(Ok(())) => "Notification sent".clone_into(&mut self.status),
            Message::NoticeSent(Err(error)) => self.status = format!("Notification error: {error}"),
            Message::NoticeAction(action) => {
                if let Some(token) = action.activation_token {
                    self.sender.activate(token);
                }
                self.status = format!("Notification action: {}", action.action);
            }
            Message::LoadSecret => self.load_app_secret(),
            Message::SecretLoaded(Ok(bytes)) => {
                self.status = format!("Loaded {}-byte app secret", bytes.len());
            }
            Message::SecretLoaded(Err(error)) => self.status = format!("Secret error: {error}"),
            Message::ToggleRemember => self.toggle_remember(),
            Message::VerifyWrite => self.verify_write(),
            Message::PrefsWritten(Ok(prefs)) => {
                self.prefs = prefs;
                self.sender.toast("Settings saved");
            }
            Message::PrefsWritten(Err(error)) => self.status = format!("Settings error: {error}"),
            Message::PrefsChanged(prefs) => self.prefs = prefs,
            Message::OpenDocs => self.open_documentation(),
            Message::Launched(Ok(())) => "Opened external URI".clone_into(&mut self.status),
            Message::Launched(Err(error)) => self.status = format!("Launch failed: {error}"),
        }
    }

    fn body(&self, _: &Context) -> Body<Message> {
        let rows = card_list(views![
            list_row("Status").subtitle(self.status.as_str()),
            switch_row(
                "Remember Folder",
                self.prefs.remember_folder,
                Message::ToggleRemember,
            ),
        ]);

        let actions = wrap_box![
            button("Open File…").on_press(Message::PickFile),
            button("Save As…").on_press(Message::SaveFile),
            button("Copy Status").on_press(Message::CopySummary),
            button("Copy File URI")
                .enabled(self.last_path.is_some())
                .on_press(Message::CopyChosenPath),
            button("Paste Text").on_press(Message::PasteClipboard),
            button("Notify").on_press(Message::SendNotice),
            button("App Secret").on_press(Message::LoadSecret),
            button("Verify Save").on_press(Message::VerifyWrite),
            button("Open URI").on_press(Message::OpenDocs),
        ]
        .spacing(8);

        Body::page(Page::new(
            col![rows, actions].spacing(16).margin(Insets::all(24)),
        ))
    }

    // ANCHOR: subscriptions
    fn subscriptions(&self, _: &Context) -> Vec<Subscription<Message>> {
        vec![
            self.notifier.actions().map(Message::NoticeAction),
            self.settings
                .followed::<ServicePrefs>()
                .map(Message::PrefsChanged),
        ]
    }
    // ANCHOR_END: subscriptions
}

fn main() -> ExitCode {
    Program::new(APP_ID)
        .name("Desktop Services")
        .size(640, 380)
        .run_on(ServicesApp::new)
}
