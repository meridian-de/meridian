//! The tiles of home, each an app's icon and name or a folder's icon
//! showing its first apps, in places numbered row by row from the top left
//! of their page, going from one to another on a spring; and the open
//! folder's name, edited in a field in its place.

use meridian_i18n::tr;
use std::collections::HashMap;

use meridian_desktop::DesktopEntry;

use meridian_toolkit::{
    Align, DragPhase, Font, Insets, Keysym, Side, Spring, View, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion,
    canvas::{DropShadow, Point},
    entry, grid, icon, label, overlay, paint, row,
    style::{Style, Tier},
};

use super::{
    DOTS, FOLDER_DOTS_ABOVE, FOLDER_PADDING, FOLDER_TITLE, FOLDER_TITLE_BELOW, Grid, Message,
    TILE_HEIGHT, Tile, Tiles, cell, drags::Board, float, folders::Folder,
};
use crate::apps;

const BUTTON_INSET: f32 = 12.0;
const TILE_RADIUS: f32 = 10.0;
const NAME_SPACING: f32 = 8.0;
/// A name has the width of its cell but for this much, before the next
/// one's, and is set small.
const NAME_ROOM: f32 = 4.0;
const NAME_FONT: Font = Font::SMALL;
const ICON_MIDDLE: f32 = 63.0;
const ONTO: f32 = 1.08;
const MENU_GAP: f32 = 9.0;
const FOLDER_ICON_RADIUS: f32 = 26.0;
const PREVIEW_SIZE: f32 = 24.0;
const PREVIEW_SPACING: f32 = 4.0;
const PREVIEWED: usize = 9;
/// The mark of an app that runs sandboxed, on its icon.
const SANDBOX_MARK_SIZE: f32 = 20.0;
const TITLE_FONT: Font = Font::HEADING.size(15.4);
const TITLE_PADDING: Insets = Insets {
    top: 2.0,
    right: 10.0,
    bottom: 2.0,
    left: 10.0,
};
const TITLE_RADIUS: f32 = 10.0;
const TITLE_FIELD_WIDTH: f32 = 170.0;
const KEYS_WIDTH: f32 = 40.0;
const KEYS_ICON: f32 = 16.0;
const KEYS_SPACING: f32 = 6.0;

impl Grid {
    pub(super) fn page_view(
        &self,
        style: &Style,
        board: Board,
        page: usize,
        tiles: &[Tile],
        places: Option<&HashMap<String, usize>>,
    ) -> View<Message> {
        let (columns, rows) = self.size_of(board);
        let room = (columns * rows).max(1);
        let corner = self.corner_in_page(board);
        overlay(tiles.iter().enumerate().map(|(index, tile)| {
            let key = tile.key();
            let slot = match board {
                Board::Pages => self.slot_of(&key, index),
                Board::Folder => index,
            };
            let place = places.map_or(Some(page * room + slot), |places| places.get(&key).copied());
            let (shown, at) = match place {
                Some(place) if place / room == page => (true, place % room),
                Some(place) if place / room > page => (false, room - 1),
                Some(_) => (false, 0),
                None => (false, slot),
            };
            let (x, y) = cell(at, columns, self.tiles);
            let (x, y) = (corner.0 + x, corner.1 + y);
            // In a view of its own, so as not to show one carried.
            let faded = overlay![self.tile_view(style, tile, board)]
                .opacity(if shown { 1.0 } else { 0.0 })
                .animate(Spring::QUICK);
            let moving = overlay![faded]
                .align(Align::Start, Align::Start)
                .offset(x, y)
                .animate(Spring::SWIFT);
            let moving = match &self.landing {
                Some(landing) if landing.key == key && landing.board == board => {
                    let (from_x, from_y) = self.place_on_display(board, landing.at);
                    moving.enter_from(from_x - x, from_y - y, landing.count)
                }
                _ => moving,
            };
            moving.key(key)
        }))
        .into()
    }

    fn dotted(&self, tile: &Tile) -> bool {
        let notifications = &self.shell.notifications;
        let notified = |app: &DesktopEntry| notifications.has_dot(app.id());
        match tile {
            Tile::App(app) => notified(app),
            Tile::Folder(folder) => folder.apps.iter().any(notified),
        }
    }

