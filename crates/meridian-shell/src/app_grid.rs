//! The pages of icons of home on a Mobile display (`home`): every app
//! installed, with the folders kept in the `app-folders` settings among
//! them, each in a cell of its own (`cells`). The arrow keys move a
//! highlight among the icons of an open folder, and Enter opens the one it
//! is on; a swipe turns the pages. A secondary click or a finger held on an
//! icon opens its menu, and one on nothing a menu to sort them by name
//! again. A tap on nothing, or Escape, closes an open folder, a card on a
//! surface of its own over the pages, whose glass blurs them.

mod cells;
mod drags;
mod folders;
mod home;
mod keys;
mod menus;
mod order;
mod tiles;

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use meridian_config::groups;
use meridian_desktop::DesktopEntry;
use meridian_toolkit::{
    Align, Anchor, Axis, Component, Context, Insets, KeyboardInteractivity, Keysym, Layer,
    LayerOptions, Output, Paint, Sender, Spring, Surface, Timer, View, Widget, WidgetInput,
    WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion, carousel, column, empty, layer,
    overlay, row,
    style::{Choices, Style, Tier},
};

use self::{
    drags::{Board, Carried, Lifted},
    folders::Folder,
    menus::Menu,
};
use crate::{
    Shell,
    apps::{self, AppChoice},
    bar, config,
    edge::Edge,
    search::{Searchable, remember_started},
};

pub use self::home::{Home, HomeCells};

/// A tile's place and icon before home is laid out.
const ICON_SIZE: f32 = 96.0;
const TILE_WIDTH: f32 = 168.0;
const TILE_HEIGHT: f32 = 152.0;
/// Kept clear beside the pages, at most and at least: a share of the
/// display's width.
const BESIDE_PAGES: f32 = 96.0;
const BESIDE_PAGES_LEAST: f32 = 16.0;
const BESIDE_PAGES_SHARE: f32 = 0.075;
const ROOM_ABOVE: f32 = 24.0;
const ROOM_BELOW: f32 = 20.0;
pub(crate) const DOTS: f32 = 20.0;
const DOTS_BELOW: f32 = 110.0;
const DOCK_GAP: f32 = 24.0;
const DOTS_BELOW_FREE: f32 = 24.0;
const FOLDER_COLUMNS: usize = 3;
const FOLDER_ROWS: usize = 3;
const FOLDER_RADIUS: f32 = 18.5;
const FOLDER_PADDING: Insets = Insets {
    top: 20.0,
    right: 24.0,
    bottom: 24.0,
    left: 24.0,
};
const FOLDER_TITLE: f32 = 30.0;
const FOLDER_TITLE_BELOW: f32 = 14.0;
const FOLDER_DOTS_ABOVE: f32 = 8.0;
const BEHIND: f32 = 0.97;
const BEHIND_SHOWS: f32 = 0.3;
const FOLDER_CLOSED: f32 = 0.86;
const FOLDER: &str = "folder:";

#[derive(Clone)]
enum Tile {
    App(DesktopEntry),
    Folder(Rc<Folder>),
}

impl Tile {
    fn key(&self) -> String {
        match self {
            Self::App(app) => app.id().to_owned(),
            Self::Folder(folder) => folder_key(&folder.id),
        }
    }

    fn name(&self) -> String {
        match self {
            Self::App(app) => app.name(),
            Self::Folder(folder) => folder.name.clone(),
        }
    }
}

