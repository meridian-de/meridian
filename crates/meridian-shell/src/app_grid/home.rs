//! Home on a Mobile display: every app's icon on pages over the wallpaper,
//! under the windows, in cells as many as the Mobile layout's Home Grid
//! says, clear of the bar and the dock. Each icon stays in the cell it was
//! put in, with empty cells between them (`cells`); the folders are Show
//! Apps', and an app in the Mobile display's dock is there instead. An
//! app's window goes back into its icon there as it closes. Its search
//! field is the dock's, under the dock's icons.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gio::prelude::*;
use meridian_toolkit::meridian::Pulls;
use meridian_toolkit::{
    Anchor, App, KeyboardInteractivity, Layer, LayerOptions, Pulled, Surface, Swipe, layer,
    style::{Shadow, Style},
};

use wayland_client::protocol::wl_surface::WlSurface;

use super::{
    DOTS, Grid, Message, ROOM_ABOVE, ROOM_BELOW, Room, Tile, Tiles, beside_pages, cell,
    cells::{self, Cell},
    drags::Board,
    float, folders, follow, follow_keyboard,
};
use crate::{
    Shell,
    edge::Edge,
    wayland::{Change, ListenerId, Rect},
};

pub(super) const ON_WALLPAPER: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
pub(super) const NAME_SHADOW: Shadow = Shadow {
    x: 0.0,
    y: 1.0,
    blur: 3.0,
    spread: 0.0,
    color: [0.0, 0.0, 0.0, 0.5],
};
const ICON_SHARE: f32 = 0.62;
const SMALLEST_ICON: f32 = 24.0;
const NAME_ROOM: f32 = 36.0;
/// How home's cells are laid out: how many across, how wide each is, and
/// how large an icon in one is. Search's rows of icons over home follow it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HomeCells {
    pub columns: usize,
    pub width: f32,
    pub icon: f32,
}

impl HomeCells {
    /// How far across the icons of a row reach, from the left of the
    /// first to the right of the last.
    pub fn reach(self) -> f32 {
        float(self.columns) * self.width - (self.width - self.icon)
    }
}

const GRID: &str = "home-grid";
const DEFAULT_GRID: (usize, usize) = (4, 6);
const ICONS: &str = "home-icon-size";
const SMALL_ICONS: f32 = 0.8;
const LARGE_ICONS: f32 = 1.2;

/// Told each time home's cells are laid out otherwise.
type LaidOut = Rc<RefCell<Option<Box<dyn Fn()>>>>;

pub(super) struct Kept {
    pub(super) mobile: Option<gio::Settings>,
    pub(super) laid_out: LaidOut,
    surface: Option<WlSurface>,
    sent: HashMap<u32, Rect>,
}

pub struct Home {
    app: App<Grid>,
    keyboard: glib::JoinHandle<()>,
    shell: Rc<Shell>,
    windows: ListenerId,
    laid_out: LaidOut,
}

impl Drop for Home {
    fn drop(&mut self) {
        self.keyboard.abort();
        self.shell.wayland.disconnect(self.windows);
    }
}

impl Home {
    /// `settings` is `org.meridian.dock`, where the order of the icons and
    /// the apps started last are kept, as for Show Apps.
    pub fn new(shell: &Rc<Shell>, settings: Option<&gio::Settings>) -> Rc<Self> {
        let folders = folders::settings();
        let mobile = crate::mobile::settings();
        let laid_out = LaidOut::default();
        let app = App::new(&shell.display, |sender| {
            let mut grid = Grid::new(sender, shell, settings, folders.as_ref(), Rc::default());
            grid.home = Some(Kept {
                mobile: mobile.clone(),
                laid_out: Rc::clone(&laid_out),
                surface: None,
                sent: HashMap::new(),
            });
            grid.find_home();
            grid.lay_out();
            grid
        });
        let keyboard = follow_keyboard(app.sender());
        follow(&app.sender(), shell, settings, folders.as_ref());
        if let Some(mobile) = &mobile {
            let told = app.sender();
            mobile.connect_changed(None, move |_, key| match key {
                "dock-apps" | cells::KEY => told.send(Message::Pinned),
                GRID | ICONS | crate::mobile::BAR_HEIGHT => {
                    told.send(Message::HomeSettings);
                }
                _ => {}
            });
        }
        let told = app.sender();
        let windows = shell.wayland.connect_changed(move |change| {
            if change == Change::Windows {
                told.send(Message::Windows);
            }
        });
        Rc::new(Self {
            app,
            keyboard,
            shell: Rc::clone(shell),
            windows,
            laid_out,
        })
    }

