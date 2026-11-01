//! The shortcuts meridian takes before the focused window sees the keys.

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f, gettext_noop};
use meridian_toolkit::{
    Align, BoxShadow, Keystroke, Keysym, Modifiers, Paint, Sender, Sides, View, accelerator,
    action_row, boxed_list, canvas::Point, column, dialog, entry, entry_row, form_dialog, icon,
    label, overlay, preferences_group, preferences_page, row, style::Style,
};

use crate::{
    applets::flat_button,
    rows::{Pill, installed_settings, pill, row_button, write},
    window::{Message as Shown, Page, Ui},
};

struct Action {
    key: &'static str,
    title: &'static str,
    group: &'static str,
    meridian: bool,
    subtitle: Option<&'static str>,
}

const fn action(key: &'static str, title: &'static str, group: &'static str) -> Action {
    Action {
        key,
        title,
        group,
        meridian: false,
        subtitle: None,
    }
}

const fn meridian(key: &'static str, title: &'static str, group: &'static str) -> Action {
    Action {
        meridian: true,
        ..action(key, title, group)
    }
}

const ACTIONS: [Action; 56] = [
    action("close", gettext_noop("Close Window"), "windows"),
    action(
        "switch-applications",
        gettext_noop("Switch Windows"),
        "windows",
    ),
    action(
        "switch-applications-backward",
        gettext_noop("Switch Windows Backwards"),
        "windows",
    ),
    action(
        "switch-group",
        gettext_noop("Switch Windows of an App"),
        "windows",
    ),
    action(
        "switch-group-backward",
        gettext_noop("Switch Windows of an App Backwards"),
        "windows",
    ),
    action("minimize", gettext_noop("Minimize Window"), "windows"),
    action("maximize", gettext_noop("Maximize Window"), "windows"),
    action("unmaximize", gettext_noop("Restore Window"), "windows"),
    meridian("tile-left", gettext_noop("Tile Window Left"), "windows"),
    meridian("tile-right", gettext_noop("Tile Window Right"), "windows"),
    action(
        "toggle-maximized",
        gettext_noop("Maximize or Restore Window"),
        "windows",
    ),
    meridian(
        "toggle-fullscreen",
        gettext_noop("Fullscreen or Restore Window"),
        "windows",
    ),
    action(
        "switch-to-workspace-left",
        gettext_noop("Switch to Left Workspace"),
        "workspaces",
    ),
    action(
        "switch-to-workspace-right",
        gettext_noop("Switch to Right Workspace"),
        "workspaces",
    ),
    action(
        "switch-to-workspace-1",
        gettext_noop("Switch to Workspace 1"),
        "workspaces",
    ),
    action(
        "switch-to-workspace-2",
        gettext_noop("Switch to Workspace 2"),
        "workspaces",
    ),
    action(
        "switch-to-workspace-3",
        gettext_noop("Switch to Workspace 3"),
        "workspaces",
    ),
    action(
        "switch-to-workspace-4",
        gettext_noop("Switch to Workspace 4"),
        "workspaces",
    ),
    action(
        "switch-to-workspace-last",
        gettext_noop("Switch to Last Workspace"),
        "workspaces",
    ),
    action(
        "move-to-workspace-left",
        gettext_noop("Move Window to Left Workspace"),
        "workspaces",
    ),
    action(
        "move-to-workspace-right",
        gettext_noop("Move Window to Right Workspace"),
        "workspaces",
    ),
    action(
        "move-to-workspace-1",
        gettext_noop("Move Window to Workspace 1"),
        "workspaces",
    ),
    action(
        "move-to-workspace-2",
        gettext_noop("Move Window to Workspace 2"),
        "workspaces",
    ),
    action(
        "move-to-workspace-3",
        gettext_noop("Move Window to Workspace 3"),
        "workspaces",
    ),
    action(
        "move-to-workspace-4",
        gettext_noop("Move Window to Workspace 4"),
        "workspaces",
    ),
    action(
        "move-to-workspace-last",
        gettext_noop("Move Window to Last Workspace"),
        "workspaces",
    ),
    meridian(
        "scratchpad",
        gettext_noop("Show or Hide the Scratchpad"),
        "workspaces",
    ),
    meridian(
        "move-to-scratchpad",
        gettext_noop("Move Window to or From the Scratchpad"),
        "workspaces",
    ),
    action(
        "switch-input-source",
        gettext_noop("Next Input Source"),
        "typing",
    ),
    action(
        "switch-input-source-backward",
        gettext_noop("Previous Input Source"),
        "typing",
    ),
    meridian("terminal", gettext_noop("Open Terminal"), "system"),
    meridian("home-folder", gettext_noop("Open Home Folder"), "system"),
    meridian("lock-screen", gettext_noop("Lock Screen"), "system"),
    Action {
        subtitle: Some(gettext_noop("Pressing Super alone shows it too")),
        ..meridian("overview", gettext_noop("Show the Overview"), "system")
    },
    meridian("show-desktop", gettext_noop("Show the Desktop"), "system"),
    Action {
        subtitle: Some(gettext_noop(
            "From a window that has every key to itself, such as a remote desktop",
        )),
        ..meridian(
            "restore-shortcuts",
            gettext_noop("Take Back Shortcuts"),
            "system",
        )
    },
    meridian("show-apps", gettext_noop("Show the Apps"), "system"),
    meridian("search", gettext_noop("Search"), "system"),
    meridian("screenshot", gettext_noop("Take a Screenshot"), "system"),
    meridian(
        "screenshot-screen",
        gettext_noop("Take a Screenshot of the Screen"),
        "system",
    ),
    meridian(
        "screenshot-window",
        gettext_noop("Take a Screenshot of a Window"),
        "system",
    ),
    meridian("record-screen", gettext_noop("Record the Screen"), "system"),
    meridian(
        "clipboard-history",
        gettext_noop("Show the Clipboard History"),
        "system",
    ),
    meridian("emoji-picker", gettext_noop("Pick an Emoji"), "system"),
    meridian(
        "pick-color",
        gettext_noop("Pick a Colour on the Screen"),
        "system",
    ),
    meridian(
        "performance-overlay",
        gettext_noop("Show Frame Rate and Delays"),
        "system",
    ),
    meridian(
        "toggle-style",
        gettext_noop("Switch Between Light and Dark"),
        "system",
    ),
    meridian("volume-up", gettext_noop("Volume Up"), "media"),
    meridian("volume-down", gettext_noop("Volume Down"), "media"),
    meridian("volume-mute", gettext_noop("Mute"), "media"),
    meridian("mic-mute", gettext_noop("Mute Microphone"), "media"),
    meridian("play-pause", gettext_noop("Play or Pause"), "media"),
    meridian("next-track", gettext_noop("Next Track"), "media"),
    meridian("previous-track", gettext_noop("Previous Track"), "media"),
    meridian("brightness-up", gettext_noop("Brightness Up"), "media"),
    meridian("brightness-down", gettext_noop("Brightness Down"), "media"),
];