/// Has `sender` told as apps are installed or removed, folders change,
/// the order kept changes, apps are pinned to the dock, or displays come,
/// go or change.
fn follow(sender: &Sender<Message>, shell: &Rc<Shell>) -> [config::Following; 3] {
    let told = sender.clone();
    shell
        .apps
        .connect_changed(move || told.send(Message::Stale));
    let told = sender.clone();
    shell
        .display
        .on_outputs(move |outputs| told.send(Message::Outputs(outputs.to_vec())));
    let told = sender.clone();
    shell
        .notifications
        .follow(move || told.send(Message::Notified));
    let told = sender.clone();
    let folders = folders::follow(move || told.send(Message::Stale));
    let kept = RefCell::new(config::get::<groups::Dock>());
    let told = sender.clone();
    let dock = config::follow::<groups::Dock>(move |dock| {
        let was = kept.replace(dock.clone());
        // Pinned, an app leaves the grid for the dock; unpinned, it comes
        // back.
        if was.favorite_apps != dock.favorite_apps {
            told.send(Message::Pinned);
        }
    });
    let told = sender.clone();
    let order = config::follow::<groups::AppGrid>(move |_| told.send(Message::Stale));
    [dock, order, folders]
}

fn follow_keyboard(sender: Sender<Message>) -> meridian_loop::Task {
    crate::session::follow_meridian(&["--state", "on-screen-keyboard"], move |event| {
        if event["event"] == "on-screen-keyboard" {
            sender.send(Message::Keyboard(
                event["available"] == true,
                event["shown"] == true,
            ));
        }
    })
}

/// What fingers taking a layer of the shell do to it, which Meridian
/// slides as they go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pull {
    /// Taken, open on the display named or opening there: shown at once,
    /// and hidden at once.
    Open(String),
    /// Let go open, it comes and goes as ever again.
    Kept,
    /// Let go shut.
    Shut,
}

