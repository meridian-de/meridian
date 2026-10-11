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
    launcher_icon: adw::ToggleGroup,
    launcher_image: gtk::Image,
    showing_icon: Cell<bool>,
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

    let launcher_icon: adw::ToggleGroup = object(&builder, "launcher_icon");
    if let Some(logo) = glib::os_info("LOGO") {
        let name = glib::os_info("NAME");
        let toggle = adw::Toggle::new();
        toggle.set_name(Some(&logo));
        toggle.set_icon_name(Some(&logo));
        let distribution = name.map_or_else(|| gettext("Distribution"), Into::into);
        toggle.set_tooltip(&gettext_f(
            "{distribution} Logo",
            &[("distribution", &distribution)],
        ));
        launcher_icon.add(toggle);
    }

    let dock = Rc::new(Dock {
        page: page.clone(),
        folders: object(&builder, "folders"),
        folders_group: object(&builder, "folders_group"),
        show_downloads: object(&builder, "show_downloads"),
        add_folder: object(&builder, "add_folder"),
        _applets: DockApplets::new(&builder, &settings),
        launcher_image: object(&builder, "launcher_image_icon"),
        launcher_icon,
        showing_icon: Cell::new(false),
        settings,
    });
    let weak = Rc::downgrade(&dock);
    dock.launcher_icon.connect_active_name_notify(move |group| {
        if let (Some(dock), Some(name)) = (weak.upgrade(), group.active_name())
            && !dock.showing_icon.get()
        {
            write(&dock.settings, "launcher-icon", &name.to_variant());
        }
    });
    let weak = Rc::downgrade(&dock);
    object::<gtk::Button>(&builder, "launcher_image").connect_clicked(move |_| {
        if let Some(dock) = weak.upgrade() {
            dock.choose_launcher_image();
        }
    });
    for key in ["launcher-icon", "folders", meridian_applets::DOCK_APPLETS] {
        let weak = Rc::downgrade(&dock);
        dock.settings.connect_changed(Some(key), move |_, key| {
            if let Some(dock) = weak.upgrade() {
                if key == "launcher-icon" {
                    dock.show_launcher_icon();
                } else {
                    dock.show_folders();
                }
            }
        });
    }
    dock.show_launcher_icon();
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
        ("hide-minimized-apps", "hide_minimized_apps"),
        ("live-previews", "live_previews"),
        ("show-launcher", "show_launcher"),
        ("show-downloads", "show_downloads"),
        ("magnification", "magnification"),
    ] {
        settings
            .bind(key, &object::<adw::SwitchRow>(builder, id), "active")
            .build();
    }
    for (key, id) in [
        ("show-launcher", "launcher_icon_row"),
        ("magnification", "magnification_size"),
    ] {
        settings
            .bind(key, &object::<gtk::Widget>(builder, id), "sensitive")
            .get()
            .build();
    }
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

    fn show_launcher_icon(&self) {
        let icon = self.settings.string("launcher-icon");
        let preset = self.launcher_icon.toggle_by_name(&icon);
        self.showing_icon.set(true);
        self.launcher_icon.set_active(
            preset
                .as_ref()
                .map_or(gtk::INVALID_LIST_POSITION, adw::Toggle::index),
        );
        self.showing_icon.set(false);
        // The button shows the image chosen, while it is the one in the dock.
        if preset.is_none() && glib::Uri::is_valid(&icon, glib::UriFlags::NONE).is_ok() {
            self.launcher_image
                .set_from_gicon(&gio::FileIcon::new(&gio::File::for_uri(&icon)));
        } else {
            self.launcher_image
                .set_icon_name(Some("image-x-generic-symbolic"));
        }
    }

    fn choose_launcher_image(self: &Rc<Self>) {
        let images = gtk::FileFilter::new();
        images.set_name(Some(&gettext("Images")));
        images.add_mime_type("image/*");
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Choose an Image"))
            .default_filter(&images)
            .build();
        let weak = Rc::downgrade(self);
        dialog.open(
            self.window().as_ref(),
            gio::Cancellable::NONE,
            move |chosen| {
                if let (Ok(file), Some(dock)) = (chosen, weak.upgrade()) {
                    write(&dock.settings, "launcher-icon", &file.uri().to_variant());
                }
            },
        );
    }

    fn window(&self) -> Option<gtk::Window> {
        self.page.root().and_downcast()
    }
}