const CUSTOM_SHORTCUTS: &str = "custom-shortcuts";
const APP_SHORTCUTS: &str = "app-shortcuts";

const GROUPS: [(&str, &str); 5] = [
    ("windows", gettext_noop("Windows")),
    ("workspaces", gettext_noop("Workspaces")),
    ("typing", gettext_noop("Typing")),
    ("system", gettext_noop("System")),
    ("media", gettext_noop("Sound, Media and Brightness")),
];

const DIALOG_WIDTH: f32 = 420.0;
const STATUS_ICON: f32 = 96.0;
const STATUS_TITLE_FONT: &str = "Adwaita Sans ExtraBold 13.75";
const KEYCAP: f32 = 28.0;
const KEYCAP_SIDES: f32 = 6.0;
const KEYCAP_FONT: &str = "Adwaita Sans 10";
const KEYCAP_RADIUS: f32 = 6.0;

/// What a shortcut can belong to: an action of [`ACTIONS`], the custom
/// shortcut at an index of custom-shortcuts, or the app's shortcut at an
/// index of app-shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    Action(usize),
    Custom(usize),
    App(usize),
}

#[derive(Clone, glib::Variant)]
struct CustomShortcut {
    name: String,
    command: String,
    accelerator: String,
}

impl CustomShortcut {
    fn title(&self) -> &str {
        if self.name.is_empty() {
            &self.command
        } else {
            &self.name
        }
    }
}

