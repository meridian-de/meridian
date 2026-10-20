//! Workspaces, as many as are used or a number of them.

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Sender, Steps, View, preferences_page,
    style::{DISABLED, Style},
};

use crate::{
    rows::{group, installed_settings, spin, switch},
    window::{Message, Page, Ui},
};

struct Multitasking {
    settings: Option<(gio::Settings, gio::Settings)>,
}

pub fn page(sender: &Sender<Message>) -> Box<dyn Page> {
    let workspaces = installed_settings(sender, "org.meridian.workspaces");
    let wm = installed_settings(sender, "org.gnome.desktop.wm.preferences");
    Box::new(Multitasking {
        settings: workspaces.zip(wm),
    })
}

impl Page for Multitasking {
    fn view(&self, ui: &Ui, style: &Style) -> View<Message> {
        let groups = self.settings.iter().map(|(workspaces, wm)| {
            let dynamic = workspaces.boolean("dynamic");
            group(
                style,
                gettext("Workspaces"),
                "",
                [
                    switch(
                        style,
                        workspaces,
                        "dynamic",
                        gettext("Dynamic Workspaces"),
                        gettext(
                            "One empty workspace is always kept at the end, and empty ones go once left",
                        ),
                    ),
                    spin(
                        ui,
                        style,
                        wm,
                        "num-workspaces",
                        gettext("Number of Workspaces"),
                        "",
                        Steps::new(1.0, 36.0, 1.0),
                    )
                    .sensitive(!dynamic)
                    .opacity(if dynamic { DISABLED } else { 1.0 }),
                ],
            )
        });
        preferences_page(groups)
    }
}
