//! Browsing the apps on the card: chips under the field for the sections
//! that have apps, then the sections themselves, each a heading over the
//! apps' icons with their names under them, the card scrolling. A chip
//! shows its section alone, and pressed again every section. The arrows
//! move a highlight from icon to icon across the sections, Enter starts the
//! app it is on; a secondary press or a finger held on an icon opens its
//! menu, and an icon dragged onto the dock pins its app there.

use meridian_desktop::DesktopEntry;
use meridian_i18n::tr;
use meridian_toolkit::{
    Align, Axis, Font, Insets, Keysym, MenuItem, Side, View, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, WidgetMaterial, column, label, lazy_grid, menu, overlay, row, scroll,
};

use super::{
    Card, Message,
    sections::{Section, Shelf},
};
use crate::apps;

pub(super) const TILE_WIDTH: f32 = 92.0;
const TILE_HEIGHT: f32 = 100.0;
pub(crate) const TILE_ICON: f32 = 56.0;
const TILE_INSET: f32 = 4.0;
const TILE_RADIUS: f32 = 14.0;
const TILE_PADDING: f32 = 6.0;
const NAME_SPACING: f32 = 6.0;
const NAME_FONT: Font = Font::SMALL;
const SANDBOX_MARK_SIZE: f32 = 14.0;
pub(super) const COLUMNS: usize = 7;
pub(super) const SIDES: f32 = 18.0;
const BOTTOM: f32 = 12.0;
const HEADING: f32 = 34.0;
const HEADING_FONT: Font = Font::HEADING;
const HEADING_OPACITY: f32 = 0.7;
const CHIP: f32 = 30.0;
const CHIP_SIDES: f32 = 12.0;
const CHIP_FONT: Font = Font::SMALL;
const CHIP_SPACING: f32 = 6.0;
const CHIPS_PADDING: Insets = Insets {
    top: 2.0,
    right: SIDES,
    bottom: 12.0,
    left: SIDES,
};
const MENU_GAP: f32 = 4.0;

pub(super) type Chosen = (Section, usize);

impl Card {
    pub(super) fn shown_shelves(&self) -> Vec<&Shelf> {
        self.shelves
            .iter()
            .filter(|shelf| self.chip.is_none_or(|chip| chip == shelf.section))
            .collect()
    }

    pub(super) fn choose_chip(&mut self, chip: Option<Section>) {
        self.chip = if self.chip == chip { None } else { chip };
        self.tile = None;
        self.tile_menu = None;
    }

    pub(super) fn step(&mut self, key: Keysym) {
        let lengths: Vec<usize> = self
            .shown_shelves()
            .iter()
            .map(|shelf| shelf.apps.len())
            .collect();
        let sections: Vec<Section> = self
            .shown_shelves()
            .iter()
            .map(|shelf| shelf.section)
            .collect();
        let at = self.tile.and_then(|(section, index)| {
            sections
                .iter()
                .position(|shown| *shown == section)
                .map(|shelf| (shelf, index))
        });
        if let Some((shelf, index)) = stepped(&lengths, self.columns(), at, key) {
            self.tile = Some((sections[shelf], index));
            self.sight += 1;
        }
    }

    pub(super) fn chosen_app(&self) -> Option<DesktopEntry> {
        let (section, index) = self.tile?;
        self.shelves
            .iter()
            .find(|shelf| shelf.section == section)?
            .apps
            .get(index)
            .cloned()
    }

    pub(super) fn columns(&self) -> usize {
        if self.sheet_on().is_some() {
            self.sheet_columns().0
        } else {
            self.frame().columns
        }
    }

    pub(super) fn chips(&self) -> View<Message> {
        let chip = |title: String, chosen: bool, pressed: Option<Section>| {
            let title = label(title)
                .font(CHIP_FONT)
                .align(Align::Center, Align::Center)
                .margin(Insets {
                    left: CHIP_SIDES,
                    right: CHIP_SIDES,
                    ..Insets::default()
                });
            let chip = overlay![title]
                .min_size(0.0, CHIP)
                .radius(CHIP / 2.0)
                .focusable(false)
                .on_press(Message::Chip(pressed));
            if chosen {
                chip.chosen(true)
            } else {
                chip.control(true)
            }
        };
        let chips = std::iter::once(chip(tr!("all"), self.chip.is_none(), None)).chain(
            self.shelves.iter().map(|shelf| {
                chip(
                    tr!(shelf.section.title()),
                    self.chip == Some(shelf.section),
                    Some(shelf.section),
                )
            }),
        );
        scroll(
            Axis::Across,
            row(chips).spacing(CHIP_SPACING).margin(CHIPS_PADDING),
        )
        .max_content_size(f32::INFINITY)
        .into()
    }

