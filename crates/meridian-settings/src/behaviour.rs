//! How windows answer the pointer, what the overview shows, whether frame
//! rates show, whether CPU and VRAM are prioritized for the focused app,
//! whether the desktop shows icons, in the overview too, and whether Num Lock
//! is on as the session starts, which meridian reads, and where and how the
//! shell saves screenshots and recordings.

use adw::prelude::*;
use meridian_i18n::gettext;
use serde::Deserialize;

use crate::rows::{bind_choices, builder, installed_settings, object, write};

struct Folder {
    key: &'static str,
    row: &'static str,
    reset: &'static str,
    within: glib::UserDirectory,
    named: &'static str,
}

const SCREENSHOT_FOLDER: Folder = Folder {
    key: "screenshot-folder",
    row: "screenshot_folder",
    reset: "screenshot_folder_reset",
    within: glib::UserDirectory::Pictures,
    named: "Screenshots",
};

const RECORDING_FOLDER: Folder = Folder {
    key: "recording-folder",
    row: "recording_folder",
    reset: "recording_folder_reset",
    within: glib::UserDirectory::Videos,
    named: "Screencasts",
};

pub fn page() -> gtk::Widget {
    let builder = builder("behaviour");
    match installed_settings("org.meridian.behaviour") {
        Some(behaviour) => {
            for (key, row) in [
                ("resize-with-right-button", "resize_with_right_button"),
                ("edge-tiling", "edge_tiling"),
                ("cascade-windows", "cascade_windows"),
                ("snap-layouts", "snap_layouts"),
                ("swallow-terminals", "swallow_terminals"),
                ("hot-corner", "hot_corner"),
                ("overview-hides-top-bar", "overview_hides_top_bar"),
                ("overview-hides-dock", "overview_hides_dock"),
                ("performance-overlay", "performance_overlay"),
                ("cpu-for-focused-app", "cpu_for_focused_app"),
                ("vram-for-focused-app", "vram_for_focused_app"),
                ("num-lock-at-start", "num_lock_at_start"),
            ] {
                behaviour
                    .bind(key, &object::<adw::SwitchRow>(&builder, row), "active")
                    .build();
            }
            for (key, row) in [
                ("tile-gap-inner", "tile_gap_inner"),
                ("tile-gap-outer", "tile_gap_outer"),
            ] {
                behaviour
                    .bind(key, &object::<adw::SpinRow>(&builder, row), "value")
                    .build();
            }
            follow_folder(&builder, &behaviour, &SCREENSHOT_FOLDER);
            follow_folder(&builder, &behaviour, &RECORDING_FOLDER);
            for (row, key, values) in [
                (
                    "screenshot_compression",
                    "screenshot-compression",
                    ["fast", "small"],
                ),
                (
                    "recording_quality",
                    "recording-quality",
                    ["standard", "high"],
                ),
            ] {
                bind_choices(
                    &object(&builder, row),
                    &behaviour,
                    key,
                    values.iter().map(ToVariant::to_variant).collect(),
                    None,
                );
            }
            if desktop_icons_installed() {
                object::<gtk::Widget>(&builder, "desktop_group").set_visible(true);
                let in_overview =
                    object::<adw::SwitchRow>(&builder, "overview_shows_desktop_icons");
                behaviour
                    .bind(
                        "desktop-icons",
                        &object::<adw::SwitchRow>(&builder, "desktop_icons"),
                        "active",
                    )
                    .build();
                behaviour
                    .bind("overview-shows-desktop-icons", &in_overview, "active")
                    .build();
                behaviour
                    .bind("desktop-icons", &in_overview, "sensitive")
                    .get_only()
                    .build();
            }
            show_where_supported(
                object(&builder, "cpu_for_focused_app"),
                object(&builder, "vram_for_focused_app"),
            );
        }
        None => {
            for group in [
                "windows_group",
                "overview_group",
                "screenshots_group",
                "recordings_group",
                "performance_group",
                "keyboard_group",
            ] {
                object::<gtk::Widget>(&builder, group).set_visible(false);
            }
        }
    }
    object(&builder, "page")
}

fn desktop_icons_installed() -> bool {
    glib::find_program_in_path("spiral-desktop").is_some()
}

#[derive(Deserialize)]
struct Answer {
    priority: Priority,
}

#[derive(Deserialize)]
struct Priority {
    cpu: Prioritized,
    vram: Prioritized,
}

#[derive(Deserialize)]
struct Prioritized {
    supported: bool,
}

fn show_where_supported(cpu: adw::SwitchRow, vram: adw::SwitchRow) {
    glib::spawn_future_local(async move {
        match crate::meridian::ask::<Answer>("priority").await {
            Ok(answer) => {
                cpu.set_visible(answer.priority.cpu.supported);
                vram.set_visible(answer.priority.vram.supported);
            }
            Err(error) => tracing::warn!("whether apps can be prioritized is not known: {error}"),
        }
    });
}

fn follow_folder(builder: &gtk::Builder, behaviour: &gio::Settings, folder: &'static Folder) {
    let row: adw::ActionRow = object(builder, folder.row);
    let reset: gtk::Button = object(builder, folder.reset);
    let show = {
        let (row, reset) = (row.clone(), reset.clone());
        move |settings: &gio::Settings| {
            let chosen = settings.string(folder.key);
            reset.set_visible(!chosen.is_empty());
            row.set_subtitle(&shown_folder(&chosen, folder));
        }
    };
    show(behaviour);
    behaviour.connect_changed(Some(folder.key), move |settings, _| show(settings));
    let settings = behaviour.clone();
    reset.connect_clicked(move |_| write(&settings, folder.key, &"".to_variant()));
    let settings = behaviour.clone();
    row.connect_activated(move |row| {
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Choose a Folder"))
            .build();
        let settings = settings.clone();
        dialog.select_folder(
            row.root().and_downcast_ref::<gtk::Window>(),
            gio::Cancellable::NONE,
            move |chosen| {
                if let Some(path) = chosen.ok().and_then(|chosen| chosen.path()) {
                    write(&settings, folder.key, &path.to_string_lossy().to_variant());
                }
            },
        );
    });
}

fn shown_folder(chosen: &str, folder: &Folder) -> String {
    let path = if chosen.is_empty() {
        glib::user_special_dir(folder.within)
            .unwrap_or_else(glib::home_dir)
            .join(folder.named)
    } else {
        chosen.into()
    };
    match path.strip_prefix(glib::home_dir()) {
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => path.display().to_string(),
    }
}