#[derive(Clone, glib::Variant)]
struct AppShortcut {
    app_id: String,
    id: String,
    description: String,
    accelerator: String,
}

#[derive(Clone)]
struct Taken {
    accelerator: String,
    holder: Holder,
}

struct Recording {
    target: Holder,
    taken: Option<Taken>,
}

struct Editing {
    index: Option<usize>,
    name: String,
    command: String,
}

#[derive(Clone)]
pub enum Message {
    Record(Holder),
    Replace,
    Reset,
    CloseRecording,
    Edit(Option<usize>),
    Name(String),
    Command(String),
    Save,
    CloseEditing,
    RemoveCustom(usize),
    RemoveApp(usize),
}

struct Shortcuts {
    keybindings: Option<gio::Settings>,
    meridian: Option<gio::Settings>,
    recording: Option<Recording>,
    editing: Option<Editing>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Shortcuts {
        keybindings: installed_settings(sender, "org.gnome.desktop.wm.keybindings"),
        meridian: installed_settings(sender, "org.meridian.keybindings"),
        recording: None,
        editing: None,
    })
}

impl Shortcuts {
    fn settings_of(&self, action: &Action) -> Option<&gio::Settings> {
        if action.meridian {
            self.meridian.as_ref()
        } else {
            self.keybindings.as_ref()
        }
    }

