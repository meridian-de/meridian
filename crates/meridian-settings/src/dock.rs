//! When the dock shows, how large its icons are and which applets it has,
//! which meridian-shell reads.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f, gettext_noop};

use crate::{
    applets::DockApplets,
    rows::{bind_choices, builder, installed_settings, object, write},
};

const HIDING_MEANINGS: [&str; 3] = [
    gettext_noop("The dock is always shown"),
    gettext_noop("The dock hides while the window in use or a tiled window touches it"),
    gettext_noop("The dock shows when the pointer reaches the bottom edge"),
];

struct Dock {
    settings: gio::Settings,
    page: gtk::Widget,
    folders: gtk::ListBox,
    folders_group: gtk::Widget,
    show_downloads: gtk::Widget,
    add_folder: adw::ButtonRow,
    _applets: Rc<DockApplets>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("dock");
    let page: gtk::Widget = object(&builder, "page");
    let Some(settings) = installed_settings("org.meridian.dock") else {
        for group in ["dock_group", "applets_group", "folders_group"] {
            object::<gtk::Widget>(&builder, group).set_visible(false);
        }
        return page;
    };

    bind_rows(&builder, &settings);

    let dock = Rc::new(Dock {
        page: page.clone(),
        folders: object(&builder, "folders"),
        folders_group: object(&builder, "folders_group"),
        show_downloads: object(&builder, "show_downloads"),
        add_folder: object(&builder, "add_folder"),
        _applets: DockApplets::new(&builder, &settings),
        settings,
    });
    for key in ["folders", meridian_applets::DOCK_APPLETS] {
        let weak = Rc::downgrade(&dock);
        dock.settings.connect_changed(Some(key), move |_, _| {
            if let Some(dock) = weak.upgrade() {
                dock.show_folders();
            }
        });
    }
    dock.show_folders();
    // The row keeps the rest for as long as the page is shown.
    let keeper = Rc::clone(&dock);
    dock.add_folder
        .connect_activated(move |_| keeper.choose_folder());
    page
}

fn bind_rows(builder: &gtk::Builder, settings: &gio::Settings) {
    let visibility: adw::ComboRow = object(builder, "visibility");
    visibility.connect_selected_notify(|row| {
        let meaning = HIDING_MEANINGS
            .get(row.selected() as usize)
            .copied()
            .map(gettext)
            .unwrap_or_default();
        row.set_subtitle(&meaning);
    });
    bind_choices(
        &visibility,
        settings,
        "visibility",
        ["always", "dodge", "autohide"]
            .map(ToVariant::to_variant)
            .into(),
        None,
    );
    visibility.notify("selected");

    let adjustment = |id: &str| object::<gtk::Scale>(builder, id).adjustment();
    settings
        .bind("icon-size", &adjustment("icon_size"), "value")
        .build();
    settings
        .bind(
            "magnification-scale",
            &adjustment("magnification_scale"),
            "value",
        )
        .build();
    for (key, id) in [
        ("current-workspace-only", "current_workspace_only"),
        ("live-previews", "live_previews"),
        ("show-downloads", "show_downloads"),
        ("magnification", "magnification"),
    ] {
        settings
            .bind(key, &object::<adw::SwitchRow>(builder, id), "active")
            .build();
    }
    settings
        .bind(
            "magnification",
            &object::<gtk::Widget>(builder, "magnification_size"),
            "sensitive",
        )
        .get()
        .build();
}

