//! What Search finds besides the apps, which meridian-shell reads.

use meridian_i18n::gettext;
use meridian_toolkit::{Sender, View, preferences_page, style::Style};

use crate::{
    rows::{group, installed_settings, switch},
    window::{Message, Page, Ui},
};

struct Search {
    dock: Option<gio::Settings>,
}

pub fn page(sender: &Sender<Message>) -> Box<dyn Page> {
    Box::new(Search {
        dock: installed_settings(sender, "org.meridian.dock"),
    })
}

impl Page for Search {
    fn view(&self, _: &Ui, style: &Style) -> View<Message> {
        let groups = self.dock.iter().map(|dock| {
            group(
                style,
                gettext("Search"),
                gettext("What it finds besides the apps"),
                [
                    switch(
                        style,
                        dock,
                        "launcher-calculator",
                        gettext("Sums"),
                        gettext("Worked out as they are typed; Enter copies the result"),
                    ),
                    switch(
                        style,
                        dock,
                        "launcher-windows",
                        gettext("Open Windows"),
                        gettext("Found by their titles, and brought forward"),
                    ),
                    switch(
                        style,
                        dock,
                        "launcher-settings",
                        gettext("Settings"),
                        gettext("Its pages, opened where they are found"),
                    ),
                ],
            )
        });
        preferences_page(groups)
    }
}