    fn actions(&self) -> impl Iterator<Item = (usize, &'static Action)> + '_ {
        ACTIONS
            .iter()
            .enumerate()
            .filter(|(_, action)| self.settings_of(action).is_some())
    }

    fn accelerators_of(&self, holder: Holder) -> Vec<String> {
        match holder {
            Holder::Action(index) => {
                let action = &ACTIONS[index];
                self.settings_of(action)
                    .map(|settings| {
                        settings
                            .strv(action.key)
                            .iter()
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default()
            }
            Holder::Custom(index) => self
                .custom_shortcuts()
                .into_iter()
                .nth(index)
                .map(|shortcut| shortcut.accelerator)
                .filter(|accelerator| !accelerator.is_empty())
                .into_iter()
                .collect(),
            Holder::App(index) => self
                .app_shortcuts()
                .into_iter()
                .nth(index)
                .map(|shortcut| shortcut.accelerator)
                .filter(|accelerator| !accelerator.is_empty())
                .into_iter()
                .collect(),
        }
    }

    fn set_accelerators(&self, holder: Holder, accelerators: &[String]) {
        match holder {
            Holder::Action(index) => {
                let action = &ACTIONS[index];
                if let Some(settings) = self.settings_of(action) {
                    write(settings, action.key, &accelerators.to_variant());
                }
            }
            Holder::Custom(index) => {
                let mut shortcuts = self.custom_shortcuts();
                if let Some(shortcut) = shortcuts.get_mut(index) {
                    shortcut.accelerator = accelerators.first().cloned().unwrap_or_default();
                    self.set_custom_shortcuts(&shortcuts);
                }
            }
            Holder::App(index) => {
                let mut shortcuts = self.app_shortcuts();
                if let Some(shortcut) = shortcuts.get_mut(index) {
                    shortcut.accelerator = accelerators.first().cloned().unwrap_or_default();
                    self.set_app_shortcuts(&shortcuts);
                }
            }
        }
    }

    fn title_of(&self, holder: Holder) -> String {
        match holder {
            Holder::Action(index) => gettext(ACTIONS[index].title),
            Holder::Custom(index) => self
                .custom_shortcuts()
                .get(index)
                .map(|shortcut| shortcut.title().to_owned())
                .unwrap_or_default(),
            Holder::App(index) => self
                .app_shortcuts()
                .get(index)
                .map(|shortcut| shortcut.description.clone())
                .unwrap_or_default(),
        }
    }

    fn custom_shortcuts(&self) -> Vec<CustomShortcut> {
        self.meridian
            .as_ref()
            .map(|meridian| meridian.get(CUSTOM_SHORTCUTS))
            .unwrap_or_default()
    }

    fn set_custom_shortcuts(&self, shortcuts: &[CustomShortcut]) {
        if let Some(meridian) = &self.meridian {
            write(meridian, CUSTOM_SHORTCUTS, &shortcuts.to_variant());
        }
    }

    fn app_shortcuts(&self) -> Vec<AppShortcut> {
        self.meridian
            .as_ref()
            .map(|meridian| meridian.get(APP_SHORTCUTS))
            .unwrap_or_default()
    }

    fn set_app_shortcuts(&self, shortcuts: &[AppShortcut]) {
        if let Some(meridian) = &self.meridian {
            write(meridian, APP_SHORTCUTS, &shortcuts.to_variant());
        }
    }

    fn holder_of(&self, accelerator: &str, except: Holder) -> Option<Holder> {
        let holds = |holder: Holder| {
            holder != except
                && self
                    .accelerators_of(holder)
                    .iter()
                    .any(|candidate| accelerator::same(candidate, accelerator))
        };
        let actions = self.actions().map(|(index, _)| Holder::Action(index));
        let custom = (0..self.custom_shortcuts().len()).map(Holder::Custom);
        let apps = (0..self.app_shortcuts().len()).map(Holder::App);
        actions
            .chain(custom)
            .chain(apps)
            .find(|holder| holds(*holder))
    }

    fn release(&self, holder: Holder, accelerator: &str) {
        let kept: Vec<String> = self
            .accelerators_of(holder)
            .into_iter()
            .filter(|candidate| !accelerator::same(candidate, accelerator))
            .collect();
        self.set_accelerators(holder, &kept);
    }

    fn restore_shortcut(&self) -> Option<String> {
        self.meridian
            .as_ref()?
            .strv("restore-shortcuts")
            .first()
            .map(ToString::to_string)
    }

    fn record(&mut self, accelerator: &str) {
        let Some(target) = self.recording.as_ref().map(|recording| recording.target) else {
            return;
        };
        match self.holder_of(accelerator, target) {
            None => {
                self.set_accelerators(target, &[accelerator.to_owned()]);
                self.recording = None;
            }
            Some(holder) => {
                if let Some(recording) = &mut self.recording {
                    recording.taken = Some(Taken {
                        accelerator: accelerator.to_owned(),
                        holder,
                    });
                }
            }
        }
    }

    fn struck(&mut self, keystroke: &Keystroke) {
        if !keystroke.pressed {
            return;
        }
        let held = keystroke.modifiers;
        let bare = held == Modifiers::default();
        if bare && keystroke.keysym == Keysym::Escape {
            self.recording = None;
            return;
        }
        if bare && keystroke.keysym == Keysym::BackSpace {
            if let Some(recording) = self.recording.take() {
                self.set_accelerators(recording.target, &[]);
            }
            return;
        }
        // A key that types something would stop typing it.
        let shifted_at_most = !held.control && !held.alt && !held.logo;
        if shifted_at_most
            && keystroke
                .keysym
                .key_char()
                .is_some_and(|typed| !typed.is_control())
        {
            return;
        }
        if let Some(accelerator) = accelerator::of(keystroke) {
            self.record(&accelerator);
        }
    }

    fn action_row(&self, style: &Style, index: usize, action: &Action) -> View<Shown> {
        let subtitle = action.subtitle.map(gettext).unwrap_or_default();
        action_row(
            style,
            gettext(action.title),
            subtitle,
            [],
            [keycaps(&self.accelerators_of(Holder::Action(index)))],
            Some(Shown::Shortcuts(Message::Record(Holder::Action(index)))),
        )
        .key(action.key)
    }

    fn custom_group(&self, style: &Style) -> View<Shown> {
        let rows: Vec<View<Shown>> = self
            .custom_shortcuts()
            .into_iter()
            .enumerate()
            .map(|(index, shortcut)| {
                let subtitle = if shortcut.name.is_empty() {
                    String::new()
                } else {
                    shortcut.command.clone()
                };
                action_row(
                    style,
                    shortcut.title(),
                    subtitle,
                    [],
                    [
                        keycaps(&self.accelerators_of(Holder::Custom(index))),
                        row_button(
                            "document-edit-symbolic",
                            &gettext("Edit"),
                            Shown::Shortcuts(Message::Edit(Some(index))),
                        ),
                        row_button(
                            "user-trash-symbolic",
                            &gettext("Remove"),
                            Shown::Shortcuts(Message::RemoveCustom(index)),
                        ),
                    ],
                    Some(Shown::Shortcuts(Message::Record(Holder::Custom(index)))),
                )
                .key(("custom", index))
            })
            .collect();
        let add = flat_button(
            Some("list-add-symbolic"),
            None,
            &gettext("Add Shortcut"),
            Shown::Shortcuts(Message::Edit(None)),
        )
        .key("add");
        preferences_group(
            gettext("Custom Shortcuts"),
            gettext("Run a command of your own"),
            Some(add),
            (!rows.is_empty()).then(|| boxed_list(style, false, None, rows)),
        )
        .key("custom")
    }

    fn apps_group(&self, style: &Style) -> Option<View<Shown>> {
        let rows: Vec<View<Shown>> = self
            .app_shortcuts()
            .into_iter()
            .enumerate()
            .map(|(index, shortcut)| {
                action_row(
                    style,
                    shortcut.description.clone(),
                    app_name(&shortcut.app_id),
                    [],
                    [
                        keycaps(&self.accelerators_of(Holder::App(index))),
                        row_button(
                            "user-trash-symbolic",
                            &gettext("Remove"),
                            Shown::Shortcuts(Message::RemoveApp(index)),
                        ),
                    ],
                    Some(Shown::Shortcuts(Message::Record(Holder::App(index)))),
                )
                .key(("app", index))
            })
            .collect();
        (!rows.is_empty()).then(|| {
            preferences_group(
                gettext("Apps"),
                gettext("Shortcuts apps were allowed to have in every app"),
                None,
                [boxed_list(style, false, None, rows)],
            )
            .key("apps")
        })
    }

    fn recording_dialog(&self, style: &Style, recording: &Recording) -> View<Shown> {
        // A custom or an app's shortcut has no default to go back to.
        let customized = match recording.target {
            Holder::Action(index) => {
                let action = &ACTIONS[index];
                self.settings_of(action)
                    .is_some_and(|settings| settings.user_value(action.key).is_some())
            }
            Holder::Custom(_) | Holder::App(_) => false,
        };
        let description = match &recording.taken {
            None => gettext("Press the new shortcut, Esc to cancel, or Backspace to turn it off"),
            Some(taken) => gettext_f(
                "{shortcut} is used for {action}. Replace it there, or press another shortcut",
                &[
                    ("shortcut", &accelerator::label(&taken.accelerator)),
                    ("action", &self.title_of(taken.holder)),
                ],
            ),
        };
        let reset = pill(style, gettext("Reset"), Pill::Plain);
        let reset = if customized {
            reset.on_press(Shown::Shortcuts(Message::Reset))
        } else {
            reset
                .sensitive(false)
                .opacity(meridian_toolkit::style::DISABLED)
        };
        let mut buttons = vec![reset.key("reset")];
        if recording.taken.is_some() {
            buttons.push(
                pill(style, gettext("Replace"), Pill::Suggested)
                    .on_press(Shown::Shortcuts(Message::Replace))
                    .key("replace"),
            );
        }
        let content = column([
            icon(
                "preferences-desktop-keyboard-shortcuts-symbolic",
                STATUS_ICON,
            )
            .opacity(0.5)
            .align(Align::Center, Align::Center),
            label(self.title_of(recording.target))
                .font(STATUS_TITLE_FONT)
                .wrap()
                .centred()
                .margin(Sides {
                    top: 12.0,
                    ..Sides::default()
                })
                .key("title"),
            label(description).wrap().centred().key("description"),
            row(buttons)
                .spacing(12.0)
                .align(Align::Center, Align::Center)
                .margin(Sides {
                    top: 14.0,
                    ..Sides::default()
                })
                .key("buttons"),
        ])
        .spacing(12.0)
        .margin(Sides {
            top: 20.0,
            right: 18.0,
            bottom: 24.0,
            left: 18.0,
        });
        dialog(
            style,
            "",
            DIALOG_WIDTH,
            Shown::Shortcuts(Message::CloseRecording),
            content,
        )
    }

    fn editing_dialog(ui: &Ui, style: &Style, editing: &Editing) -> View<Shown> {
        let field = |id: &'static str, title: String, text: &str, typed: fn(String) -> Message| {
            let draft = format!("shortcut:{id}");
            let focused = ui.draft(&draft).is_some();
            let field = entry(text)
                .on_input(move |text| Shown::Shortcuts(typed(text)))
                .on_submit(Shown::Shortcuts(Message::Save))
                .on_focus(move |focused| {
                    if focused {
                        Shown::Draft(draft.clone(), String::new())
                    } else {
                        Shown::Undraft(draft.clone())
                    }
                })
                .align(Align::Fill, Align::Center);
            let field = if id == "name" {
                field.take_focus("name")
            } else {
                field
            };
            entry_row(style, title, focused, text.is_empty(), field, []).key(id)
        };
        let (title, confirm) = if editing.index.is_some() {
            (gettext("Edit Shortcut"), gettext("Save"))
        } else {
            (gettext("Add Shortcut"), gettext("Add"))
        };
        let content = preferences_page([preferences_group(
            "",
            "",
            None,
            [boxed_list(
                style,
                false,
                None,
                [
                    field("name", gettext("Name"), &editing.name, Message::Name),
                    field(
                        "command",
                        gettext("Command"),
                        &editing.command,
                        Message::Command,
                    ),
                ],
            )],
        )])
        .grows_to(ui.dialog_room());
        form_dialog(
            style,
            title,
            DIALOG_WIDTH,
            (gettext("Cancel"), Shown::Shortcuts(Message::CloseEditing)),
            (
                confirm,
                (!editing.command.trim().is_empty()).then_some(Shown::Shortcuts(Message::Save)),
            ),
            content,
        )
    }
}

impl Page for Shortcuts {
    #[expect(clippy::too_many_lines, reason = "a case for each message")]
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Shortcuts(message) => message,
            Shown::Struck(keystroke) if self.recording.is_some() => {
                self.struck(keystroke);
                return;
            }
            &Shown::ShortcutsTakenBack(held) => {
                // Meridian keeps them until the window is focused again, so
                // while this one waits on Replace, any other shortcut pressed
                // is meridian's.
                if self.recording.is_some()
                    && let Some(restore) = self.restore_shortcut()
                    && accelerator::modifiers(&restore) == Some(held)
                {
                    self.record(&restore);
                }
                return;
            }
            Shown::Escape if self.editing.is_some() => &Message::CloseEditing,
            _ => return,
        };
        match message {
            &Message::Record(target) => {
                self.recording = Some(Recording {
                    target,
                    taken: None,
                });
            }
            Message::Replace => {
                if let Some(Taken {
                    accelerator,
                    holder,
                }) = self
                    .recording
                    .as_mut()
                    .and_then(|recording| recording.taken.take())
                {
                    self.release(holder, &accelerator);
                    self.record(&accelerator);
                }
            }
            Message::Reset => {
                if let Some(Recording {
                    target: Holder::Action(index),
                    ..
                }) = self.recording.take()
                {
                    let action = &ACTIONS[index];
                    if let Some(settings) = self.settings_of(action) {
                        settings.reset(action.key);
                    }
                }
            }
            Message::CloseRecording => self.recording = None,
            &Message::Edit(index) => {
                let shortcuts = self.custom_shortcuts();
                let editing =
                    index.and_then(|index| shortcuts.get(index).map(|shown| (index, shown)));
                self.editing = Some(match editing {
                    Some((index, shortcut)) => Editing {
                        index: Some(index),
                        name: shortcut.name.clone(),
                        command: shortcut.command.clone(),
                    },
                    None => Editing {
                        index: None,
                        name: String::new(),
                        command: String::new(),
                    },
                });
            }
            Message::Name(text) => {
                if let Some(editing) = &mut self.editing {
                    editing.name.clone_from(text);
                }
            }
            Message::Command(text) => {
                if let Some(editing) = &mut self.editing {
                    editing.command.clone_from(text);
                }
            }
            Message::Save => {
                let Some(editing) = self
                    .editing
                    .take_if(|editing| !editing.command.trim().is_empty())
                else {
                    return;
                };
                let mut shortcuts = self.custom_shortcuts();
                let (name, command) = (
                    editing.name.trim().to_owned(),
                    editing.command.trim().to_owned(),
                );
                let added = if let Some(shortcut) =
                    editing.index.and_then(|index| shortcuts.get_mut(index))
                {
                    shortcut.name = name;
                    shortcut.command = command;
                    None
                } else {
                    shortcuts.push(CustomShortcut {
                        name,
                        command,
                        accelerator: String::new(),
                    });
                    Some(shortcuts.len() - 1)
                };
                self.set_custom_shortcuts(&shortcuts);
                // A new one is no use until it has a shortcut.
                if let Some(added) = added {
                    self.recording = Some(Recording {
                        target: Holder::Custom(added),
                        taken: None,
                    });
                }
            }
            Message::CloseEditing => self.editing = None,
            &Message::RemoveCustom(index) => {
                let mut kept = self.custom_shortcuts();
                if index < kept.len() {
                    kept.remove(index);
                    self.set_custom_shortcuts(&kept);
                }
            }
            &Message::RemoveApp(index) => {
                let mut kept = self.app_shortcuts();
                if index < kept.len() {
                    kept.remove(index);
                    self.set_app_shortcuts(&kept);
                }
            }
        }
    }