impl Pull {
    /// What Meridian's word for it says.
    pub fn parse(word: &str) -> Option<Self> {
        match word.split_once(' ') {
            Some(("open", output)) => Some(Self::Open(output.to_owned())),
            None if word == "kept" => Some(Self::Kept),
            None if word == "shut" => Some(Self::Shut),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
enum Message {
    DockReaches(Edge, f32),
    Stale,
    Pinned,
    Notified,
    Outputs(Vec<Output>),
    Key(Keysym),
    Turned(usize),
    FolderTurned(usize),
    Pressed(String),
    Beside,
    FolderBeside,
    TileMenu(String, Board),
    PagesMenu(f32, f32),
    MenuClosed,
    Opened(String),
    AppChose(String, AppChoice),
    Details(String),
    Notice(crate::notice::Heard),
    TakeOut(String),
    SortByName,
    Rename(bool),
    Renamed(String),
    RenameEnded(bool),
    TitleFocused(bool),
    Keyboard(bool, bool),
    Keys,
    Lifted(String, Board),
    Ended,
    Over(Board, f32, f32),
    Left,
    Dropped(Board, f32, f32),
    EdgeTurn,
    HomeSettings,
    HomeMade(wayland_client::protocol::wl_surface::WlSurface),
    Windows,
    OpenHeld(String),
}

struct Grid {
    sender: Sender<Message>,
    shell: Rc<Shell>,
    outputs: Vec<Output>,
    output: Option<String>,
    open: bool,
    apps: Vec<(DesktopEntry, Searchable)>,
    /// Apps were installed or removed, or folders changed, since the pages
    /// were made.
    stale: bool,
    size: (usize, usize),
    tiles: Tiles,
    dock: Option<(Edge, f32)>,
    pages: Vec<Vec<Tile>>,
    cells: HashMap<String, usize>,
    shown_folders: Vec<Rc<Folder>>,
    page: usize,
    folder: Option<Rc<Folder>>,
    in_folder: Vec<Tile>,
    folder_room: (usize, usize),
    folder_page: usize,
    folder_shown: bool,
    chosen: Option<String>,
    menu: Option<Menu>,
    head_dragged: Option<f32>,
    lifted: Option<Lifted>,
    carried: Option<Carried>,
    turning: Option<(bool, Timer)>,
    opening: Option<(String, Timer)>,
    landing: Option<drags::Landing>,
    renaming: Option<String>,
    renamed_by_finger: bool,
    keyboard: (bool, bool),
    home: home::Kept,
}

impl Grid {
    fn new(sender: Sender<Message>, shell: &Rc<Shell>, home: home::Kept) -> Self {
        Self {
            sender,
            shell: Rc::clone(shell),
            outputs: shell.display.outputs(),
            output: None,
            open: false,
            apps: Vec::new(),
            stale: true,
            size: (0, 0),
            tiles: Tiles::FULL,
            dock: None,
            pages: Vec::new(),
            cells: HashMap::new(),
            shown_folders: Vec::new(),
            page: 0,
            folder: None,
            in_folder: Vec::new(),
            folder_room: (1, 1),
            folder_page: 0,
            folder_shown: false,
            chosen: None,
            menu: None,
            head_dragged: None,
            lifted: None,
            carried: None,
            turning: None,
            opening: None,
            landing: None,
            renaming: None,
            renamed_by_finger: false,
            keyboard: (false, false),
            home,
        }
    }

    fn lay_out(&mut self) {
        self.fit();
        self.page = 0;
        self.menu = None;
        self.chosen = None;
        self.folder_shown = false;
        self.renaming = None;
    }

    fn fit(&mut self) {
        let (size, tiles) = self.home_fitting();
        self.tiles = tiles;
        let cells = Some(HomeCells {
            columns: size.0,
            width: tiles.width,
            icon: tiles.icon,
        });
        if self.shell.home_cells.replace(cells) != cells
            && let Some(told) = &*self.home.laid_out.borrow()
        {
            told();
        }
        let resized = std::mem::replace(&mut self.size, size) != size;
        if std::mem::take(&mut self.stale) || resized {
            self.list_apps();
            self.make_pages();
            self.page = self.page.min(self.pages.len().saturating_sub(1));
        }
    }

    fn close(&mut self) {
        self.menu = None;
        if self.folder_shown {
            self.close_folder();
        }
    }

    fn keep_clear_of_dock(&mut self, edge: Edge, depth: f32) {
        self.dock = Some((edge, depth));
        self.fit();
    }

    fn apps_changed(&mut self) {
        self.list_apps();
        self.refresh();
    }

    fn pinned_changed(&mut self) {
        if self.open {
            self.refresh();
        } else {
            self.stale = true;
        }
    }

    fn outputs_changed(&mut self, outputs: Vec<Output>) {
        self.outputs = outputs;
        self.find_home();
        self.fit();
    }

    fn room(&self) -> Room {
        Room::of(self.dock)
    }

    fn display(&self) -> Option<&Output> {
        self.outputs
            .iter()
            .find(|output| Some(&output.name) == self.output.as_ref())
            .or_else(|| self.outputs.first())
    }

    fn display_size(&self) -> (f32, f32) {
        #[expect(
            clippy::cast_precision_loss,
            reason = "sizes of displays are well within f32"
        )]
        self.display().map_or((0.0, 0.0), |output| {
            (output.width as f32, output.height as f32)
        })
    }

    fn list_apps(&mut self) {
        let mut apps: Vec<(DesktopEntry, Searchable)> = apps::shown()
            .into_iter()
            .map(|app| {
                let searchable = Searchable::of(&app);
                (app, searchable)
            })
            .collect();
        apps.sort_by_cached_key(|(app, _)| app.name().to_lowercase());
        self.apps = apps;
    }

    /// The folders and the apps in none of them on pages of `room`, in the
    /// order kept: with none, the folders first, by name, then the apps. An
    /// app pinned to the dock is there instead, and a folder left with
    /// nothing to show goes.
    fn paged_tiles(&self, room: usize) -> Vec<Vec<Tile>> {
        let pinned = menus::pinned();
        let in_dock = |app: &DesktopEntry| pinned.iter().any(|kept| kept == app.id());
        let mut folders = folders::read(&self.apps);
        folders.sort_by_key(|folder| folder.name.to_lowercase());
        let in_folder = |app: &DesktopEntry| folders.iter().any(|folder| folder.apps.contains(app));
        let loose: Vec<Tile> = self
            .apps
            .iter()
            .filter(|(app, _)| !in_folder(app) && !in_dock(app))
            .map(|(app, _)| Tile::App(app.clone()))
            .collect();
        for folder in &mut folders {
            folder.hide(in_dock);
        }
        let by_name = folders
            .into_iter()
            .filter(|folder| !folder.apps.is_empty())
            .map(|folder| Tile::Folder(Rc::new(folder)))
            .chain(loose)
            .collect();
        order::paged(by_name, &Self::kept_order(), Tile::key, room)
    }

    fn make_pages(&mut self) {
        self.chosen = None;
        let (columns, rows) = self.size;
        let placed = cells::placed(
            self.paged_tiles(columns * rows).concat(),
            &cells::kept(),
            Tile::key,
            self.size,
        );
        self.cells = placed
            .iter()
            .flatten()
            .map(|(slot, tile)| (tile.key(), *slot))
            .collect();
        self.pages = placed
            .into_iter()
            .map(|page| page.into_iter().map(|(_, tile)| tile).collect())
            .collect();
        self.shown_folders = self
            .pages
            .iter()
            .flatten()
            .filter_map(|tile| match tile {
                Tile::Folder(folder) => Some(Rc::clone(folder)),
                Tile::App(_) => None,
            })
            .collect();
    }

    fn refresh(&mut self) {
        let folder_page = self.folder_page;
        self.make_pages();
        self.page = self.page.min(self.pages.len().saturating_sub(1));
        let Some(open) = self.folder.as_ref().map(|folder| folder.id.clone()) else {
            return;
        };
        let now = self
            .shown_folders
            .iter()
            .find(|folder| folder.id == open)
            .cloned();
        match now {
            Some(folder) if self.folder_shown => {
                self.show_folder(&folder, 0);
                self.folder_page = folder_page.min(self.folder_pages().saturating_sub(1));
            }
            Some(folder) => self.folder = Some(folder),
            None => {
                self.folder = None;
                if self.folder_shown {
                    self.close_folder();
                }
            }
        }
    }

    fn tile_by_key(&self, key: &str) -> Option<Tile> {
        self.pages
            .iter()
            .flatten()
            .chain(&self.in_folder)
            .find(|tile| tile.key() == key)
            .cloned()
    }

    fn pressed(&mut self, key: &str) {
        if self.menu.take().is_some() {
            return;
        }
        self.open_tile(key);
    }

    fn open_tile(&mut self, key: &str) {
        match self.tile_by_key(key) {
            Some(Tile::Folder(folder)) => self.open_folder(&folder, 0),
            Some(Tile::App(app)) => self.start(&app),
            None => {}
        }
    }

    fn start(&mut self, app: &DesktopEntry) {
        apps::bring_up(&self.shell, app);
        self.started(app);
    }

    fn started(&mut self, app: &DesktopEntry) {
        remember_started(app);
        self.close();
    }

    fn open_folder(&mut self, folder: &Rc<Folder>, more: usize) {
        self.show_folder(folder, more);
        self.folder_shown = true;
    }

    fn show_folder(&mut self, folder: &Rc<Folder>, more: usize) {
        self.folder = Some(Rc::clone(folder));
        self.renaming = None;
        self.chosen = None;
        self.folder_room = folder_size(folder.apps.len() + more);
        self.in_folder = folder.apps.iter().cloned().map(Tile::App).collect();
        self.folder_page = 0;
    }

    fn folder_pages(&self) -> usize {
        let (columns, rows) = self.folder_room;
        self.in_folder.len().div_ceil((columns * rows).max(1))
    }

    fn close_folder(&mut self) {
        // The arrows go back to the folder they went into.
        let folder = self.folder.as_ref().map(|folder| folder_key(&folder.id));
        self.chosen = self.chosen.take().and(folder);
        self.folder_shown = false;
        self.renaming = None;
        self.menu = None;
    }

    fn rename_folder(&mut self, name: &str) {
        let name = name.trim();
        let Some(folder) = self.folder.clone() else {
            return;
        };
        if name.is_empty() || name == folder.name {
            return;
        }
        folder.rename(name);
        self.refresh();
    }

    fn folder_described(&self) -> bool {
        self.folder_shown
            || self
                .lifted
                .as_ref()
                .is_some_and(|lifted| lifted.board == Board::Folder)
    }

    fn on_pages(&self) -> bool {
        !self.folder_shown
    }
}

impl Component for Grid {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::DockReaches(edge, depth) => self.keep_clear_of_dock(edge, depth),
            Message::Stale => self.apps_changed(),
            Message::Pinned => self.pinned_changed(),
            Message::Outputs(outputs) => self.outputs_changed(outputs),
            Message::HomeSettings => self.fit(),
            Message::HomeMade(surface) => self.home_made(surface),
            Message::Windows | Message::Notified => {}
            Message::Key(keysym) => self.key(keysym),
            Message::Turned(page) => {
                // Turned by the wheel or a swipe, the page has nothing
                // chosen on it.
                if std::mem::replace(&mut self.page, page) != page && self.on_pages() {
                    self.chosen = None;
                }
            }
            Message::FolderTurned(page) => {
                if std::mem::replace(&mut self.folder_page, page) != page && self.folder_shown {
                    self.chosen = None;
                }
            }
            Message::Pressed(key) => self.pressed(&key),
            Message::Beside => {
                if self.menu.take().is_none() {
                    self.close();
                }
            }
            Message::FolderBeside => {
                if self.menu.take().is_none() {
                    self.close_folder();
                }
            }
            Message::TileMenu(key, board) => self.open_menu(key, board),
            Message::PagesMenu(x, y) => self.offer_sorting(x, y),
            Message::MenuClosed => self.menu_closed(),
            Message::Notice(heard) => self.notice_heard(heard),
            Message::Opened(key) => {
                self.menu = None;
                self.open_tile(&key);
            }
            Message::AppChose(key, choice) => self.app_chose(&key, &choice),
            Message::TakeOut(key) => self.take_out(&key),
            Message::Details(key) => self.show_details(&key),
            Message::SortByName => self.sort_by_name(),
            Message::Rename(by_finger) => {
                if let Some(folder) = &self.folder {
                    self.renaming = Some(folder.name.clone());
                    self.renamed_by_finger = by_finger;
                }
            }
            Message::Keyboard(available, shown) => self.keyboard = (available, shown),
            Message::Keys => {
                let switch = if self.keyboard.1 { "off" } else { "on" };
                crate::session::tell_meridian(&format!("on-screen-keyboard {switch}"));
            }
            Message::Renamed(text) => {
                if self.renaming.is_some() {
                    self.renaming = Some(text);
                }
            }
            Message::RenameEnded(kept) => {
                if let Some(name) = self.renaming.take()
                    && kept
                {
                    self.rename_folder(&name);
                }
            }
            Message::TitleFocused(focused) => {
                if !focused && let Some(name) = self.renaming.take() {
                    self.rename_folder(&name);
                }
            }
            Message::Lifted(key, board) => self.lift(&key, board),
            Message::Ended => self.put_down(),
            Message::Over(board, x, y) => self.aim(board, x, y),
            Message::Left => {
                self.turn_at_edge(None);
                self.open_when_held(None);
            }
            Message::Dropped(board, x, y) => self.drop_at(board, x, y),
            Message::EdgeTurn => self.edge_turn(),
            Message::OpenHeld(key) => {
                self.opening = None;
                self.carry_into_folder(&key);
            }
        }
        self.tell_icon_places();
    }

    fn view(&self, cx: &Context) -> Vec<Surface<Message>> {
        self.home_view(cx.style())
    }
}

