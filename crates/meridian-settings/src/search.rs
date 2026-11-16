//! What Search finds besides the apps, which meridian-shell reads.

use meridian_config::groups;
use meridian_i18n::gettext;
use meridian_toolkit::{Sender, View, sections};

use crate::{
    config,
    rows::group,
    window::{Message, Page, Ui},
};

struct Search;

pub fn page(_: &Sender<Message>) -> Box<dyn Page> {
    Box::new(Search)
}

impl Page for Search {
    fn view(&self, _: &Ui) -> View<Message> {
        sections([group(
            gettext("Search"),
            gettext("What it finds besides the apps"),
            [
                config::switch::<groups::Search>(
                    |search| &mut search.sums,
                    "sums",
                    gettext("Sums"),
                    gettext("Worked out as they are typed; Enter copies the result"),
                ),
                config::switch::<groups::Search>(
                    |search| &mut search.open_windows,
                    "open-windows",
                    gettext("Open Windows"),
                    gettext("Found by their titles, and brought forward"),
                ),
                config::switch::<groups::Search>(
                    |search| &mut search.settings_pages,
                    "settings-pages",
                    gettext("Settings"),
                    gettext("Its pages, opened where they are found"),
                ),
            ],
        )])
        .into()
    }
}