    fn view(&self, _: &Ui, style: &Style) -> View<Shown> {
        let mut groups: Vec<View<Shown>> = GROUPS
            .iter()
            .filter_map(|&(id, title)| {
                let rows: Vec<View<Shown>> = self
                    .actions()
                    .filter(|(_, action)| action.group == id)
                    .map(|(index, action)| self.action_row(style, index, action))
                    .collect();
                (!rows.is_empty()).then(|| {
                    preferences_group(
                        gettext(title),
                        "",
                        None,
                        [boxed_list(style, false, None, rows)],
                    )
                    .key(id)
                })
            })
            .collect();
        if self.meridian.is_some() {
            groups.push(self.custom_group(style));
            groups.extend(self.apps_group(style));
        }
        preferences_page(groups)
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        if let Some(recording) = &self.recording {
            return Some(self.recording_dialog(style, recording));
        }
        let editing = self.editing.as_ref()?;
        Some(Self::editing_dialog(ui, style, editing))
    }

    fn keeps_keys(&self) -> bool {
        self.recording.is_some()
    }
}

fn app_name(app_id: &str) -> String {
    gio_unix::DesktopAppInfo::new(&format!("{app_id}.desktop"))
        .map_or_else(|| app_id.to_owned(), |app| app.display_name().to_string())
}

