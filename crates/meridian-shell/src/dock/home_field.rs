//! Home's search field on a Mobile display: under the dock's icons, over
//! the gesture handle's strip, as wide as home's icons reach; a tap slides
//! Search in. It is the dock's, so that it shows over a solid dock and
//! takes the presses the dock would.

use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Sides, View, icon, label, overlay, row,
    style::{Style, Tier},
};

use super::{Message, Row, view::OnSurface};
use crate::{app_grid::HomeCells, search_card, session};

const FIELD: f32 = 44.0;
const ABOVE: f32 = 8.0;
const BELOW: f32 = 6.0;
const SIDES: f32 = 16.0;
const SPACING: f32 = 10.0;
const SYMBOL: f32 = 16.0;
const OPACITY: f32 = 0.7;
const BESIDE: f32 = 24.0;

impl Row {
    pub(super) fn home_field_room(&self) -> f32 {
        if self.on_mobile() && crate::mobile::home_search(self.mobile.as_ref()) {
            ABOVE + FIELD + BELOW
        } else {
            0.0
        }
    }

    pub(super) fn home_field(
        &self,
        style: &Style,
        height: f32,
        on: OnSurface,
    ) -> Option<View<Message>> {
        if self.home_field_room() == 0.0 {
            return None;
        }
        let length = self.length();
        let width = (self.shell.home_cells.get())
            .map_or(length - 2.0 * BESIDE, HomeCells::reach)
            .min(length);
        let bottom = height - crate::mobile::handle_strip(self.mobile.as_ref()) - BELOW;
        let content = row([
            icon("system-search-symbolic", SYMBOL).align(Align::Center, Align::Center),
            label(gettext("Search")).align(Align::Start, Align::Center),
        ])
        .spacing(SPACING)
        .opacity(OPACITY)
        .margin(Sides {
            left: SIDES,
            right: SIDES,
            ..Sides::default()
        });
        let pill = overlay([content])
            .radius(FIELD / 2.0)
            .part(style, Tier::Bar)
            .on_press(Message::HomeSearch)
            .solid();
        let left = ((length - width) / 2.0).floor();
        Some(
            on.place(pill, (left, bottom - FIELD), (width, FIELD))
                .key("home field"),
        )
    }

    pub(super) fn open_search(&self) {
        let Some(output) = self.display().map(|display| display.name.clone()) else {
            return;
        };
        glib::spawn_future_local(async move {
            let words = ["slide", search_card::ACTION, "in", &output];
            if let Err(error) = session::ask_meridian(&words).await {
                tracing::warn!("meridian did not slide Search in on {output}: {error}");
            }
        });
    }
}