    /// Keeps its pages clear of the dock along `edge`, whose plate reaches
    /// `depth` in from it.
    pub fn keep_clear_of_dock(&self, edge: Edge, depth: f32) {
        self.app.sender().send(Message::DockReaches(edge, depth));
    }

    /// Has `listener` told each time its cells are laid out otherwise,
    /// which `Shell::home_cells` then tells of.
    pub fn connect_laid_out(&self, listener: impl Fn() + 'static) {
        self.laid_out.replace(Some(Box::new(listener)));
    }
}

impl Grid {
    pub(super) fn find_home(&mut self) {
        if self.home.is_none() {
            return;
        }
        self.output = crate::mobile::display(&self.outputs).map(|output| output.name.clone());
        self.open = self.output.is_some();
    }

    pub(super) fn home_fitting(&self) -> ((usize, usize), Tiles) {
        let (width, height) = self.display_size();
        let (columns, rows) = self.home_grid();
        home_fitting(
            width,
            height,
            self.bar_height(),
            Room::of(self.dock),
            (columns, rows),
            self.icon_scale(),
        )
    }

    fn icon_scale(&self) -> f32 {
        let size = self
            .mobile()
            .filter(|mobile| crate::motion::has_key(mobile, ICONS))
            .map(|mobile| mobile.string(ICONS));
        match size.as_deref() {
            Some("small") => SMALL_ICONS,
            Some("large") => LARGE_ICONS,
            _ => 1.0,
        }
    }

    pub(super) fn mobile(&self) -> Option<&gio::Settings> {
        self.home.as_ref()?.mobile.as_ref()
    }

    pub(super) fn kept_cells(&self) -> HashMap<String, Cell> {
        cells::kept(self.mobile())
    }

    pub(super) fn keep_cells(&self, placed: &HashMap<String, (usize, usize)>) {
        let columns = self.size.0.max(1);
        let kept = placed
            .iter()
            .map(|(key, &(page, slot))| {
                let cell = Cell {
                    page,
                    column: slot % columns,
                    row: slot / columns,
                };
                (key.clone(), cell)
            })
            .collect();
        cells::keep(self.mobile(), &kept);
    }

    pub(super) fn spread(&self) -> HashMap<String, (usize, usize)> {
        self.pages
            .iter()
            .enumerate()
            .flat_map(|(page, tiles)| {
                tiles.iter().enumerate().map(move |(index, tile)| {
                    let key = tile.key();
                    let slot = self.slot_of(&key, index);
                    (key, (page, slot))
                })
            })
            .collect()
    }

    fn home_grid(&self) -> (usize, usize) {
        self.mobile()
            .filter(|mobile| crate::motion::has_key(mobile, GRID))
            .and_then(|mobile| parse_grid(&mobile.string(GRID)))
            .unwrap_or(DEFAULT_GRID)
    }

    pub(super) fn bar_height(&self) -> f32 {
        crate::mobile::bar_height(self.mobile())
    }

    pub(super) fn home_made(&mut self, surface: WlSurface) {
        if let Some(kept) = &mut self.home {
            kept.surface = Some(surface);
            kept.sent.clear();
        }
    }

    pub(super) fn tell_icon_places(&mut self) {
        let Some(surface) = self.home.as_ref().and_then(|kept| kept.surface.clone()) else {
            return;
        };
        let wanted: Vec<(u32, Rect)> = if self.open {
            self.shell
                .wayland
                .windows()
                .into_iter()
                .filter_map(|window| Some((window.id, self.icon_place(&window.app_id)?)))
                .collect()
        } else {
            Vec::new()
        };
        let wayland = &self.shell.wayland;
        let Some(kept) = &mut self.home else {
            return;
        };
        for &(id, rect) in &wanted {
            if kept.sent.get(&id) != Some(&rect) {
                wayland.set_rectangle(id, &surface, rect);
                kept.sent.insert(id, rect);
            }
        }
        kept.sent.retain(|&id, _| {
            let kept = wanted.iter().any(|(shown, _)| *shown == id);
            if !kept {
                wayland.set_rectangle(id, &surface, Rect::default());
            }
            kept
        });
    }

