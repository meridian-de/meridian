//! When the dock shows, how large its icons are and which applets it has,
//! which meridian-shell reads.

use gio::prelude::*;
use meridian_applets::Lane;
use meridian_i18n::{gettext, gettext_noop};
use meridian_toolkit::Widget;
use meridian_toolkit::{
    Sender, View, action_row, boxed_list, preferences_group, preferences_page, style::DISABLED,
};

use crate::{
    applets::{Applets, Owner},
    edge_style::{self, EdgeStyle},
    rows::{
        Choice, button_row, choices, group, installed_settings, row_button, scale, switch, write,
    },
    window::{Message as Shown, Page, Ui},
};
use meridian_toolkit::files;

const HIDING: [(&str, &str, &str); 3] = [
    (
        "always",
        gettext_noop("Off"),
        gettext_noop("The dock is always shown"),
    ),
    (
        "dodge",
        gettext_noop("Smart"),
        gettext_noop("The dock hides while the window in use or a tiled window touches it"),
    ),
    (
        "autohide",
        gettext_noop("Always"),
        gettext_noop("The dock shows when the pointer reaches its edge"),
    ),
];

struct Dock {
    sender: Sender<Shown>,
    dock: Option<gio::Settings>,
    applets: Applets,
    style: EdgeStyle,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let panel = installed_settings(sender, meridian_applets::PANEL_SCHEMA);
    let dock = installed_settings(sender, meridian_applets::DOCK_SCHEMA);
    Box::new(Dock {
        sender: sender.clone(),
        applets: Applets::new(Owner::Dock, sender, panel, dock.clone()),
        style: EdgeStyle::new(dock.clone(), "dock-color", Shown::Dock),
        dock,
    })
}

impl Dock {
    fn choose_folder(&self) -> Shown {
        let (sender, dock) = (self.sender.clone(), self.dock.clone());
        Shown::Choose(std::rc::Rc::new(move || {
            let (sender, dock) = (sender.clone(), dock.clone());
            glib::spawn_future_local(async move {
                let chosen = files::open(files::Asked {
                    title: &gettext("Choose a Folder"),
                    folder: true,
                    multiple: false,
                    filters: &[],
                })
                .await;
                let (Ok(paths), Some(dock)) = (chosen, dock) else {
                    return;
                };
                let Some(path) = paths.first() else {
                    return;
                };
                let uri = gio::File::for_path(path).uri().to_string();
                let mut folders: Vec<String> = dock
                    .strv("folders")
                    .iter()
                    .map(ToString::to_string)
                    .collect();
                if !folders.contains(&uri) {
                    folders.push(uri);
                    write(&dock, "folders", &folders.to_variant());
                    sender.send(Shown::Refresh);
                }
            });
        }))
    }
}

impl Page for Dock {
    fn showing(&mut self, shown: bool) {
        self.applets.showing(shown);
    }

