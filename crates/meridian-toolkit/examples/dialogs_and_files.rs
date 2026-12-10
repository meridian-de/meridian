use std::{path::PathBuf, process::ExitCode};

use meridian_toolkit::{
    PortalError,
    files::{self, Asked, Saving},
    prelude::*,
};

#[derive(Clone)]
enum Message {
    PromptRename,
    RenameTyped(String),
    ConfirmRename,
    CancelDialog,
    PromptClear,
    ConfirmClear,
    RestoreCleared,
    ChooseOpen,
    Opened(Result<Vec<PathBuf>, PortalError>),
    ChooseSave,
    Saved(Result<Option<PathBuf>, PortalError>),
    LaunchCurrent,
}

enum Modal {
    Rename(String),
    ConfirmClear,
}

struct DocumentApp {
    title: String,
    current_path: Option<PathBuf>,
    cleared_backup: Option<String>,
    modal: Option<Modal>,
    pending_portal: Option<Task>,
    sender: Sender<Message>,
}

impl DocumentApp {
    fn new(sender: Sender<Message>) -> Self {
        Self {
            title: "Untitled Document".to_owned(),
            current_path: None,
            cleared_backup: None,
            modal: None,
            pending_portal: None,
            sender,
        }
    }

    fn start_open(&mut self) {
        let request = Asked::new("Open Document")
            .accept_label("Open")
            .filter("Text files", ["*.txt", "*.md"]);
        self.pending_portal = Some(
            self.sender
                .spawn(async move { Message::Opened(files::open(request).await) }),
        );
    }

    fn start_save(&mut self) {
        let suggested = format!("{}.txt", self.title.to_lowercase().replace(' ', "-"));
        let request = Saving::new("Save Document", suggested)
            .accept_label("Save")
            .filter("Text files", ["*.txt"]);
        self.pending_portal = Some(
            self.sender
                .spawn(async move { Message::Saved(files::save(request).await) }),
        );
    }

    fn modal_view(&self) -> Option<View<Message>> {
        match self.modal.as_ref()? {
            Modal::Rename(draft) => {
                let valid = (!draft.trim().is_empty()).then_some(Message::ConfirmRename);
                let field = entry_row(
                    "Title",
                    entry(draft)
                        .placeholder("Document title")
                        .on_input(Message::RenameTyped)
                        .focus_on_show(),
                );
                Some(
                    form_dialog(
                        "Rename Document",
                        card_list([field]).margin(Insets::xy(24, 12)),
                    )
                    .cancel("Cancel", Message::CancelDialog)
                    .confirm("Rename", valid)
                    .into_view(),
                )
            }
            Modal::ConfirmClear => Some(
                alert("Reset Document Title?")
                    .body("You can still undo this action from the toast.")
                    .answer("Cancel", Answer::Plain, Message::CancelDialog)
                    .answer("Reset", Answer::Destructive, Message::ConfirmClear)
                    .into_view(),
            ),
        }
    }
}

impl App for DocumentApp {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::PromptRename => self.modal = Some(Modal::Rename(self.title.clone())),
            Message::RenameTyped(draft) => {
                if let Some(Modal::Rename(current)) = &mut self.modal {
                    *current = draft;
                }
            }
            Message::ConfirmRename => {
                if let Some(Modal::Rename(draft)) = self.modal.take() {
                    draft.trim().clone_into(&mut self.title);
                    self.sender.toast("Title updated");
                }
            }
            Message::CancelDialog => self.modal = None,
            Message::PromptClear => self.modal = Some(Modal::ConfirmClear),
            Message::ConfirmClear => {
                self.modal = None;
                self.cleared_backup = Some(std::mem::replace(
                    &mut self.title,
                    "Untitled Document".to_owned(),
                ));
                self.sender
                    .toast_action("Title reset", "Undo", Message::RestoreCleared);
            }
            Message::RestoreCleared => {
                if let Some(previous) = self.cleared_backup.take() {
                    self.title = previous;
                }
            }
            Message::ChooseOpen => self.start_open(),
            Message::Opened(Ok(paths)) => {
                if let Some(path) = paths.into_iter().next() {
                    if let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) {
                        name.clone_into(&mut self.title);
                    }
                    self.current_path = Some(path);
                    self.sender.toast("Opened file");
                }
            }
            Message::Opened(Err(error)) => {
                self.sender.toast(format!("Could not open file: {error}"));
            }
            Message::ChooseSave => self.start_save(),
            Message::Saved(Ok(Some(path))) => {
                self.current_path = Some(path);
                self.sender.toast("Save location chosen");
            }
            Message::Saved(Ok(None)) => {}
            Message::Saved(Err(error)) => {
                self.sender.toast(format!("Could not save file: {error}"));
            }
            Message::LaunchCurrent => {
                if let Some(path) = &self.current_path {
                    self.sender.open_file(path);
                }
            }
        }
    }

    fn body(&self, _: &Context) -> Body<Message> {
        let path_text = self.current_path.as_ref().map_or_else(
            || "No file chosen yet".to_owned(),
            |path| path.display().to_string(),
        );
        let has_path = self.current_path.is_some();

        let summary_card = card_list([list_row(self.title.as_str())
            .subtitle(path_text)
            .context_menu(move || {
                menu([
                    vec![
                        MenuItem::new("Rename…", Message::PromptRename).shortcut("<Control>r"),
                        MenuItem::new("Open File…", Message::ChooseOpen).shortcut("<Control>o"),
                        MenuItem::new("Save As…", Message::ChooseSave)
                            .shortcut("<Control><Shift>s"),
                    ],
                    vec![
                        MenuItem::new("Open in Default App", Message::LaunchCurrent)
                            .enabled(has_path),
                        MenuItem::new("Reset Title…", Message::PromptClear).destructive(),
                    ],
                ])
            })]);

        let actions = row![
            button("Open…").on_press(Message::ChooseOpen),
            button("Save As…").suggested().on_press(Message::ChooseSave),
            button("Rename…").on_press(Message::PromptRename),
            button("Reset…")
                .destructive()
                .on_press(Message::PromptClear),
        ]
        .spacing(10)
        .align(Align::Center, Align::Center);

        let content = col![summary_card, actions]
            .spacing(20)
            .margin(Insets::all(24));

        let page = Page::new(content)
            .menu([
                MenuItem::new("Rename…", Message::PromptRename).shortcut("<Control>r"),
                MenuItem::new("Open in Default App", Message::LaunchCurrent).enabled(has_path),
                MenuItem::new("Reset Title…", Message::PromptClear).destructive(),
            ])
            .when_some(self.modal_view(), Page::dialog);

        Body::page(page)
            .shortcut("<Control>o", Message::ChooseOpen)
            .shortcut("<Control><Shift>s", Message::ChooseSave)
            .shortcut("<Control>r", Message::PromptRename)
    }
}

fn main() -> ExitCode {
    Program::new("com.example.DialogsAndFiles")
        .name("Dialogs and Files")
        .size(560, 340)
        .run(DocumentApp::new)
}