impl Grid {
    fn layer_options(&self, namespace: &str, held: bool) -> LayerOptions {
        LayerOptions {
            layer: Layer::Overlay,
            anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
            exclusive_zone: -1,
            keyboard: if held {
                KeyboardInteractivity::Exclusive
            } else {
                KeyboardInteractivity::None
            },
            output: self.output.clone(),
            namespace: namespace.to_owned(),
            passive: !held,
            ..LayerOptions::default()
        }
    }

    fn folder_surface(&self, style: &Style) -> Option<Surface<Message>> {
        if !self.folder_described() {
            return None;
        }
        // Kept for a drag begun on it, the card is gone from sight and lets
        // what is under it be carried over.
        let folder = layer(
            "home-folder",
            self.layer_options("home-folder", self.folder_shown),
            self.folder_root(style),
        );
        Some(folder.zooming(Spring::SWIFT, FOLDER_CLOSED))
    }

    fn pages_root(&self, style: &Style) -> View<Message> {
        let shown = self.pages_view(style).expand();
        // Kept in place while they do not show, so that the pages stay
        // where they are.
        let count = self.page_count(Board::Pages);
        let dots = dots(count, self.page)
            .opacity(if count < 2 { 0.0 } else { 1.0 })
            .margin(Insets {
                bottom: self.room().below,
                ..Insets::default()
            });
        let (scale, opacity) = if self.folder_shown {
            (BEHIND, BEHIND_SHOWS)
        } else {
            (1.0, 1.0)
        };
        // The bar is over it, and its icons stand on the wallpaper.
        let top = empty().min_size(0.0, crate::mobile::bar_height());
        let content = column![top, shown, dots]
            .foreground(Paint::Color(home::ON_WALLPAPER))
            .scale(scale)
            .opacity(opacity)
            .animate(Spring::SWIFT);
        let mut layers = vec![content.into()];
        layers.extend(self.pages_menu());
        let takes = self.carried.is_some();
        // The field keeps the focus, reading the keys first.
        overlay(layers)
            .on_key(keys::struck)
            .focusable(false)
            .on_press(Message::Beside)
            .on_secondary_press(Message::PagesMenu)
            .on_drop(move |carry| carried(takes, Board::Pages, &carry))
            .into()
    }

