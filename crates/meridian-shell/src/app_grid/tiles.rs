//! The tiles of Show Apps, each an app's icon and name or a folder's icon
//! showing its first apps, in places numbered row by row from the top left
//! of their page, going from one to another on a spring; and the open
//! folder's name, edited in a field in its place.

use std::collections::HashMap;

use gio::prelude::*;
use meridian_i18n::gettext;

use meridian_toolkit::{
    Align, Carried, CarryPhase, DragPhase, Dropped, HEADING_FONT, Keysym, Paint, Side, Sides,
    Spring, View,
    canvas::{DropShadow, Point},
    entry, grid, icon, label, overlay, row,
    style::{Shadow, Style, Tier},
};

use super::{
    DOTS, FOLDER_DOTS_ABOVE, FOLDER_PADDING, FOLDER_TITLE, FOLDER_TITLE_BELOW, Grid, Message,
    PAGES_TOP, TILE_HEIGHT, Tile, Tiles, cell, drags::Board, float, folders::Folder,
};
use crate::apps;

const BUTTON_INSET: f32 = 12.0;
const TILE_RADIUS: f32 = 24.0;
const BUTTON_PADDING: f32 = 6.0;
const NAME_SPACING: f32 = 8.0;
/// On home a name has the width of its cell but for this much, before
/// the next one's, and is set smaller and not bold, as on phones.
const HOME_NAME_ROOM: f32 = 4.0;
const HOME_NAME_FONT: &str = "Adwaita Sans 9";
const ICON_MIDDLE: f32 = 63.0;
const ONTO: f32 = 1.08;
const MENU_GAP: f32 = 9.0;
const FOLDER_ICON_RADIUS: f32 = 26.0;
const PREVIEW_SIZE: f32 = 24.0;
const PREVIEW_SPACING: f32 = 4.0;
const PREVIEWED: usize = 9;
const SANDBOX_MARK: &str = "package-x-generic-symbolic";
const SANDBOX_MARK_SIZE: f32 = 20.0;
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const TITLE_FONT: &str = "Adwaita Sans Bold 15.4";
const TITLE_PADDING: Sides = Sides {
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
            let faded = overlay([self.tile_view(style, tile, Some(board))])
                .opacity(if shown { 1.0 } else { 0.0 })
                .animate(Spring::QUICK);
            let moving = overlay([faded])
                .align(Align::Start, Align::Start)
                .offset(x, y)
                .animate(Spring::SWIFT);
            let moving = match &self.landing {
                Some(landing) if landing.key == key && landing.board == board => {
                    let (from_x, from_y) = self.place_on_display(board, landing.at);
                    moving.arrives_from(from_x - x, from_y - y, landing.count)
                }
                _ => moving,
            };
            moving.key(key)
        }))
    }

    fn dotted(&self, tile: &Tile) -> bool {
        let notifications = &self.shell.notifications;
        let notified = |app: &gio_unix::DesktopAppInfo| {
            app.id()
                .is_some_and(|id| notifications.has_dot(id.as_str()))
        };
        match tile {
            Tile::App(app) => notified(app),
            Tile::Folder(folder) => folder.apps.iter().any(notified),
        }
    }

    pub(super) fn tile_view(
        &self,
        style: &Style,
        tile: &Tile,
        board: Option<Board>,
    ) -> View<Message> {
        let key = tile.key();
        let chosen = self.chosen.as_ref() == Some(&key) && self.in_use() == board;
        let onto = match board {
            Some(board) => self.carried.as_ref().is_some_and(|carried| {
                carried.board == board && carried.onto.as_ref() == Some(&key)
            }),
            None => self.onto_found.as_ref() == Some(&key),
        };
        // Carried, its place is left empty until it is let go of.
        let hidden = self
            .lifted
            .as_ref()
            .is_some_and(|lifted| lifted.key == key && lifted.board == board && !lifted.let_go);
        let menu_key = key.clone();
        let tiles = self.tiles;
        let dotted = board.is_some() && self.dotted(tile);
        let mut button = overlay([face(style, tile, tiles, self.name_look(style), dotted)
            .align(Align::Center, Align::Center)])
        .least(tiles.width() - BUTTON_INSET, tiles.height() - BUTTON_INSET)
        .radius(TILE_RADIUS)
        .icon_control(style, chosen || onto)
        .scale(if onto { ONTO } else { 1.0 })
        .animate(Spring::QUICK)
        // The arrows choose among the tiles, and the search keeps
        // the focus.
        .focusable(false)
        .on_press(Message::Pressed(key.clone()))
        .on_secondary_press(move |_, _| Message::TileMenu(menu_key.clone(), board, true))
        .on_finger_held(Message::TileMenu(key.clone(), board, false));
        if !key.is_empty() {
            let (icon_style, icon_tile, lifted) = (*style, tile.clone(), key.clone());
            button = button
                .carries(key.clone(), move |_| {
                    tile_icon(&icon_style, &icon_tile, tiles)
                })
                .on_drag(move |drag| match drag.phase {
                    DragPhase::Began | DragPhase::Moved => Message::Lifted(lifted.clone(), board),
                    DragPhase::Ended | DragPhase::Refused => Message::Ended,
                });
        }
        if let Some((menu, grabs)) = self.tile_menu(style, &key, board) {
            button = button
                .popover(Side::Bottom, menu)
                .popover_offset(0.0, MENU_GAP);
            if grabs {
                button = button.on_popover_dismissed(Message::MenuClosed);
            }
        }
        // An app carried onto one found makes a folder of the two.
        if board.is_none() && self.folders.is_some() && self.lifted.is_some() {
            let target = key.clone();
            button = button.on_carried(move |carry| {
                if carry.carried == Carried::Files {
                    return None;
                }
                Some(match carry.phase {
                    CarryPhase::Over => Message::OverFound(target.clone()),
                    CarryPhase::Left | CarryPhase::Dropped(Dropped::Files(_)) => {
                        Message::LeftFound(target.clone())
                    }
                    CarryPhase::Dropped(Dropped::Text(dropped)) => {
                        Message::DroppedOnFound(target.clone(), dropped)
                    }
                })
            });
        }
        overlay([button.align(Align::Center, Align::Center)])
            .least(tiles.width(), tiles.height())
            .opacity(if hidden { 0.0 } else { 1.0 })
    }

    pub(super) fn folder_title(&self, style: &Style) -> View<Message> {
        let shades = style.controls(style.glass);
        if let Some(text) = &self.renaming {
            let field = entry(text)
                .font(TITLE_FONT)
                .centred()
                .ringless()
                .autofocus()
                .on_input(Message::Renamed)
                .on_submit(Message::RenameEnded(true))
                .on_focus(Message::TitleFocused)
                .on_key(|keystroke| {
                    (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                        .then_some(Message::RenameEnded(false))
                });
            let field = overlay([field.margin(TITLE_PADDING)])
                .least(TITLE_FIELD_WIDTH, 0.0)
                .radius(TITLE_RADIUS)
                .fill(Paint::Current(shades.fill))
                .inset(style)
                .key("field");
            if !self.offers_keys() {
                return field;
            }
            // Kept from the focus, which stays in the field.
            let keys = overlay([
                icon("input-keyboard-symbolic", KEYS_ICON).align(Align::Center, Align::Center)
            ])
            .least(KEYS_WIDTH, 0.0)
            .expand(false, true)
            .radius(TITLE_RADIUS)
            .fill(Paint::Current(shades.fill))
            .pressed_fill(Paint::Current(shades.pressed))
            .inset(style);
            let keys = if self.keyboard.1 {
                keys.chosen(style, true)
            } else {
                keys
            };
            let keys = keys
                .focusable(false)
                .on_press(Message::Keys)
                .tooltip(gettext("On-Screen Keyboard"))
                .key("keys");
            return row([field, keys]).spacing(KEYS_SPACING);
        }
        let name = self
            .folder
            .as_ref()
            .map_or_else(String::new, |folder| folder.name.clone());
        // As wide as the field it is edited in.
        overlay([label(name)
            .font(TITLE_FONT)
            .align(Align::Center, Align::Center)
            .margin(TITLE_PADDING)])
        .least(TITLE_FIELD_WIDTH, 0.0)
        .radius(TITLE_RADIUS)
        .hovered_fill(Paint::Current(shades.fill))
        .on_press(Message::Rename(false))
        .on_finger_press(Message::Rename(true))
        .key("name")
    }

    fn offers_keys(&self) -> bool {
        let opens_by_itself = self.behaviour.as_ref().is_none_or(|behaviour| {
            !crate::motion::has_key(behaviour, "on-screen-keyboard-opens")
                || behaviour.boolean("on-screen-keyboard-opens")
        });
        self.renamed_by_finger && self.keyboard.0 && !opens_by_itself
    }

    fn name_look(&self, style: &Style) -> NameLook {
        let tiles = self.tiles;
        if self.home.is_some() {
            NameLook {
                widest: tiles.width() - HOME_NAME_ROOM,
                font: HOME_NAME_FONT,
                shadow: Some(super::home::NAME_SHADOW),
            }
        } else {
            NameLook {
                widest: tiles.width() - BUTTON_INSET - 2.0 * BUTTON_PADDING,
                font: HEADING_FONT,
                shadow: style.backdrop.text_shadow,
            }
        }
    }

    pub(super) fn pages_top(&self) -> f32 {
        if self.home.is_some() {
            self.bar_height()
        } else {
            PAGES_TOP
        }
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
                let area = height - self.pages_top() - self.field_room() - DOTS - room.below;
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
            Board::Pages => (x, self.pages_top() + y),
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

#[derive(Clone, Copy)]
struct NameLook {
    widest: f32,
    font: &'static str,
    shadow: Option<Shadow>,
}

fn face(style: &Style, tile: &Tile, tiles: Tiles, look: NameLook, dotted: bool) -> View<Message> {
    let mut name = label(tile.name())
        .font(look.font)
        .ellipsize()
        .at_most(look.widest)
        .align(Align::Center, Align::Start);
    if let Some(shadow) = look.shadow {
        name = name.drop_shadow(DropShadow {
            offset: Point {
                x: shadow.x,
                y: shadow.y,
            },
            blur: shadow.blur,
            color: shadow.color,
        });
    }
    let icon = apps::with_dot(style, tile_icon(style, tile, tiles), tiles.icon(), dotted);
    meridian_toolkit::column([icon.align(Align::Center, Align::Start), name]).spacing(NAME_SPACING)
}

fn tile_icon<M: 'static>(style: &Style, tile: &Tile, tiles: Tiles) -> View<M> {
    match tile {
        Tile::App(app) => marked(app, app_icon(app, tiles.icon())),
        Tile::Folder(folder) => folder_icon(style, folder, tiles),
    }
}

fn app_icon<M>(app: &gio_unix::DesktopAppInfo, size: f32) -> View<M> {
    gio::prelude::AppInfoExt::icon(app).map_or_else(
        || meridian_toolkit::icon("application-x-executable", size),
        |icon| apps::icon_view(&icon, size),
    )
}

fn marked<M: 'static>(app: &gio_unix::DesktopAppInfo, icon: View<M>) -> View<M> {
    if !apps::sandboxed(app) {
        return icon;
    }
    let shadow = |y: f32, blur: f32, alpha: f32| DropShadow {
        offset: Point { x: 0.0, y },
        blur,
        color: [0.0, 0.0, 0.0, alpha],
    };
    let mark = meridian_toolkit::icon(SANDBOX_MARK, SANDBOX_MARK_SIZE)
        .color(WHITE)
        .drop_shadow(shadow(1.0, 2.0, 0.7))
        .drop_shadow(shadow(0.0, 1.0, 0.5))
        .align(Align::End, Align::End);
    overlay([icon, mark])
}

fn folder_icon<M: 'static>(style: &Style, folder: &Folder, tiles: Tiles) -> View<M> {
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
            .map(|(at, app)| app_icon(app, preview).cell(at % 3, at / 3, 1, 1)),
    )
    .grid_spacing(spacing, spacing)
    .align(Align::Start, Align::Start)
    .margin(Sides {
        top: inset,
        left: inset,
        ..Sides::default()
    });
    overlay([previews])
        .least(tiles.icon(), tiles.icon())
        .radius(FOLDER_ICON_RADIUS * tiles.scale())
        .part(style, Tier::Bar)
}

impl Tiles {
    pub(super) fn icon_middle(self) -> f32 {
        ICON_MIDDLE + (self.height() - TILE_HEIGHT) / 2.0
    }
}