    fn update(&mut self, ui: &Ui, message: &Shown) {
        self.applets.update(ui, message);
        match message {
            Shown::Dock(message) => self.style.update(message),
            Shown::Escape if self.style.choosing_color() => {
                self.style.update(&edge_style::Message::Close);
            }
            _ => {}
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, ui: &Ui) -> View<Shown> {
        let Some(dock) = &self.dock else {
            return preferences_page(Vec::new()).into();
        };
        let hiding = meridian_device::value(dock, "visibility");
        let hiding = hiding.str().unwrap_or_default();
        let meaning = HIDING
            .iter()
            .find(|(value, _, _)| *value == hiding)
            .map(|(_, _, meaning)| gettext(*meaning))
            .unwrap_or_default();
        let magnified = dock.boolean("magnification");
        let magnification_size = scale(
            ui,
            dock,
            "magnification-scale",
            gettext("Magnification Size"),
            (1.25, 2.5),
        );
        let magnification_size = if magnified {
            magnification_size
        } else {
            magnification_size.sensitive(false).opacity(DISABLED)
        };
        let edges = || {
            vec![
                Choice::new("bottom", gettext("Bottom")),
                Choice::new("left", gettext("Left")),
                Choice::new("right", gettext("Right")),
            ]
        };
        let mut rows = vec![
            choices(
                ui,
                dock,
                "edge-landscape",
                gettext("Position in Landscape"),
                "",
                edges(),
                None,
            ),
            choices(
                ui,
                dock,
                "edge-portrait",
                gettext("Position in Portrait"),
                gettext("On a display taller than wide"),
                edges(),
                None,
            ),
        ];
        rows.extend(self.style.rows(ui));
        if !["scheme", "solid"].contains(&self.style.shown().as_str()) {
            rows.push(switch(
                dock,
                "whole-edge",
                gettext("Along the Whole Edge"),
                gettext("Applets at the start and the end go to its ends"),
            ));
        }
        rows.extend([
            choices(
                ui,
                dock,
                "visibility",
                gettext("Auto-Hide"),
                meaning,
                HIDING
                    .iter()
                    .map(|&(value, label, _)| Choice::new(value, gettext(label)))
                    .collect(),
                None,
            ),
            scale(ui, dock, "icon-size", gettext("Icon Size"), (16.0, 128.0)),
            switch(
                dock,
                "magnification",
                gettext("Magnification"),
                gettext("Icons grow as the pointer passes over them"),
            ),
            magnification_size,
            switch(
                dock,
                "current-workspace-only",
                gettext("Only Apps on the Workspace Shown"),
                gettext("Pinned apps stay"),
            ),
            switch(
                dock,
                "live-previews",
                gettext("Live Previews"),
                gettext("Minimized windows keep drawing in the dock, which uses more power"),
            ),
        ]);
        let mut groups = vec![
            group(
                gettext("Dock"),
                gettext("Apps are pinned and unpinned from their icon's menu in the dock"),
                rows,
            )
            .key("dock"),
        ];
        groups.push(
            preferences_group(
                gettext("Applets"),
                gettext("Everything on the dock, in order. Drag one to move it, within its part or to another."),
                Some(self.applets.reset_button()),
                [],
            )
            .key("applets"),
        );
        let titles = [gettext("Start"), gettext("Center"), gettext("End")];
        let lanes = Lane::ALL
            .into_iter()
            .zip(self.applets.groups(ui))
            .zip(titles)
            .map(|((lane, rows), title)| {
                let content = (!rows.is_empty()).then(|| boxed_list(false, None, rows));
                let lane_group = preferences_group(
                    title,
                    "",
                    Some(self.applets.add_button(Some(lane))),
                    content,
                );
                self.applets
                    .placed_group(lane.index(), lane_group)
                    .key(("lane", lane.index()))
            })
            .collect();
        groups.push(self.applets.area(lanes));
        let has_folders = meridian_applets::dock_applets(dock)
            .iter()
            .any(|applet| applet == "folders");
        if has_folders {
            let mut rows = vec![switch(dock, "show-downloads", gettext("Downloads"), "")];
            let folders: Vec<String> = dock
                .strv("folders")
                .iter()
                .map(ToString::to_string)
                .collect();
            for uri in &folders {
                let folder = gio::File::for_uri(uri);
                let kept: Vec<String> = folders
                    .iter()
                    .filter(|kept| *kept != uri)
                    .cloned()
                    .collect();
                rows.push(
                    action_row(
                        folder
                            .basename()
                            .map(|name| name.display().to_string())
                            .unwrap_or_default(),
                        folder.parse_name().to_string(),
                        [],
                        [row_button(
                            "list-remove-symbolic",
                            &gettext("Remove"),
                            Shown::Write(dock.clone(), "folders", kept.to_variant()),
                        )],
                        None,
                    )
                    .key(uri.clone()),
                );
            }
            rows.push(
                button_row(
                    Some("list-add-symbolic"),
                    gettext("Add Folder…"),
                    self.choose_folder(),
                )
                .key("add-folder"),
            );
            groups.push(
                preferences_group(
                    gettext("Folders"),
                    gettext("Folders dropped on the dock are listed here too"),
                    None,
                    [boxed_list(false, None, rows)],
                )
                .key("folders"),
            );
        }
        preferences_page(groups).into()
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        self.style.dialog(ui).or_else(|| self.applets.dialog(ui))
    }

    fn lifted(&self) -> Option<View<Shown>> {
        self.applets.lifted()
    }
}
