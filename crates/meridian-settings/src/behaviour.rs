//! How windows answer the pointer, what the overview shows and whether
//! frame rates show, which meridian reads, and where the shell saves
//! screenshots.

use adw::prelude::*;

use crate::rows::{builder, installed_settings, object, write};

const SCREENSHOT_FOLDER: &str = "screenshot-folder";

pub fn page() -> gtk::Widget {
    let builder = builder("behaviour");
    match installed_settings("org.meridian.behaviour") {
        Some(behaviour) => {
            for (key, row) in [
                ("resize-with-right-button", "resize_with_right_button"),
                ("edge-tiling", "edge_tiling"),
                ("snap-layouts", "snap_layouts"),
                ("hot-corner", "hot_corner"),
                ("overview-hides-top-bar", "overview_hides_top_bar"),
                ("overview-hides-dock", "overview_hides_dock"),
                ("performance-overlay", "performance_overlay"),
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
            follow_screenshot_folder(&builder, &behaviour);
        }
        None => {
            for group in [
                "windows_group",
                "overview_group",
                "screenshots_group",
                "performance_group",
            ] {
                object::<gtk::Widget>(&builder, group).set_visible(false);
            }
        }
    }
    object(&builder, "page")
}

fn follow_screenshot_folder(builder: &gtk::Builder, behaviour: &gio::Settings) {
    let row: adw::ActionRow = object(builder, "screenshot_folder");
    let reset: gtk::Button = object(builder, "screenshot_folder_reset");
    let show = {
        let (row, reset) = (row.clone(), reset.clone());
        move |settings: &gio::Settings| {
            let folder = settings.string(SCREENSHOT_FOLDER);
            reset.set_visible(!folder.is_empty());
            row.set_subtitle(&shown_folder(&folder));
        }
    };
    show(behaviour);
    behaviour.connect_changed(Some(SCREENSHOT_FOLDER), move |settings, _| show(settings));
    let settings = behaviour.clone();
    reset.connect_clicked(move |_| write(&settings, SCREENSHOT_FOLDER, &"".to_variant()));
    let settings = behaviour.clone();
    row.connect_activated(move |row| {
        let dialog = gtk::FileDialog::builder().title("Choose a Folder").build();
        let settings = settings.clone();
        dialog.select_folder(
            row.root().and_downcast_ref::<gtk::Window>(),
            gio::Cancellable::NONE,
            move |chosen| {
                if let Some(path) = chosen.ok().and_then(|folder| folder.path()) {
                    write(
                        &settings,
                        SCREENSHOT_FOLDER,
                        &path.to_string_lossy().to_variant(),
                    );
                }
            },
        );
    });
}

fn shown_folder(folder: &str) -> String {
    let path = if folder.is_empty() {
        glib::user_special_dir(glib::UserDirectory::Pictures)
            .unwrap_or_else(glib::home_dir)
            .join("Screenshots")
    } else {
        folder.into()
    };
    match path.strip_prefix(glib::home_dir()) {
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => path.display().to_string(),
    }
}