    fn pages_view(&self, style: &Style) -> View<Message> {
        let places = self.places(Board::Pages);
        let count = self.page_count(Board::Pages);
        carousel(
            Axis::Across,
            (0..count).map(|page| {
                let tiles = self.pages.get(page).map_or(&[][..], Vec::as_slice);
                self.page_view(style, Board::Pages, page, tiles, places.as_ref())
            }),
        )
        .page(self.page)
        .on_page_changed(Message::Turned)
        .into()
    }

    fn folder_root(&self, style: &Style) -> View<Message> {
        let (scale, opacity) = if self.folder_shown {
            (1.0, 1.0)
        } else {
            (FOLDER_CLOSED, 0.0)
        };
        let card = self
            .folder_card(style)
            .scale(scale)
            .opacity(opacity)
            .animate(Spring::SWIFT)
            .absorbs_presses()
            .align(Align::Center, Align::Center);
        let takes = self.carried.is_some();
        let renaming = self.renaming.is_some();
        overlay![card]
            .on_press(Message::FolderBeside)
            .on_drop(move |carry| carried(takes, Board::Folder, &carry))
            .on_key(move |keystroke| {
                if renaming {
                    None
                } else {
                    keys::struck(keystroke)
                }
            })
            .into()
    }

    fn folder_card(&self, style: &Style) -> View<Message> {
        let (columns, rows) = self.folder_room;
        let places = self.places(Board::Folder);
        let chunks: Vec<&[Tile]> = self.in_folder.chunks((columns * rows).max(1)).collect();
        let count = chunks.len();
        let folder_pages = carousel(
            Axis::Across,
            chunks.into_iter().enumerate().map(|(page, tiles)| {
                self.page_view(style, Board::Folder, page, tiles, places.as_ref())
            }),
        )
        .page(self.folder_page)
        .on_page_changed(Message::FolderTurned)
        .min_size(
            float(columns) * self.tiles.width(),
            float(rows) * self.tiles.height(),
        )
        .align(Align::Center, Align::Start);
        let mut parts: Vec<View<Message>> = vec![
            overlay![self.folder_title().align(Align::Center, Align::Center)]
                .min_size(0.0, FOLDER_TITLE)
                .margin(Insets {
                    bottom: FOLDER_TITLE_BELOW,
                    ..Insets::default()
                })
                .into(),
            folder_pages.into(),
        ];
        if count > 1 {
            parts.push(dots(count, self.folder_page).margin(Insets {
                top: FOLDER_DOTS_ABOVE,
                ..Insets::default()
            }));
        }
        overlay![column(parts).margin(FOLDER_PADDING)]
            .radius(FOLDER_RADIUS)
            .part(Tier::Card)
            .into()
    }
}

