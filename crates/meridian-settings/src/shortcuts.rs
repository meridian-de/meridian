//! The shortcuts meridian takes before the focused window sees the keys.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;
use meridian_i18n::{gettext, gettext_f, gettext_noop};

use crate::rows::{builder, installed_settings, object, row_button, write};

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

const ACTIONS: [Action; 55] = [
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
const ABOVE_TAB: &str = "Above_Tab";

const MODIFIERS: gdk::ModifierType = gdk::ModifierType::SHIFT_MASK
    .union(gdk::ModifierType::CONTROL_MASK)
    .union(gdk::ModifierType::ALT_MASK)
    .union(gdk::ModifierType::SUPER_MASK);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Holder {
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

#[derive(Clone, glib::Variant)]
struct AppShortcut {
    app_id: String,
    id: String,
    description: String,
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

struct Shortcuts {
    page: gtk::Widget,
    custom_group: adw::PreferencesGroup,
    apps_group: adw::PreferencesGroup,
    keybindings: Option<gio::Settings>,
    meridian: Option<gio::Settings>,
    labels: Vec<(usize, adw::ShortcutLabel)>,
    custom_rows: RefCell<Vec<adw::ActionRow>>,
    app_rows: RefCell<Vec<adw::ActionRow>>,
}

struct Taken {
    accelerator: String,
    holder: Holder,
}

struct Recording {
    target: Holder,
    dialog: adw::Dialog,
    status: adw::StatusPage,
    replace: gtk::Button,
    taken: RefCell<Option<Taken>>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("shortcuts");
    let page: gtk::Widget = object(&builder, "page");
    let keybindings = installed_settings("org.gnome.desktop.wm.keybindings");
    let meridian = installed_settings("org.meridian.keybindings");

    let mut rows = Vec::new();
    let mut labels = Vec::new();
    for (index, action) in ACTIONS.iter().enumerate() {
        let group: adw::PreferencesGroup = object(&builder, action.group);
        let settings = if action.meridian {
            &meridian
        } else {
            &keybindings
        };
        if settings.is_none() {
            group.set_visible(false);
            continue;
        }
        let row = adw::ActionRow::builder()
            .title(gettext(action.title))
            .activatable(true)
            .build();
        if let Some(subtitle) = action.subtitle {
            row.set_subtitle(&gettext(subtitle));
        }
        let label = shortcut_label("");
        row.add_suffix(&label);
        group.add(&row);
        rows.push((index, row));
        labels.push((index, label));
    }

    let shortcuts = Rc::new(Shortcuts {
        page: page.clone(),
        custom_group: object(&builder, "custom"),
        apps_group: object(&builder, "apps"),
        keybindings,
        meridian,
        labels,
        custom_rows: RefCell::default(),
        app_rows: RefCell::default(),
    });
    for (index, row) in rows {
        let weak = Rc::downgrade(&shortcuts);
        row.connect_activated(move |_| {
            if let Some(shortcuts) = weak.upgrade() {
                shortcuts.choose_shortcut(Holder::Action(index));
            }
        });
    }
    for (index, _) in &shortcuts.labels {
        shortcuts.show_shortcut(*index);
    }
    if shortcuts.meridian.is_some() {
        shortcuts.show_custom_shortcuts();
        shortcuts.show_app_shortcuts();
    } else {
        shortcuts.custom_group.set_visible(false);
    }
    for (settings, on_meridian) in [(&shortcuts.keybindings, false), (&shortcuts.meridian, true)] {
        let Some(settings) = settings else {
            continue;
        };
        let weak = Rc::downgrade(&shortcuts);
        settings.connect_changed(None, move |_, key| {
            let Some(shortcuts) = weak.upgrade() else {
                return;
            };
            if on_meridian && key == CUSTOM_SHORTCUTS {
                shortcuts.show_custom_shortcuts();
                return;
            }
            if on_meridian && key == APP_SHORTCUTS {
                shortcuts.show_app_shortcuts();
                return;
            }
            for (index, _) in &shortcuts.labels {
                let action = &ACTIONS[*index];
                if action.meridian == on_meridian && action.key == key {
                    shortcuts.show_shortcut(*index);
                }
            }
        });
    }
    // The button keeps the rest for as long as the page is shown.
    let keeper = Rc::clone(&shortcuts);
    object::<gtk::Button>(&builder, "add_custom")
        .connect_clicked(move |_| keeper.edit_custom_shortcut(None));
    page
}

impl Shortcuts {
    fn settings_of(&self, action: &Action) -> &gio::Settings {
        let settings = if action.meridian {
            &self.meridian
        } else {
            &self.keybindings
        };
        settings
            .as_ref()
            .expect("actions are only shown with their settings")
    }

    fn accelerators_of(&self, holder: Holder) -> Vec<String> {
        match holder {
            Holder::Action(index) => {
                let action = &ACTIONS[index];
                self.settings_of(action)
                    .strv(action.key)
                    .iter()
                    .map(ToString::to_string)
                    .collect()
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
                write(
                    self.settings_of(action),
                    action.key,
                    &accelerators.to_variant(),
                );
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

    fn show_shortcut(&self, index: usize) {
        if let Some((_, label)) = self.labels.iter().find(|(shown, _)| *shown == index) {
            label.set_accelerator(&shown(&self.accelerators_of(Holder::Action(index))));
        }
    }

    fn show_custom_shortcuts(self: &Rc<Self>) {
        for row in self.custom_rows.take() {
            self.custom_group.remove(&row);
        }
        let mut rows = Vec::new();
        for (index, shortcut) in self.custom_shortcuts().into_iter().enumerate() {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(shortcut.title())
                .activatable(true)
                .build();
            if !shortcut.name.is_empty() {
                row.set_subtitle(&shortcut.command);
            }
            row.add_suffix(&shortcut_label(&shown(
                &self.accelerators_of(Holder::Custom(index)),
            )));
            let edit = row_button("document-edit-symbolic", &gettext("Edit"));
            let remove = row_button("user-trash-symbolic", &gettext("Remove"));
            row.add_suffix(&edit);
            row.add_suffix(&remove);
            let weak = Rc::downgrade(self);
            row.connect_activated(move |_| {
                if let Some(shortcuts) = weak.upgrade() {
                    shortcuts.choose_shortcut(Holder::Custom(index));
                }
            });
            let weak = Rc::downgrade(self);
            edit.connect_clicked(move |_| {
                if let Some(shortcuts) = weak.upgrade() {
                    shortcuts.edit_custom_shortcut(Some(index));
                }
            });
            let weak = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                if let Some(shortcuts) = weak.upgrade() {
                    let mut kept = shortcuts.custom_shortcuts();
                    if index < kept.len() {
                        kept.remove(index);
                        shortcuts.set_custom_shortcuts(&kept);
                    }
                }
            });
            self.custom_group.add(&row);
            rows.push(row);
        }
        self.custom_rows.replace(rows);
    }

    fn show_app_shortcuts(self: &Rc<Self>) {
        for row in self.app_rows.take() {
            self.apps_group.remove(&row);
        }
        let mut rows = Vec::new();
        for (index, shortcut) in self.app_shortcuts().into_iter().enumerate() {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&shortcut.description)
                .subtitle(app_name(&shortcut.app_id))
                .activatable(true)
                .build();
            row.add_suffix(&shortcut_label(&shown(
                &self.accelerators_of(Holder::App(index)),
            )));
            let remove = row_button("user-trash-symbolic", &gettext("Remove"));
            row.add_suffix(&remove);
            let weak = Rc::downgrade(self);
            row.connect_activated(move |_| {
                if let Some(shortcuts) = weak.upgrade() {
                    shortcuts.choose_shortcut(Holder::App(index));
                }
            });
            let weak = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                if let Some(shortcuts) = weak.upgrade() {
                    let mut kept = shortcuts.app_shortcuts();
                    if index < kept.len() {
                        kept.remove(index);
                        shortcuts.set_app_shortcuts(&kept);
                    }
                }
            });
            self.apps_group.add(&row);
            rows.push(row);
        }
        self.apps_group.set_visible(!rows.is_empty());
        self.app_rows.replace(rows);
    }

    fn holder_of(&self, accelerator: &str, except: Holder) -> Option<Holder> {
        let holds = |holder: Holder| {
            holder != except
                && self
                    .accelerators_of(holder)
                    .iter()
                    .any(|candidate| same_shortcut(candidate, accelerator))
        };
        let actions = self.labels.iter().map(|(index, _)| Holder::Action(*index));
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
            .filter(|candidate| !same_shortcut(candidate, accelerator))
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

    fn record(&self, recording: &Recording, accelerator: &str) {
        let Some(holder) = self.holder_of(accelerator, recording.target) else {
            self.set_accelerators(recording.target, &[accelerator.to_owned()]);
            recording.dialog.close();
            return;
        };
        recording
            .status
            .set_description(Some(&glib::markup_escape_text(&gettext_f(
                "{shortcut} is used for {action}. Replace it there, or press another shortcut",
                &[
                    ("shortcut", &label_of(accelerator)),
                    ("action", &self.title_of(holder)),
                ],
            ))));
        recording.replace.set_visible(true);
        recording.taken.replace(Some(Taken {
            accelerator: accelerator.to_owned(),
            holder,
        }));
    }

    fn choose_shortcut(self: &Rc<Self>, target: Holder) {
        let builder = builder("set-shortcut");
        let recording = Rc::new(Recording {
            target,
            dialog: object(&builder, "dialog"),
            status: object(&builder, "status"),
            replace: object(&builder, "replace"),
            taken: RefCell::default(),
        });
        recording.status.set_title(&self.title_of(target));

        // A custom or an app's shortcut has no default to go back to.
        let reset: gtk::Button = object(&builder, "reset");
        let customized = match target {
            Holder::Action(index) => {
                let action = &ACTIONS[index];
                self.settings_of(action).user_value(action.key).is_some()
            }
            Holder::Custom(_) | Holder::App(_) => false,
        };
        reset.set_sensitive(customized);
        let (weak, dialog) = (Rc::downgrade(self), recording.dialog.downgrade());
        reset.connect_clicked(move |_| {
            if let (Some(shortcuts), Some(dialog), Holder::Action(index)) =
                (weak.upgrade(), dialog.upgrade(), target)
            {
                let action = &ACTIONS[index];
                shortcuts.settings_of(action).reset(action.key);
                dialog.close();
            }
        });
        let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(&recording));
        recording.replace.connect_clicked(move |_| {
            let (Some(shortcuts), Some(recording)) = (weak.upgrade(), owner.upgrade()) else {
                return;
            };
            let taken = recording.taken.take();
            if let Some(Taken {
                accelerator,
                holder,
            }) = taken
            {
                shortcuts.release(holder, &accelerator);
                shortcuts.record(&recording, &accelerator);
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(&recording));
        keys.connect_key_pressed(move |controller, keyval, keycode, state| {
            if let (Some(shortcuts), Some(recording)) = (weak.upgrade(), owner.upgrade()) {
                shortcuts.pressed(&recording, controller, keyval, keycode, state);
            }
            glib::Propagation::Stop
        });
        recording.dialog.add_controller(keys);

        // Otherwise meridian would act on the shortcuts it already has instead
        // of letting them through to be recorded. All but the one that takes
        // them back, which is known to be pressed when they are taken back
        // while its modifiers are held.
        let taken_back = Rc::new(Cell::new(None));
        let (weak, owner, handler) = (
            Rc::downgrade(self),
            Rc::downgrade(&recording),
            Rc::clone(&taken_back),
        );
        recording.dialog.connect_map(move |dialog| {
            let Some(toplevel) = toplevel_of(dialog) else {
                return;
            };
            toplevel.inhibit_system_shortcuts(None::<&gdk::Event>);
            let (weak, owner) = (weak.clone(), owner.clone());
            handler.set(Some(toplevel.connect_shortcuts_inhibited_notify(
                move |toplevel| {
                    let (Some(shortcuts), Some(recording)) = (weak.upgrade(), owner.upgrade())
                    else {
                        return;
                    };
                    // Meridian keeps them until the window is focused again,
                    // so while this one waits on Replace, any other shortcut
                    // pressed is meridian's.
                    if !toplevel.is_shortcuts_inhibited()
                        && let Some(accelerator) = shortcuts.restore_shortcut()
                        && modifiers_held(&accelerator)
                    {
                        shortcuts.record(&recording, &accelerator);
                    }
                },
            )));
        });
        recording.dialog.connect_unmap(move |dialog| {
            let Some(toplevel) = toplevel_of(dialog) else {
                return;
            };
            if let Some(handler) = taken_back.take() {
                toplevel.disconnect(handler);
            }
            toplevel.restore_system_shortcuts();
        });

        // The dialog keeps the recording while it is open.
        let keeper = RefCell::new(Some(Rc::clone(&recording)));
        recording
            .dialog
            .connect_closed(move |_| drop(keeper.take()));
        recording.dialog.present(Some(&self.page));
    }

    fn pressed(
        &self,
        recording: &Recording,
        controller: &gtk::EventControllerKey,
        keyval: gdk::Key,
        keycode: u32,
        state: gdk::ModifierType,
    ) {
        let modifiers = state & MODIFIERS;
        let Some(event) = controller
            .current_event()
            .and_then(|event| event.downcast::<gdk::KeyEvent>().ok())
        else {
            return;
        };
        if event.is_modifier() {
            return;
        }
        if modifiers.is_empty() && keyval == gdk::Key::Escape {
            recording.dialog.close();
            return;
        }
        if modifiers.is_empty() && keyval == gdk::Key::BackSpace {
            self.set_accelerators(recording.target, &[]);
            recording.dialog.close();
            return;
        }
        // A key that types something would stop typing it.
        if (modifiers - gdk::ModifierType::SHIFT_MASK).is_empty() && keyval.to_unicode().is_some() {
            return;
        }
        if let Some(accelerator) = accelerator_of(&event, keycode, state) {
            self.record(recording, &accelerator);
        }
    }

    fn edit_custom_shortcut(self: &Rc<Self>, index: Option<usize>) {
        let builder = builder("custom-shortcut");
        let dialog: adw::Dialog = object(&builder, "dialog");
        let save: gtk::Button = object(&builder, "save");
        let name: adw::EntryRow = object(&builder, "name");
        let command: adw::EntryRow = object(&builder, "command");

        let button = save.downgrade();
        command.connect_changed(move |command| {
            if let Some(button) = button.upgrade() {
                button.set_sensitive(!command.text().trim().is_empty());
            }
        });
        for entry in [&name, &command] {
            let button = save.downgrade();
            entry.connect_entry_activated(move |_| {
                if let Some(button) = button.upgrade()
                    && button.is_sensitive()
                {
                    button.activate();
                }
            });
        }
        let shortcuts = self.custom_shortcuts();
        let editing = index.and_then(|index| shortcuts.get(index).map(|_| index));
        if let Some(shortcut) = editing.and_then(|index| shortcuts.get(index)) {
            dialog.set_title(&gettext("Edit Shortcut"));
            save.set_label(&gettext("Save"));
            name.set_text(&shortcut.name);
            command.set_text(&shortcut.command);
        }

        let owner = dialog.downgrade();
        object::<gtk::Button>(&builder, "cancel").connect_clicked(move |_| {
            if let Some(dialog) = owner.upgrade() {
                dialog.close();
            }
        });
        let (weak, owner) = (Rc::downgrade(self), dialog.downgrade());
        save.connect_clicked(move |_| {
            let (Some(page), Some(dialog)) = (weak.upgrade(), owner.upgrade()) else {
                return;
            };
            let mut shortcuts = page.custom_shortcuts();
            let (name, command) = (
                name.text().trim().to_owned(),
                command.text().trim().to_owned(),
            );
            let added = if let Some(shortcut) = editing.and_then(|index| shortcuts.get_mut(index)) {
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
            page.set_custom_shortcuts(&shortcuts);
            dialog.close();
            // A new one is no use until it has a shortcut.
            if let Some(added) = added {
                page.choose_shortcut(Holder::Custom(added));
            }
        });
        dialog.present(Some(&self.page));
    }
}

fn app_name(app_id: &str) -> String {
    gio_unix::DesktopAppInfo::new(&format!("{app_id}.desktop"))
        .map_or_else(|| app_id.to_owned(), |app| app.display_name().to_string())
}

fn accelerator_of(event: &gdk::KeyEvent, keycode: u32, state: gdk::ModifierType) -> Option<String> {
    let layout = i32::try_from(event.layout()).ok()?;
    let (keyval, ..) =
        event
            .display()?
            .translate_key(keycode, gdk::ModifierType::empty(), layout)?;
    Some(gtk::accelerator_name(keyval, state & MODIFIERS).into())
}

fn same_shortcut(a: &str, b: &str) -> bool {
    match (parse(a), parse(b)) {
        (Some((key_a, modifiers_a)), Some((key_b, modifiers_b))) => {
            key_a.to_lower() == key_b.to_lower()
                && modifiers_a & MODIFIERS == modifiers_b & MODIFIERS
        }
        _ => false,
    }
}

fn label_of(accelerator: &str) -> String {
    parse(accelerator)
        .map(|(key, modifiers)| gtk::accelerator_get_label(key, modifiers).into())
        .unwrap_or_default()
}

fn modifiers_held(accelerator: &str) -> bool {
    let keyboard = gdk::Display::default()
        .and_then(|display| display.default_seat())
        .and_then(|seat| seat.keyboard());
    match (keyboard, parse(accelerator)) {
        (Some(keyboard), Some((_, modifiers))) => {
            keyboard.modifier_state() & MODIFIERS == modifiers & MODIFIERS
        }
        _ => false,
    }
}

/// For a shortcut label: the first two GTK can show, which is those it can
/// parse, leaving out the keypad's copies of other keys so a row keeps room
/// for its title.
fn shown(accelerators: &[String]) -> String {
    accelerators
        .iter()
        .map(|accelerator| accelerator.replace(ABOVE_TAB, "grave"))
        .filter(|accelerator| {
            gtk::accelerator_parse(accelerator.as_str())
                .is_some_and(|(key, _)| !key.name().is_some_and(|name| name.starts_with("KP_")))
        })
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse(accelerator: &str) -> Option<(gdk::Key, gdk::ModifierType)> {
    gtk::accelerator_parse(accelerator.replace(ABOVE_TAB, "grave"))
}

fn shortcut_label(accelerators: &str) -> adw::ShortcutLabel {
    let label = adw::ShortcutLabel::new(accelerators);
    label.set_disabled_text(&gettext("Disabled"));
    label.set_valign(gtk::Align::Center);
    label
}

fn toplevel_of(widget: &impl IsA<gtk::Widget>) -> Option<gdk::Toplevel> {
    widget.native()?.surface().and_downcast()
}