    fn icon_place(&self, app_id: &str) -> Option<Rect> {
        let app = self.shell.apps.for_app_id(app_id)?;
        let id = gio::prelude::AppInfoExt::id(&app)?;
        let is_it = |listed: &gio_unix::DesktopAppInfo| {
            gio::prelude::AppInfoExt::id(listed).is_some_and(|listed| listed == id)
        };
        let (index, tile) = self
            .pages
            .get(self.page)?
            .iter()
            .enumerate()
            .find(|(_, tile)| match tile {
                Tile::App(listed) => is_it(listed),
                Tile::Folder(folder) => folder.apps.iter().any(is_it),
            })?;
        let slot = self.slot_of(&tile.key(), index);
        let tiles = self.tiles;
        let (left, top) = self.corner_of(Board::Pages);
        let (x, y) = cell(slot, self.size.0, tiles);
        let (middle_x, middle_y) = (
            left + x + tiles.width() / 2.0,
            top + y + tiles.icon_middle(),
        );
        let side = tiles.icon();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a place on a display, well within i32"
        )]
        Some(Rect {
            x: (middle_x - side / 2.0).round() as i32,
            y: (middle_y - side / 2.0).round() as i32,
            width: side.round() as i32,
            height: side.round() as i32,
        })
    }

    pub(super) fn home_view(&self, style: &Style) -> Vec<Surface<Message>> {
        if !self.open {
            return Vec::new();
        }
        let options = LayerOptions {
            layer: Layer::Bottom,
            anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
            exclusive_zone: -1,
            keyboard: KeyboardInteractivity::None,
            output: self.output.clone(),
            namespace: "home".to_owned(),
            ..LayerOptions::default()
        };
        // A finger up opens Search, and down the Control Center.
        let root = self
            .pages_root(style)
            .opens_by(Swipe::Up, Pulled::Search)
            .opens_by(Swipe::Down, Pulled::ControlCenter);
        let mut surfaces = vec![layer("home", options, root).on_made(Message::HomeMade)];
        surfaces.extend(self.folder_surface(style));
        surfaces
    }
}

fn parse_grid(grid: &str) -> Option<(usize, usize)> {
    let (columns, rows) = grid.split_once('x')?;
    let size = (columns.parse().ok()?, rows.parse().ok()?);
    (size.0 > 0 && size.1 > 0).then_some(size)
}

fn home_fitting(
    width: f32,
    height: f32,
    top: f32,
    room: Room,
    (columns, rows): (usize, usize),
    scale: f32,
) -> ((usize, usize), Tiles) {
    let across = width - room.left - room.right - 2.0 * beside_pages(width);
    let down = height - top - ROOM_ABOVE - DOTS - ROOM_BELOW - room.below;
    let cell = (
        (across / float(columns)).floor(),
        (down / float(rows)).floor(),
    );
    let icon = (cell.0 * ICON_SHARE * scale)
        .min(cell.1 - NAME_ROOM)
        .max(SMALLEST_ICON)
        .round();
    (
        (columns, rows),
        Tiles {
            width: cell.0,
            height: cell.1,
            icon,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_is_read_as_columns_by_rows() {
        assert_eq!(parse_grid("5x4"), Some((5, 4)));
        assert_eq!(parse_grid("0x4"), None);
        assert_eq!(parse_grid("four"), None);
    }

    #[test]
    fn an_upright_phone_s_cells_fill_it_and_its_icons_their_cells() {
        let room = Room::of(Some((Edge::Bottom, 76.0)));
        let (size, tiles) = home_fitting(400.0, 869.0, 40.0, room, (4, 6), 1.0);
        assert_eq!(size, (4, 6));
        let across = 400.0 - 2.0 * beside_pages(400.0);
        assert!(across - 4.0 * tiles.width() < 4.0, "{tiles:?}");
        let down = 869.0 - 40.0 - ROOM_ABOVE - DOTS - ROOM_BELOW - room.below;
        assert!(6.0 * tiles.height() <= down, "{tiles:?}");
        assert!((50.0..=64.0).contains(&tiles.icon()), "{tiles:?}");
    }

    #[test]
    fn more_columns_make_the_icons_smaller() {
        let room = Room::of(Some((Edge::Bottom, 76.0)));
        let (_, four) = home_fitting(400.0, 869.0, 40.0, room, (4, 6), 1.0);
        let (_, six) = home_fitting(400.0, 869.0, 40.0, room, (6, 6), 1.0);
        assert!(six.icon() < four.icon(), "{four:?} {six:?}");
    }

    #[test]
    fn icons_grow_by_their_size_but_leave_room_for_their_names() {
        let room = Room::of(Some((Edge::Bottom, 76.0)));
        let icon = |grid, scale| home_fitting(400.0, 869.0, 40.0, room, grid, scale).1;
        let (small, medium, large) = (
            icon((4, 6), SMALL_ICONS),
            icon((4, 6), 1.0),
            icon((4, 6), LARGE_ICONS),
        );
        assert!(small.icon() < medium.icon(), "{small:?} {medium:?}");
        assert!(medium.icon() < large.icon(), "{medium:?} {large:?}");
        // Short cells keep room for the name under a large icon.
        let short = icon((4, 9), LARGE_ICONS);
        assert!(short.icon() + NAME_ROOM <= short.height(), "{short:?}");
    }
}
