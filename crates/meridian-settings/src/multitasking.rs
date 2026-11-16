//! Workspaces, as many as are used or a number of them.

use meridian_config::groups::Workspaces;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Steps, View, Widget, WidgetInput, WidgetLook, card_list, section, sections, spin_row,
    style::DISABLED, switch_row,
};

use crate::{
    config,
    window::{Message as Shown, Page, Ui},
};

#[derive(Debug, Clone)]
pub enum Message {
    Dynamic(bool),
    Count(f64),
}

struct Multitasking;

pub fn page(_: &meridian_toolkit::Sender<Shown>) -> Box<dyn Page> {
    Box::new(Multitasking)
}

impl Page for Multitasking {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let Shown::Multitasking(message) = message else {
            return;
        };
        match *message {
            Message::Dynamic(dynamic) => {
                config::change::<Workspaces>(|workspaces| workspaces.dynamic = dynamic);
            }
            #[expect(clippy::cast_possible_truncation, reason = "within its steps")]
            Message::Count(count) => {
                config::change::<Workspaces>(|workspaces| workspaces.count = count.round() as u32);
            }
        }
    }

    fn view(&self, _: &Ui) -> View<Shown> {
        let workspaces = config::get::<Workspaces>();
        let dynamic = workspaces.dynamic;
        let rows = [
            View::from(
                switch_row(
                    gettext("Dynamic Workspaces"),
                    dynamic,
                    Shown::Multitasking(Message::Dynamic(!dynamic)),
                )
                .subtitle(gettext(
                    "One empty workspace is always kept at the end, and empty ones go once left",
                ))
                .key("dynamic"),
            ),
            spin_row(
                gettext("Number of Workspaces"),
                f64::from(workspaces.count),
                Steps::new(1.0, 36.0, 1.0),
                |count| Shown::Multitasking(Message::Count(count)),
            )
            .enabled(!dynamic)
            .opacity(if dynamic { DISABLED } else { 1.0 })
            .key("count")
            .into(),
        ];
        sections([section(gettext("Workspaces"))
            .contents(Some(card_list(rows)))
            .key("workspaces")])
        .into()
    }
}