    pub(super) fn shelves_view(&self, columns: usize, width: f32) -> View<Message> {
        let sections = self.shown_shelves().into_iter().map(|shelf| {
            let apps = std::rc::Rc::new(shelf.apps.clone());
            let section = shelf.section;
            let chosen = self
                .tile
                .filter(|(on, _)| *on == section)
                .map(|(_, index)| index);
            let menu = self.tile_menu.clone();
            let pinned = crate::mobile::docked(self.on_mobile());
            let built = std::rc::Rc::clone(&apps);
            let mut grid = lazy_grid(columns, apps.len(), (width, TILE_HEIGHT), move |at| {
                let app = &built[at];
                let open = menu.as_deref() == Some(app.id());
                let pinned = pinned.iter().any(|pinned| pinned == app.id());
                tile(
                    app,
                    chosen == Some(at),
                    width,
                    open.then(|| tile_menu(app, pinned)),
                )
            });
            if let Some(index) = chosen {
                grid = grid.scroll_into_view(index, index, self.sight);
            }
            column![
                label(tr!(section.title()))
                    .font(HEADING_FONT)
                    .opacity(HEADING_OPACITY)
                    .align(Align::Start, Align::Center)
                    .min_size(0.0, HEADING)
                    .margin(Insets {
                        left: TILE_INSET,
                        ..Insets::default()
                    }),
                grid.align(Align::Start, Align::Start),
            ]
            .key(section)
        });
        #[expect(clippy::cast_precision_loss, reason = "a few columns")]
        let across = columns as f32 * width;
        // Anew for each chip, so that it shows from its top.
        scroll(
            Axis::Down,
            column(sections)
                .min_size(across, 0.0)
                .max_width(across)
                .align(Align::Center, Align::Start)
                .margin(Insets {
                    left: SIDES,
                    right: SIDES,
                    bottom: BOTTOM,
                    ..Insets::default()
                }),
        )
        .max_content_size(f32::INFINITY)
        .key(("shelves", self.chip))
        .into()
    }
}

/// The menu of `app`'s tile, `pinned` to the dock or not.
fn tile_menu(app: &DesktopEntry, pinned: bool) -> View<Message> {
    let id = app.id().to_owned();
    let mut last = Vec::new();
    if apps::page_shown_by(app).is_some() {
        last.push(MenuItem::new(
            tr!("app-details"),
            Message::Details(id.clone()),
        ));
    }
    let chosen = id.clone();
    let sections = apps::app_menu_items(
        app,
        vec![MenuItem::new(tr!("open"), Message::Start(id))],
        Some(pinned),
        last,
        move |choice| Message::TileChose(chosen.clone(), choice),
    );
    menu(sections).on_key(|keystroke| {
        (keystroke.pressed && keystroke.keysym == Keysym::Escape).then_some(Message::TileMenuClosed)
    })
}