impl Dock {
    fn show_folders(self: &Rc<Self>) {
        self.folders_group.set_visible(
            self.settings
                .strv(meridian_applets::DOCK_APPLETS)
                .iter()
                .any(|applet| applet == "folders"),
        );
        let mut child = self.folders.first_child();
        while let Some(row) = child {
            child = row.next_sibling();
            if row != *self.add_folder.upcast_ref::<gtk::Widget>() && row != self.show_downloads {
                self.folders.remove(&row);
            }
        }
        for (position, uri) in self.settings.strv("folders").iter().enumerate() {
            let folder = gio::File::for_uri(uri);
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(
                    folder
                        .basename()
                        .map(|name| name.display().to_string())
                        .unwrap_or_default(),
                )
                .subtitle(folder.parse_name())
                .build();
            let remove = gtk::Button::builder()
                .icon_name("list-remove-symbolic")
                .tooltip_text(gettext("Remove"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            let (weak, uri) = (Rc::downgrade(self), uri.to_string());
            remove.connect_clicked(move |_| {
                if let Some(dock) = weak.upgrade() {
                    let kept: Vec<String> = dock
                        .settings
                        .strv("folders")
                        .iter()
                        .filter(|folder| folder.as_str() != uri)
                        .map(ToString::to_string)
                        .collect();
                    write(&dock.settings, "folders", &kept.to_variant());
                }
            });
            row.add_suffix(&remove);
            // After Downloads.
            self.folders
                .insert(&row, i32::try_from(position + 1).unwrap_or(i32::MAX));
        }
    }

    fn choose_folder(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Choose a Folder"))
            .build();
        let weak = Rc::downgrade(self);
        dialog.select_folder(
            self.window().as_ref(),
            gio::Cancellable::NONE,
            move |chosen| {
                let (Ok(folder), Some(dock)) = (chosen, weak.upgrade()) else {
                    return;
                };
                let uri = folder.uri();
                let mut folders: Vec<String> = dock
                    .settings
                    .strv("folders")
                    .iter()
                    .map(ToString::to_string)
                    .collect();
                if !folders.iter().any(|known| *known == uri) {
                    folders.push(uri.into());
                    write(&dock.settings, "folders", &folders.to_variant());
                }
            },
        );
    }

    fn window(&self) -> Option<gtk::Window> {
        self.page.root().and_downcast()
    }
}

/// A row choosing the icon of Show Apps in `dock`: one of a few, the
/// distribution's logo, or an image.
pub fn launcher_icon_row(dock: &gio::Settings) -> adw::ActionRow {
    let icons = adw::ToggleGroup::builder()
        .valign(gtk::Align::Center)
        .build();
    let mut presets = vec![
        ("view-app-grid-symbolic".to_owned(), gettext("Grid")),
        ("view-grid-symbolic".to_owned(), gettext("Squares")),
        ("open-menu-symbolic".to_owned(), gettext("Menu")),
    ];
    if let Some(logo) = glib::os_info("LOGO") {
        let distribution =
            glib::os_info("NAME").map_or_else(|| gettext("Distribution"), Into::into);
        presets.push((
            logo.into(),
            gettext_f("{distribution} Logo", &[("distribution", &distribution)]),
        ));
    }
    for (icon, tooltip) in presets {
        let toggle = adw::Toggle::new();
        toggle.set_name(Some(&icon));
        toggle.set_icon_name(Some(&icon));
        toggle.set_tooltip(&tooltip);
        icons.add(toggle);
    }
    let image = gtk::Image::builder().pixel_size(16).build();
    let choose = gtk::Button::builder()
        .valign(gtk::Align::Center)
        .tooltip_text(gettext("Choose Image…"))
        .css_classes(["flat"])
        .child(&image)
        .build();
    let row = adw::ActionRow::builder().title(gettext("Icon")).build();
    row.add_suffix(&icons);
    row.add_suffix(&choose);

    // Set while the toggles follow the setting rather than the user.
    let showing = Rc::new(Cell::new(false));
    let show = {
        let (icons, image, showing) = (icons.downgrade(), image.downgrade(), Rc::clone(&showing));
        move |dock: &gio::Settings| {
            let (Some(icons), Some(image)) = (icons.upgrade(), image.upgrade()) else {
                return;
            };
            let icon = dock.string("launcher-icon");
            let preset = icons.toggle_by_name(&icon);
            showing.set(true);
            icons.set_active(
                preset
                    .as_ref()
                    .map_or(gtk::INVALID_LIST_POSITION, adw::Toggle::index),
            );
            showing.set(false);
            // The button shows the image chosen, while it is the one in the
            // dock.
            if preset.is_none() && glib::Uri::is_valid(&icon, glib::UriFlags::NONE).is_ok() {
                image.set_from_gicon(&gio::FileIcon::new(&gio::File::for_uri(&icon)));
            } else {
                image.set_icon_name(Some("image-x-generic-symbolic"));
            }
        }
    };
    show(dock);
    dock.connect_changed(Some("launcher-icon"), move |dock, _| show(dock));
    let kept = dock.clone();
    icons.connect_active_name_notify(move |icons| {
        if let Some(name) = icons.active_name()
            && !showing.get()
        {
            write(&kept, "launcher-icon", &name.to_variant());
        }
    });
    let kept = dock.clone();
    choose.connect_clicked(move |button| {
        let images = gtk::FileFilter::new();
        images.set_name(Some(&gettext("Images")));
        images.add_mime_type("image/*");
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Choose an Image"))
            .default_filter(&images)
            .build();
        let kept = kept.clone();
        dialog.open(
            button.root().and_downcast::<gtk::Window>().as_ref(),
            gio::Cancellable::NONE,
            move |chosen| {
                if let Ok(file) = chosen {
                    write(&kept, "launcher-icon", &file.uri().to_variant());
                }
            },
        );
    });
    row
}
