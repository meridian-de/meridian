//! When the dock shows, how large its icons are and which applets it has,
//! which meridian-shell reads.

use meridian_applets::Lane;
use meridian_config::groups::{self, DockEdge, DockVisibility};
use meridian_i18n::{gettext, gettext_noop};
use meridian_toolkit::{
    Sender, View, Widget, WidgetInput, WidgetLook, card_list, list_row, section, sections,
    style::DISABLED,
};

use crate::{
    applets::{Applets, Owner},
    config,
    edge_style::{self, DockSettings, EdgeStyle},
    rows::{button_row, group, row_button},
    window::{Message as Shown, Page, Ui},
};
use meridian_toolkit::files;

const HIDING: [(DockVisibility, &str, &str); 3] = [
    (
        DockVisibility::Always,
        gettext_noop("Off"),
        gettext_noop("The dock is always shown"),
    ),
    (
        DockVisibility::Dodge,
        gettext_noop("Smart"),
        gettext_noop("The dock hides while the window in use or a tiled window touches it"),
    ),
    (
        DockVisibility::Autohide,
        gettext_noop("Always"),
        gettext_noop("The dock shows when the pointer reaches its edge"),
    ),
];

struct Dock {
    sender: Sender<Shown>,
    applets: Applets,
    style: EdgeStyle,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Dock {
        sender: sender.clone(),
        applets: Applets::new(Owner::Dock, sender),
        style: EdgeStyle::new(Box::new(DockSettings), "dock-color", Shown::Dock),
    })
}

impl Dock {
    fn choose_folder(&self) -> Shown {
        let sender = self.sender.clone();
        Shown::Choose(std::rc::Rc::new(move || {
            let sender = sender.clone();
            glib::spawn_future_local(async move {
                let chosen = files::open(files::Asked {
                    title: &gettext("Choose a Folder"),
                    folder: true,
                    multiple: false,
                    filters: &[],
                })
                .await;
                let Some(path) = chosen.ok().and_then(|paths| paths.into_iter().next()) else {
                    return;
                };
                let uri = meridian_desktop::exec::uri_of_path(&path);
                config::change::<groups::Dock>(|dock| {
                    if !dock.folders.contains(&uri) {
                        dock.folders.push(uri);
                    }
                });
                sender.send(Shown::Refresh);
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
        let dock = config::get::<groups::Dock>();
        let meaning = HIDING
            .iter()
            .find(|(value, _, _)| *value == dock.visibility)
            .map(|(_, _, meaning)| gettext(*meaning))
            .unwrap_or_default();
        let scales = groups::Dock::MAGNIFICATION_SCALES;
        let magnification_size = config::scale::<groups::Dock, _>(
            ui,
            |dock| &mut dock.magnification_scale,
            "magnification-scale",
            gettext("Magnification Size"),
            "",
            (*scales.start(), *scales.end()),
        );
        let magnification_size = if dock.magnification {
            magnification_size
        } else {
            magnification_size.enabled(false).opacity(DISABLED)
        };
        let edges = || {
            vec![
                (DockEdge::Bottom, gettext("Bottom")),
                (DockEdge::Left, gettext("Left")),
                (DockEdge::Right, gettext("Right")),
            ]
        };
        let mut rows = vec![
            config::choices::<groups::Dock, _>(
                |dock| &mut dock.edge_landscape,
                "edge-landscape",
                gettext("Position in Landscape"),
                "",
                edges(),
            ),
            config::choices::<groups::Dock, _>(
                |dock| &mut dock.edge_portrait,
                "edge-portrait",
                gettext("Position in Portrait"),
                gettext("On a display taller than wide"),
                edges(),
            ),
        ];
        rows.extend(self.style.rows());
        if !["scheme", "solid"].contains(&self.style.shown().as_str()) {
            rows.push(config::switch::<groups::Dock>(
                |dock| &mut dock.whole_edge,
                "whole-edge",
                gettext("Along the Whole Edge"),
                gettext("Applets at the start and the end go to its ends"),
            ));
        }
        let sizes = groups::Dock::ICON_SIZES;
        rows.extend([
            config::choices::<groups::Dock, _>(
                |dock| &mut dock.visibility,
                "visibility",
                gettext("Auto-Hide"),
                meaning,
                HIDING
                    .iter()
                    .map(|&(value, label, _)| (value, gettext(label)))
                    .collect(),
            ),
            config::scale::<groups::Dock, _>(
                ui,
                |dock| &mut dock.icon_size,
                "icon-size",
                gettext("Icon Size"),
                "",
                (f64::from(*sizes.start()), f64::from(*sizes.end())),
            ),
            config::switch::<groups::Dock>(
                |dock| &mut dock.magnification,
                "magnification",
                gettext("Magnification"),
                gettext("Icons grow as the pointer passes over them"),
            ),
            magnification_size,
            config::switch::<groups::Dock>(
                |dock| &mut dock.current_workspace_only,
                "current-workspace-only",
                gettext("Only Apps on the Workspace Shown"),
                gettext("Pinned apps stay"),
            ),
            config::switch::<groups::Dock>(
                |dock| &mut dock.live_previews,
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
            section(gettext("Applets")).description(gettext("Everything on the dock, in order. Drag one to move it, within its part or to another.")).suffix(self.applets.reset_button())
            .key("applets").into(),
        );
        let titles = [gettext("Start"), gettext("Center"), gettext("End")];
        let lanes = Lane::ALL
            .into_iter()
            .zip(self.applets.groups(ui))
            .zip(titles)
            .map(|((lane, rows), title)| {
                let content = (!rows.is_empty()).then(|| card_list(rows));
                let lane_group = section(title)
                    .suffix(self.applets.add_button(Some(lane)))
                    .contents(content);
                self.applets
                    .placed_group(lane.index(), lane_group.into())
                    .key(("lane", lane.index()))
            })
            .collect();
        groups.push(self.applets.area(lanes));
        let has_folders = meridian_applets::dock_applets(&dock)
            .iter()
            .any(|applet| applet == "folders");
        if has_folders {
            let mut rows = vec![config::switch::<groups::Dock>(
                |dock| &mut dock.show_downloads,
                "show-downloads",
                gettext("Downloads"),
                "",
            )];
            for uri in &dock.folders {
                let folder = meridian_desktop::exec::path_of_uri(uri);
                let gone = uri.clone();
                rows.push(
                    list_row(
                        folder
                            .as_deref()
                            .and_then(std::path::Path::file_name)
                            .map(|name| name.display().to_string())
                            .unwrap_or_default(),
                    )
                    .subtitle(folder.map_or_else(|| uri.clone(), |path| path.display().to_string()))
                    .suffix(row_button(
                        "list-remove-symbolic",
                        &gettext("Remove"),
                        config::changing::<groups::Dock>(move |dock| {
                            dock.folders.retain(|kept| *kept != gone);
                        }),
                    ))
                    .key(uri.clone())
                    .into(),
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
                section(gettext("Folders"))
                    .description(gettext("Folders dropped on the dock are listed here too"))
                    .rows(rows)
                    .key("folders")
                    .into(),
            );
        }
        sections(groups).into()
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        self.style.dialog(ui).or_else(|| self.applets.dialog(ui))
    }

    fn lifted(&self) -> Option<View<Shown>> {
        self.applets.lifted()
    }
}