/// The keys of the first two shortcuts of `accelerators`, each in a cap,
/// leaving out the keypad's copies of other keys so a row keeps room for
/// its title; Disabled for none.
fn keycaps(accelerators: &[String]) -> View<Shown> {
    let shown: Vec<Vec<String>> = accelerators
        .iter()
        .filter(|accelerator| !accelerator::on_keypad(accelerator))
        .map(|accelerator| accelerator::parts(accelerator))
        .filter(|parts| !parts.is_empty())
        .take(2)
        .collect();
    if shown.is_empty() {
        return label(gettext("Disabled")).opacity(meridian_toolkit::style::DIM);
    }
    let mut parts: Vec<View<Shown>> = Vec::new();
    for (at, keys) in shown.into_iter().enumerate() {
        if at > 0 {
            parts.push(
                label("/")
                    .opacity(meridian_toolkit::style::DIM)
                    .align(Align::Center, Align::Center),
            );
        }
        for key in keys {
            parts.push(
                overlay([label(key)
                    .font(KEYCAP_FONT)
                    .align(Align::Center, Align::Center)
                    .margin(Sides {
                        left: KEYCAP_SIDES,
                        right: KEYCAP_SIDES,
                        ..Sides::default()
                    })])
                .least(KEYCAP, KEYCAP)
                .radius(KEYCAP_RADIUS)
                .fill(Paint::Current(0.1))
                .box_shadow(BoxShadow {
                    offset: Point { x: 0.0, y: -2.0 },
                    blur: 0.0,
                    spread: 0.0,
                    color: [0.0, 0.0, 0.0, 0.12],
                    inset: true,
                })
                .align(Align::Center, Align::Center),
            );
        }
    }
    row(parts).spacing(6.0)
}
