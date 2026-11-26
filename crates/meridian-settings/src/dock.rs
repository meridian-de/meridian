//! When the dock shows, how large its icons are and which applets it has,
//! which meridian-shell reads.

use meridian_applets::Lane;
use meridian_config::groups::{self, DockEdge, DockVisibility};
use meridian_i18n::{tr, tr_noop};
use meridian_toolkit::{
    Sender, View, Widget, WidgetInput, WidgetLook, card_list, list_row, section, sections,
    style::DISABLED,
};

use crate::{
    applets::{Applets, Owner},
    config,
    edge_style::{self, DockSettings, EdgeStyle},
    rows::{group, row_button},
    window::{Message as Shown, Page, Ui},
};
use meridian_toolkit::files;

const HIDING: [(DockVisibility, &str, &str); 3] = [
    (
        DockVisibility::Always,
        tr_noop!("off"),
        tr_noop!("the-dock-is-always-shown"),
    ),
    (
        DockVisibility::Dodge,
        tr_noop!("smart"),
        tr_noop!("the-dock-hides-while-the-window"),
    ),
    (
        DockVisibility::Autohide,
        tr_noop!("always"),
        tr_noop!("the-dock-shows-when-the-pointer"),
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
            meridian_loop::spawn(async move {
                let chosen = files::open(files::Asked {
                    title: &tr!("choose-a-folder"),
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
            .map(|(_, _, meaning)| tr!(*meaning))
            .unwrap_or_default();
        let scales = groups::Dock::MAGNIFICATION_SCALES;
        let magnification_size = config::scale::<groups::Dock, _>(
            ui,
            |dock| &mut dock.magnification_scale,
            "magnification-scale",
            tr!("magnification-size"),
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
                (DockEdge::Bottom, tr!("bottom")),
                (DockEdge::Left, tr!("left")),
                (DockEdge::Right, tr!("right")),
            ]
        };
        let mut rows = vec![
            config::choices::<groups::Dock, _>(
                |dock| &mut dock.edge_landscape,
                "edge-landscape",
                tr!("position-in-landscape"),
                "",
                edges(),
            ),
            config::choices::<groups::Dock, _>(
                |dock| &mut dock.edge_portrait,
                "edge-portrait",
                tr!("position-in-portrait"),
                tr!("on-a-display-taller-than-wide"),
                edges(),
            ),
        ];
        rows.extend(self.style.rows());
        if !["scheme", "solid"].contains(&self.style.shown().as_str()) {
            rows.push(config::switch::<groups::Dock>(
                |dock| &mut dock.whole_edge,
                "whole-edge",
                tr!("along-the-whole-edge"),
                tr!("applets-at-the-start-and-the"),
            ));
        }
        let sizes = groups::Dock::ICON_SIZES;
        rows.extend(vec![
            config::choices::<groups::Dock, _>(
                |dock| &mut dock.visibility,
                "visibility",
                tr!("auto-hide"),
                meaning,
                HIDING
                    .iter()
                    .map(|&(value, label, _)| (value, tr!(label)))
                    .collect(),
            ),
            config::scale::<groups::Dock, _>(
                ui,
                |dock| &mut dock.icon_size,
                "icon-size",
                tr!("icon-size"),
                "",
                (f64::from(*sizes.start()), f64::from(*sizes.end())),
            ),
            config::switch::<groups::Dock>(
                |dock| &mut dock.magnification,
                "magnification",
                tr!("magnification"),
                tr!("icons-grow-as-the-pointer-passes"),
            ),
            magnification_size,
            config::switch::<groups::Dock>(
                |dock| &mut dock.current_workspace_only,
                "current-workspace-only",
                tr!("only-apps-on-the-workspace-shown"),
                tr!("pinned-apps-stay"),
            ),
            config::switch::<groups::Dock>(
                |dock| &mut dock.live_previews,
                "live-previews",
                tr!("live-previews"),
                tr!("minimized-windows-keep-drawing-in-the"),
            ),
        ]);
        let mut groups =
            vec![group(tr!("dock"), tr!("apps-are-pinned-and-unpinned-from"), rows).key("dock")];
        groups.push(
            section(tr!("applets"))
                .description(tr!("everything-on-the-dock-in-order"))
                .suffix(self.applets.reset_button())
                .key("applets")
                .into(),
        );
        let titles = [tr!("start"), tr!("center"), tr!("end")];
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
                tr!("downloads"),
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
                        &tr!("remove"),
                        config::changing::<groups::Dock>(move |dock| {
                            dock.folders.retain(|kept| *kept != gone);
                        }),
                    ))
                    .key(uri.clone())
                    .into(),
                );
            }
            groups.push(
                section(tr!("folders"))
                    .description(tr!("folders-dropped-on-the-dock-are"))
                    .suffix(
                        row_button(
                            "list-add-symbolic",
                            &tr!("add-folder-2"),
                            self.choose_folder(),
                        )
                        .key("add-folder"),
                    )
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
