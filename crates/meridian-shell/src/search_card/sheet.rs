//! Search over the whole of a Mobile display: a sheet of glass over home
//! with the field at its bottom, over the keys, and what it finds above
//! the field: the apps in a row of icons as large as home's right above
//! it, under the thumb, and the rest in rows above them. Before anything is
//! typed it browses the apps by section, the chips right over the field,
//! as many across as home has columns. A finger up on home
//! brings it in, Meridian posing it while the finger has it; opened or
//! closed otherwise, by home's own field too, Meridian slides it up from
//! the bottom edge and back down. A finger down on it takes it shut, and a
//! tap where it shows nothing closes it.

use meridian_desktop::DesktopEntry;
use meridian_i18n::tr;
use meridian_toolkit::meridian::Pulls;
use meridian_toolkit::{
    Align, Axis, Font, Insets, Output, Swipe, View, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMaterial, column, empty, label, overlay, row, scroll, style::Tier,
};

use super::{ACTION, Card, Hit, Message, NONE_OPACITY, ROW, ROWS_PADDING, Way, hit_row};
use crate::{
    Shell,
    app_grid::{HomeCells, Pull},
    apps, session,
};

const BELOW: f32 = 16.0;
const CELLS: HomeCells = HomeCells {
    columns: 4,
    width: 96.0,
    icon: 56.0,
};
const TILE_INSET: f32 = 12.0;
const TILE_PADDING: f32 = 6.0;
const TILE_RADIUS: f32 = 10.0;
const NAME_SPACING: f32 = 8.0;
const NAME_FONT: Font = Font::SMALL;
const NAME_ROOM: f32 = 4.0;

type Found<'a> = (usize, &'a Hit);

fn cells(shell: &Shell) -> HomeCells {
    shell.home_cells.get().unwrap_or(CELLS)
}

impl Card {
    pub(super) fn sheet_on(&self) -> Option<&Output> {
        self.display()
            .filter(|display| display.mobile && self.way == Way::Alone)
    }

    pub(super) fn open_by_itself(&mut self, output: Option<String>) {
        let mobile = self
            .outputs
            .iter()
            .find(|shown| output.as_ref().is_none_or(|name| *name == shown.name))
            .filter(|shown| shown.mobile && !self.shown);
        match mobile {
            Some(mobile) => self.slide(Some(mobile.name.clone())),
            None => self.open(output),
        }
    }

    pub(super) fn close(&mut self) {
        if self.sheet_on().is_some() && !self.pulled {
            self.pulled = true;
            self.slide(None);
        } else {
            self.closed();
        }
    }

    pub(super) fn pulled(&mut self, pull: Pull) {
        match pull {
            Pull::Open(output) => {
                if self.way != Way::Alone {
                    self.open(Some(output));
                }
                self.pulled = true;
            }
            Pull::Kept => self.pulled = false,
            Pull::Shut => {
                self.pulled = false;
                self.closed();
            }
        }
    }

    /// Meridian did not slide it in on the display `output` names, so it
    /// opens there at once; or out, so it goes at once.
    pub(super) fn not_slid(&mut self, output: Option<String>) {
        if output.is_some() {
            self.open(output);
        } else {
            self.pulled = false;
            self.closed();
        }
    }

    fn slide(&self, output: Option<String>) {
        let sender = self.sender.clone();
        meridian_loop::spawn(async move {
            let way = if output.is_some() { "in" } else { "out" };
            let mut words = vec!["slide", ACTION, way];
            words.extend(output.as_deref());
            if let Err(error) = session::ask_meridian(&words).await {
                tracing::warn!("meridian did not slide Search {way}: {error}");
                sender.send(Message::NotSlid(output));
            }
        });
    }

    pub(super) fn sheet_columns(&self) -> (usize, f32) {
        let cells = cells(&self.shell);
        (cells.columns.max(1), cells.width)
    }

    pub(super) fn sheet(&self) -> View<Message> {
        let bar = crate::mobile::bar_height();
        let mut parts = Vec::new();
        if self.finding() {
            parts.push(self.found());
        } else if self.text.trim().is_empty() {
            let (columns, tile) = self.sheet_columns();
            parts.push(self.shelves_view(columns, tile));
            parts.push(self.chips());
        }
        parts.push(self.field(false));
        let content = column(parts)
            .margin(Insets {
                top: bar,
                bottom: BELOW,
                ..Insets::default()
            })
            .align(Align::Fill, Align::End);
        overlay![
            empty().expand().part(Tier::Backdrop).on_tap(Message::Close),
            content,
        ]
        .clip()
        .shut_by(Swipe::Down)
        .into()
    }

    fn found(&self) -> View<Message> {
        if self.hits.is_empty() {
            return label(tr!("nothing-found"))
                .opacity(NONE_OPACITY)
                .min_size(0.0, ROW)
                .align(Align::Center, Align::Center)
                .into();
        }
        let (apps, others): (Vec<Found>, Vec<Found>) = self
            .hits
            .iter()
            .enumerate()
            .partition(|(_, hit)| hit.app().is_some());
        let mut parts: Vec<View<_>> = Vec::new();
        if !others.is_empty() {
            let rows = others
                .into_iter()
                .map(|(at, hit)| hit_row(hit, at, at == self.selected).min_size(0.0, ROW));
            parts.push(
                scroll(Axis::Down, column(rows).margin(Insets::all(ROWS_PADDING)))
                    .max_content_size(f32::INFINITY)
                    .into(),
            );
        }
        if !apps.is_empty() {
            let columns = cells(&self.shell).columns;
            let icons = apps.into_iter().take(columns).filter_map(|(at, hit)| {
                Some((
                    hit.app()?,
                    Message::Chose(at),
                    at == self.selected,
                    Some(at),
                ))
            });
            parts.push(self.icons(icons));
        }
        column(parts).into()
    }

    fn icons<'a>(
        &self,
        apps: impl Iterator<Item = (&'a DesktopEntry, Message, bool, Option<usize>)>,
    ) -> View<Message> {
        let cells = cells(&self.shell);
        let tiles = apps.map(|(app, pressed, chosen, menu)| {
            let icon = apps::app_icon(app, cells.icon);
            let name = label(app.name())
                .font(NAME_FONT)
                .ellipsize()
                .max_text_width(cells.width - NAME_ROOM)
                .align(Align::Center, Align::Start);
            let face = column![icon.align(Align::Center, Align::Start), name]
                .spacing(NAME_SPACING)
                .margin(Insets::all(TILE_PADDING));
            let mut button = overlay![face.align(Align::Center, Align::Center)]
                .min_size(cells.width - TILE_INSET, 0.0)
                .radius(TILE_RADIUS)
                .icon_control(chosen)
                .on_press(pressed);
            if let Some(at) = menu {
                button = button.on_secondary_press(move |x, y| Message::Menu(at, x, y));
            }
            overlay![button.align(Align::Center, Align::Center)].min_size(cells.width, 0.0)
        });
        row(tiles)
            .align(Align::Center, Align::End)
            .margin(Insets {
                top: ROWS_PADDING,
                bottom: ROWS_PADDING,
                ..Insets::default()
            })
            .into()
    }
}