    pub(super) fn tile_view(&self, style: &Style, tile: &Tile, board: Board) -> View<Message> {
        let key = tile.key();
        let chosen = self.chosen.as_ref() == Some(&key) && self.in_use() == board;
        let onto = self
            .carried
            .as_ref()
            .is_some_and(|carried| carried.board == board && carried.onto.as_ref() == Some(&key));
        // Carried, its place is left empty until it is let go of.
        let hidden = self
            .lifted
            .as_ref()
            .is_some_and(|lifted| lifted.key == key && lifted.board == board && !lifted.let_go);
        let menu_key = key.clone();
        let tiles = self.tiles;
        let dotted = self.dotted(tile);
        let mut button = overlay![face(tile, tiles, dotted).align(Align::Center, Align::Center)]
            .min_size(tiles.width() - BUTTON_INSET, tiles.height() - BUTTON_INSET)
            .radius(TILE_RADIUS)
            .icon_control(chosen || onto)
            .scale(if onto { ONTO } else { 1.0 })
            .animate(Spring::QUICK)
            // The arrows choose among the tiles, and the search keeps
            // the focus.
            .focusable(false)
            .on_press(Message::Pressed(key.clone()))
            .on_secondary_press(move |_, _| Message::TileMenu(menu_key.clone(), board))
            .on_touch_long_press(Message::TileMenu(key.clone(), board));
        if !key.is_empty() {
            let (icon_tile, lifted) = (tile.clone(), key.clone());
            button = button
                .draggable(key.clone(), move |_| tile_icon(&icon_tile, tiles))
                .on_drag(move |drag| match drag.phase {
                    DragPhase::Began | DragPhase::Moved => Message::Lifted(lifted.clone(), board),
                    DragPhase::Ended | DragPhase::Refused => Message::Ended,
                });
        }
        if let Some(menu) = self.tile_menu(style, &key, board) {
            button = button
                .popover(Side::Bottom, menu)
                .popover_offset(0.0, MENU_GAP)
                .on_popover_dismissed(Message::MenuClosed);
        }
        overlay![button.align(Align::Center, Align::Center)]
            .min_size(tiles.width(), tiles.height())
            .opacity(if hidden { 0.0 } else { 1.0 })
            .into()
    }