fn carried(takes: bool, board: Board, carry: &meridian_toolkit::DropEvent) -> Option<Message> {
    if !takes || carry.carried == meridian_toolkit::DragData::Files {
        return None;
    }
    Some(match carry.phase {
        meridian_toolkit::DropPhase::Over => Message::Over(board, carry.x, carry.y),
        meridian_toolkit::DropPhase::Left => Message::Left,
        meridian_toolkit::DropPhase::Dropped(_) => Message::Dropped(board, carry.x, carry.y),
    })
}

pub(crate) fn dots<M: 'static>(count: usize, shown: usize) -> View<M> {
    let length = bar::dots::long_length(count);
    row((0..count).map(|page| {
        let fill = Paint::Foreground(if page == shown { 1.0 } else { bar::dots::FAINT });
        bar::dots::dot(page == shown, length, fill).key(page)
    }))
    .min_size(0.0, DOTS)
    .align(Align::Center, Align::Start)
    .into()
}

fn folder_size(apps: usize) -> (usize, usize) {
    let columns = apps.clamp(1, FOLDER_COLUMNS);
    (columns, apps.div_ceil(columns).clamp(1, FOLDER_ROWS))
}

fn folder_key(id: &str) -> String {
    format!("{FOLDER}{id}")
}

fn beside_pages(width: f32) -> f32 {
    (width * BESIDE_PAGES_SHARE).clamp(BESIDE_PAGES_LEAST, BESIDE_PAGES)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Room {
    left: f32,
    right: f32,
    below: f32,
}

impl Room {
    fn of(dock: Option<(Edge, f32)>) -> Self {
        let (left, right, below) = match dock {
            Some((Edge::Left, depth)) => (depth, 0.0, DOTS_BELOW_FREE),
            Some((Edge::Right, depth)) => (0.0, depth, DOTS_BELOW_FREE),
            Some((_, depth)) => (0.0, 0.0, (depth + DOCK_GAP).max(DOTS_BELOW)),
            None => (0.0, 0.0, DOTS_BELOW),
        };
        Self { left, right, below }
    }
}

fn cell(slot: usize, columns: usize, tiles: Tiles) -> (f32, f32) {
    let columns = columns.max(1);
    (
        float(slot % columns) * tiles.width(),
        float(slot / columns) * tiles.height(),
    )
}

/// How large the places of a page are, and the icons in them: full size,
/// or smaller on a display where the fewest columns and rows do not fit at
/// full size. Names keep their font, so a tile loses height only with its
/// icon.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Tiles {
    width: f32,
    height: f32,
    icon: f32,
}

impl Tiles {
    const FULL: Self = Self {
        width: TILE_WIDTH,
        height: TILE_HEIGHT,
        icon: ICON_SIZE,
    };

    fn width(self) -> f32 {
        self.width
    }

    fn height(self) -> f32 {
        self.height
    }

    fn icon(self) -> f32 {
        self.icon
    }

    fn scale(self) -> f32 {
        self.icon / ICON_SIZE
    }
}

#[expect(clippy::cast_precision_loss, reason = "counts of tiles are small")]
fn float(count: usize) -> f32 {
    count as f32
}
