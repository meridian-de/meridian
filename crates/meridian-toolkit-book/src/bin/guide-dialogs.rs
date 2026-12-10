use std::process::ExitCode;

use meridian_toolkit::prelude::*;

#[derive(Clone)]
enum RowAction {
    Rename,
    Duplicate,
    Delete,
}

#[derive(Clone)]
enum Message {
    ShowAlert,
    ShowForm,
    ShowBusy,
    ShowSettings,
    CloseModal,
    FormTyped(String),
    FormSaved,
    ConfirmDelete,
    Row(RowAction),
    DismissBanner,
    RestoreBanner,
    ToggleAutoSave,
    PickInterval(usize),
    SettingsSearch(String),
}

enum ActiveModal {
    Alert,
    Form(String),
    Busy,
    Settings,
}

struct DialogsApp {
    offline_banner: bool,
    status: String,
    auto_save: bool,
    interval: usize,
    settings_query: String,
    modal: Option<ActiveModal>,
    sender: Sender<Message>,
}

impl DialogsApp {
    fn new(sender: Sender<Message>) -> Self {
        Self {
            offline_banner: true,
            status: "Ready".to_owned(),
            auto_save: true,
            interval: 1,
            settings_query: String::new(),
            modal: None,
            sender,
        }
    }

    // ANCHOR: menus
    fn row_menu_items() -> Vec<MenuItem<RowAction>> {
        vec![
            MenuItem::new("Rename…", RowAction::Rename).shortcut("<Control>r"),
            MenuItem::new("Duplicate", RowAction::Duplicate).shortcut("<Control>d"),
            MenuItem::new("Delete…", RowAction::Delete).destructive(),
        ]
    }

    fn item_row(&self) -> View<Message> {
        list_row("Project Notes")
            .subtitle(self.status.as_str())
            .context_menu(|| {
                let mapped: Vec<MenuItem<Message>> = Self::row_menu_items()
                    .into_iter()
                    .map(|item| item.map(Message::Row))
                    .collect();
                menu([
                    mapped,
                    vec![MenuItem::new("Preferences…", Message::ShowSettings)],
                ])
            })
            .into_view()
    }
    // ANCHOR_END: menus

    // ANCHOR: banner
    fn offline_banner(&self) -> Option<View<Message>> {
        self.offline_banner.then(|| {
            banner("Working offline. Changes will sync when reconnected.")
                .warning()
                .action("Settings", Message::ShowSettings)
                .on_dismiss(Message::DismissBanner)
                .margin(Insets::xy(16, 8))
                .into_view()
        })
    }
    // ANCHOR_END: banner

    // ANCHOR: settings
    fn preferences_dialog(&self) -> View<Message> {
        let intervals = ["1 minute", "5 minutes", "15 minutes"];
        let general = section("Saving").rows(views![
            switch_row("Auto-Save", self.auto_save, Message::ToggleAutoSave)
                .subtitle("Write drafts in the background"),
            combo_row("Interval", intervals, self.interval, Message::PickInterval,),
        ]);

        settings_dialog("Preferences", Message::CloseModal)
            .page("General", [general])
            .search(self.settings_query.as_str(), Message::SettingsSearch)
            .key("preferences")
            .into_view()
    }
    // ANCHOR_END: settings

    // ANCHOR: dialogs
    fn modal_view(&self) -> Option<View<Message>> {
        match self.modal.as_ref()? {
            ActiveModal::Alert => Some(
                alert("Delete Project Notes?")
                    .body("This removes the item from the workspace immediately.")
                    .answer("Cancel", Answer::Plain, Message::CloseModal)
                    .answer("Delete", Answer::Destructive, Message::ConfirmDelete)
                    .into_view(),
            ),
            ActiveModal::Form(draft) => {
                let valid = (!draft.trim().is_empty()).then_some(Message::FormSaved);
                let field = entry_row(
                    "Name",
                    entry(draft)
                        .placeholder("Enter a name")
                        .on_input(Message::FormTyped)
                        .focus_on_show(),
                )
                .subtitle("Shown in the sidebar and window title");
                Some(
                    form_dialog("Rename Item", card_list([field]).margin(Insets::xy(24, 12)))
                        .cancel("Cancel", Message::CloseModal)
                        .confirm("Save", valid)
                        .into_view(),
                )
            }
            ActiveModal::Busy => Some(
                busy_dialog("Exporting Archive", "Compressing attachments…")
                    .cancel("Cancel", Message::CloseModal)
                    .into_view(),
            ),
            ActiveModal::Settings => Some(self.preferences_dialog()),
        }
    }
    // ANCHOR_END: dialogs
}

impl App for DialogsApp {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::ShowAlert | Message::Row(RowAction::Delete) => {
                self.modal = Some(ActiveModal::Alert);
            }
            Message::ShowForm => self.modal = Some(ActiveModal::Form("Project Notes".to_owned())),
            Message::ShowBusy => self.modal = Some(ActiveModal::Busy),
            Message::ShowSettings => self.modal = Some(ActiveModal::Settings),
            Message::CloseModal => self.modal = None,
            Message::FormTyped(draft) => {
                if let Some(ActiveModal::Form(current)) = &mut self.modal {
                    *current = draft;
                }
            }
            Message::FormSaved => {
                if let Some(ActiveModal::Form(draft)) = self.modal.take() {
                    self.status = format!("Renamed to {}", draft.trim());
                    self.sender.toast("Item renamed");
                }
            }
            Message::ConfirmDelete => {
                self.modal = None;
                "Deleted".clone_into(&mut self.status);
                self.sender.toast("Item deleted");
            }
            Message::Row(RowAction::Rename) => self.modal = Some(ActiveModal::Form(String::new())),
            Message::Row(RowAction::Duplicate) => self.sender.toast("Item duplicated"),
            Message::DismissBanner => self.offline_banner = false,
            Message::RestoreBanner => self.offline_banner = true,
            Message::ToggleAutoSave => self.auto_save = !self.auto_save,
            Message::PickInterval(index) => self.interval = index,
            Message::SettingsSearch(query) => self.settings_query = query,
        }
    }

    fn body(&self, _: &Context) -> Body<Message> {
        let triggers = row![
            button("Alert").on_press(Message::ShowAlert),
            button("Form").on_press(Message::ShowForm),
            button("Busy").on_press(Message::ShowBusy),
            button("Settings")
                .suggested()
                .on_press(Message::ShowSettings),
        ]
        .spacing(10);

        let content = col![
            card_list([self.item_row()]),
            triggers,
            ..(!self.offline_banner).then(|| button("Show Offline Banner")
                .flat()
                .on_press(Message::RestoreBanner)),
        ]
        .spacing(16)
        .margin(Insets::all(24));

        let page = Page::new(content)
            .when_some(self.offline_banner(), Page::pinned)
            .when_some(self.modal_view(), Page::dialog);

        Body::page(page).shortcut("<Control>comma", Message::ShowSettings)
    }
}

fn main() -> ExitCode {
    Program::new("com.example.GuideDialogs")
        .name("Dialogs and Menus")
        .size(620, 420)
        .run(DialogsApp::new)
}