    pub(super) fn folder_title(&self) -> View<Message> {
        if let Some(text) = &self.renaming {
            let field = entry(text)
                .font(TITLE_FONT)
                .centered()
                .no_focus_ring()
                .autofocus()
                .on_input(Message::Renamed)
                .on_submit(Message::RenameEnded(true))
                .on_focus(Message::TitleFocused)
                .on_key(|keystroke| {
                    (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                        .then_some(Message::RenameEnded(false))
                });
            let field = overlay![field.margin(TITLE_PADDING)]
                .min_size(TITLE_FIELD_WIDTH, 0.0)
                .radius(TITLE_RADIUS)
                .background(paint::GLASS_CONTROL)
                .inset()
                .key("field");
            if !self.offers_keys() {
                return field.into();
            }
            // Kept from the focus, which stays in the field.
            let keys = overlay![
                icon("input-keyboard-symbolic", KEYS_ICON).align(Align::Center, Align::Center)
            ]
            .min_size(KEYS_WIDTH, 0.0)
            .expand_height()
            .radius(TITLE_RADIUS)
            .background(paint::GLASS_CONTROL)
            .pressed_background(paint::GLASS_CONTROL_PRESSED)
            .inset();
            let keys = if self.keyboard.1 {
                keys.chosen(true)
            } else {
                keys
            };
            let keys = keys
                .focusable(false)
                .on_press(Message::Keys)
                .tooltip(tr!("on-screen-keyboard"))
                .key("keys");
            return row![field, keys].spacing(KEYS_SPACING).into();
        }
        let name = self
            .folder
            .as_ref()
            .map_or_else(String::new, |folder| folder.name.clone());
        // As wide as the field it is edited in.
        overlay![
            label(name)
                .font(TITLE_FONT)
                .align(Align::Center, Align::Center)
                .margin(TITLE_PADDING)
        ]
        .min_size(TITLE_FIELD_WIDTH, 0.0)
        .radius(TITLE_RADIUS)
        .hover_background(paint::GLASS_CONTROL)
        .on_press(Message::Rename(false))
        .on_touch_press(Message::Rename(true))
        .key("name")
        .into()
    }

    fn offers_keys(&self) -> bool {
        let opens_by_itself = crate::config::get::<meridian_config::groups::Keyboard>().opens;
        self.renamed_by_finger && self.keyboard.0 && !opens_by_itself
    }

    pub(super) fn slot_of(&self, key: &str, index: usize) -> usize {
        self.cells.get(key).copied().unwrap_or(index)
    }

    pub(super) fn size_of(&self, board: Board) -> (usize, usize) {
        match board {
            Board::Pages => self.size,
            Board::Folder => self.folder_room,
        }
    }

    pub(super) fn corner_in_page(&self, board: Board) -> (f32, f32) {
        match board {
            Board::Pages => {
                let (width, height) = self.display_size();
                let (columns, rows) = self.size;
                let room = self.room();
                let across = width - room.left - room.right;
                let area = height - crate::mobile::bar_height() - DOTS - room.below;
                (
                    room.left + ((across - float(columns) * self.tiles.width()) / 2.0).floor(),
                    ((area - float(rows) * self.tiles.height()) / 2.0).floor(),
                )
            }
            Board::Folder => (0.0, 0.0),
        }
    }

    pub(super) fn corner_of(&self, board: Board) -> (f32, f32) {
        let (x, y) = self.corner_in_page(board);
        match board {
            Board::Pages => (x, crate::mobile::bar_height() + y),
            Board::Folder => {
                let (left, top, _, _) = self.folder_card_bounds();
                (
                    left + x + FOLDER_PADDING.left,
                    top + y + FOLDER_PADDING.top + FOLDER_TITLE + FOLDER_TITLE_BELOW,
                )
            }
        }
    }

    fn place_on_display(&self, board: Board, (x, y): (f32, f32)) -> (f32, f32) {
        let (left, top) = self.corner_of(board);
        let (page_left, page_top) = self.corner_in_page(board);
        (
            x - self.tiles.width() / 2.0 - (left - page_left),
            y - self.tiles.icon_middle() - (top - page_top),
        )
    }

    pub(super) fn folder_card_bounds(&self) -> (f32, f32, f32, f32) {
        let (width, height) = self.display_size();
        let (columns, rows) = self.folder_room;
        let dots = if self.folder_pages() > 1 {
            FOLDER_DOTS_ABOVE + DOTS
        } else {
            0.0
        };
        let card_width =
            float(columns) * self.tiles.width() + FOLDER_PADDING.left + FOLDER_PADDING.right;
        let card_height = FOLDER_PADDING.top
            + FOLDER_TITLE
            + FOLDER_TITLE_BELOW
            + float(rows) * self.tiles.height()
            + dots
            + FOLDER_PADDING.bottom;
        (
            (width - card_width) / 2.0,
            (height - card_height) / 2.0,
            card_width,
            card_height,
        )
    }
}

fn face(tile: &Tile, tiles: Tiles, dotted: bool) -> View<Message> {
    let shadow = super::home::NAME_SHADOW;
    let name = label(tile.name())
        .font(NAME_FONT)
        .ellipsize()
        .max_text_width(tiles.width() - NAME_ROOM)
        .align(Align::Center, Align::Start)
        .drop_shadow(DropShadow {
            offset: Point {
                x: shadow.x,
                y: shadow.y,
            },
            blur: shadow.blur,
            color: shadow.color,
        });
    let icon = apps::with_dot(tile_icon(tile, tiles), tiles.icon(), dotted);
    meridian_toolkit::column([icon.align(Align::Center, Align::Start), name.into()])
        .spacing(NAME_SPACING)
        .into()
}

fn tile_icon<M: 'static>(tile: &Tile, tiles: Tiles) -> View<M> {
    match tile {
        Tile::App(app) => apps::marked(app, apps::app_icon(app, tiles.icon()), SANDBOX_MARK_SIZE),
        Tile::Folder(folder) => folder_icon(folder, tiles),
    }
}

fn folder_icon<M: 'static>(folder: &Folder, tiles: Tiles) -> View<M> {
    let (preview, spacing) = (
        PREVIEW_SIZE * tiles.scale(),
        PREVIEW_SPACING * tiles.scale(),
    );
    let inset = (tiles.icon() - 3.0 * preview - 2.0 * spacing) / 2.0;
    let previews = grid(
        folder
            .apps
            .iter()
            .take(PREVIEWED)
            .enumerate()
            .map(|(at, app)| apps::app_icon(app, preview).cell(at % 3, at / 3, 1, 1)),
    )
    .grid_spacing(spacing, spacing)
    .align(Align::Start, Align::Start)
    .margin(Insets {
        top: inset,
        left: inset,
        ..Insets::default()
    });
    overlay![previews]
        .min_size(tiles.icon(), tiles.icon())
        .radius(FOLDER_ICON_RADIUS * tiles.scale())
        .part(Tier::Bar)
        .into()
}

impl Tiles {
    pub(super) fn icon_middle(self) -> f32 {
        ICON_MIDDLE + (self.height() - TILE_HEIGHT) / 2.0
    }
}
