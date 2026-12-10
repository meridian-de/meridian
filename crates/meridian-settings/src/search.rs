//! What Search finds besides the apps, which meridian-shell reads.

use meridian_config::groups;
use meridian_locale::tr;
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
            tr!("search"),
            tr!("what-it-finds-besides-the-apps"),
            [
                config::switch::<groups::Search>(
                    |search| &mut search.sums,
                    "sums",
                    tr!("sums"),
                    tr!("worked-out-as-they-are-typed"),
                ),
                config::switch::<groups::Search>(
                    |search| &mut search.open_windows,
                    "open-windows",
                    tr!("open-windows"),
                    tr!("found-by-their-titles-and-brought"),
                ),
                config::switch::<groups::Search>(
                    |search| &mut search.settings_pages,
                    "settings-pages",
                    tr!("settings-2"),
                    tr!("its-pages-opened-where-they-are"),
                ),
            ],
        )])
        .into()
    }
}