fn tile(
    app: &DesktopEntry,
    chosen: bool,
    width: f32,
    menu: Option<View<Message>>,
) -> View<Message> {
    let icon = apps::marked(app, apps::app_icon(app, TILE_ICON), SANDBOX_MARK_SIZE);
    let name = label(app.name())
        .font(NAME_FONT)
        .ellipsize()
        .max_text_width(width - 2.0 * (TILE_INSET + TILE_PADDING))
        .align(Align::Center, Align::Start);
    let face = column![icon.align(Align::Center, Align::Start), name]
        .spacing(NAME_SPACING)
        .margin(Insets::all(TILE_PADDING));
    let id = app.id().to_owned();
    let (pressed, held) = (id.clone(), id.clone());
    let preview = app.clone();
    let mut button = overlay![face.align(Align::Center, Align::Center)]
        .min_size(width - 2.0 * TILE_INSET, TILE_HEIGHT - 2.0 * TILE_INSET)
        .radius(TILE_RADIUS)
        .icon_control(chosen)
        // The arrows choose among the tiles, and the field keeps the focus.
        .focusable(false)
        .tooltip(app.name())
        .on_press(Message::Start(id.clone()))
        .on_secondary_press(move |_, _| Message::TileMenu(pressed.clone()))
        .on_touch_long_press(Message::TileMenu(held))
        .draggable(id, move |_| apps::app_icon(&preview, TILE_ICON));
    if let Some(menu) = menu {
        button = button
            .popover(Side::Bottom, menu)
            .popover_offset(0.0, MENU_GAP)
            .on_popover_dismissed(Message::TileMenuClosed);
    }
    overlay![button.align(Align::Center, Align::Center)]
        .min_size(width, TILE_HEIGHT)
        .into()
}

fn stepped(
    lengths: &[usize],
    columns: usize,
    at: Option<(usize, usize)>,
    key: Keysym,
) -> Option<(usize, usize)> {
    let columns = columns.max(1);
    let filled = |shelf: usize| lengths.get(shelf).is_some_and(|length| *length > 0);
    let Some((shelf, index)) = at.filter(|(shelf, index)| lengths.get(*shelf) > Some(index)) else {
        return (0..lengths.len())
            .find(|shelf| filled(*shelf))
            .map(|shelf| (shelf, 0));
    };
    let last = lengths[shelf] - 1;
    let column = index % columns;
    let next = (shelf + 1..lengths.len()).find(|shelf| filled(*shelf));
    let before = (0..shelf).rev().find(|shelf| filled(*shelf));
    let moved = match key {
        Keysym::Left if index > 0 => (shelf, index - 1),
        Keysym::Left => before.map(|shelf| (shelf, lengths[shelf] - 1))?,
        Keysym::Right if index < last => (shelf, index + 1),
        Keysym::Right => (next?, 0),
        Keysym::Up if index >= columns => (shelf, index - columns),
        Keysym::Up => {
            let shelf = before?;
            let length = lengths[shelf];
            let row = (length - 1) / columns;
            (shelf, (row * columns + column).min(length - 1))
        }
        Keysym::Down if index / columns < last / columns => (shelf, (index + columns).min(last)),
        Keysym::Down => {
            let shelf = next?;
            (shelf, column.min(lengths[shelf] - 1))
        }
        _ => return None,
    };
    Some(moved)
}

#[cfg(test)]
mod tests {
    use meridian_toolkit::Keysym;

    use super::stepped;

    const LENGTHS: [usize; 2] = [9, 3];

    fn step(at: (usize, usize), key: Keysym) -> Option<(usize, usize)> {
        stepped(&LENGTHS, 7, Some(at), key)
    }

    #[test]
    fn the_first_arrow_goes_onto_the_first_app() {
        assert_eq!(stepped(&LENGTHS, 7, None, Keysym::Down), Some((0, 0)));
        assert_eq!(stepped(&[0, 2], 7, None, Keysym::Right), Some((1, 0)));
    }

    #[test]
    fn left_and_right_go_on_into_the_next_section() {
        assert_eq!(step((0, 8), Keysym::Right), Some((1, 0)));
        assert_eq!(step((1, 0), Keysym::Left), Some((0, 8)));
        assert_eq!(step((1, 2), Keysym::Right), None);
        assert_eq!(step((0, 0), Keysym::Left), None);
    }

    #[test]
    fn up_and_down_keep_the_column_across_sections() {
        assert_eq!(step((0, 3), Keysym::Down), Some((0, 8)));
        assert_eq!(step((0, 1), Keysym::Down), Some((0, 8)));
        assert_eq!(step((0, 8), Keysym::Down), Some((1, 1)));
        assert_eq!(step((0, 7), Keysym::Up), Some((0, 0)));
        assert_eq!(step((1, 2), Keysym::Up), Some((0, 8)));
        assert_eq!(step((1, 0), Keysym::Up), Some((0, 7)));
        assert_eq!(step((0, 6), Keysym::Down), Some((0, 8)));
    }
}
