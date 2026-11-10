//! Show Apps: the installed apps as pages of icons over all of the
//! desktop, frosted, with the folders kept in `org.gnome.desktop.app-folders`
//! among them: those first, until the icons are dragged into an order of
//! the user's own. Typing searches all the apps. The arrow keys move a
//! highlight among the icons, turning the page at its edge, and Enter opens
//! the one it is on; the scroll wheel and a swipe turn the pages too. A
//! secondary click on an icon opens its menu, and one on nothing a menu to
//! sort them by name again. A click on nothing, or Escape, closes an open
//! folder and then the whole. An open folder is a card on a surface of its
//! own over the pages, whose glass blurs them.

mod drags;
mod folders;
mod keys;
mod menus;
mod order;
mod tiles;

use std::{cell::RefCell, rc::Rc, time::Duration};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Anchor, App, Axis, Component, KeyboardInteractivity, Keysym, Layer, LayerOptions,
    Output, Paint, Sender, Sides, Spring, Surface, Swipe, Timer, View, column, empty, entry, icon,
    layer, overlay, pages, row, stack,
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
    edge::Edge,
    search::{Searchable, remember_started},
    session,
};

const OVERLAY: &str = "apps";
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
const FEWEST_COLUMNS: f32 = 4.0;
const FEWEST_ROWS: f32 = 2.0;
const MOST_COLUMNS: f32 = 8.0;
const MOST_ROWS: f32 = 4.0;
const MOST_ROWS_SMALL: f32 = 6.0;
const MOBILE_COLUMNS: f32 = 4.0;
const ROWS_UNDER_DOCK: usize = 3;
const TWO_LINES_MORE: f32 = 12.0;
const SEARCH_ABOVE: f32 = 48.0;
const SEARCH_WIDTH: f32 = 280.0;
const SEARCH_HEIGHT: f32 = 36.0;
const SEARCH_BELOW: f32 = 24.0;
const SEARCH_SIDES: f32 = 12.0;
const SEARCH_SPACING: f32 = 6.0;
const SEARCH_SYMBOL: f32 = 16.0;
const SEARCH_SYMBOL_OPACITY: f32 = 0.7;
const PAGES_TOP: f32 = SEARCH_ABOVE + SEARCH_HEIGHT + SEARCH_BELOW;
pub(crate) const DOTS: f32 = 20.0;
const DOTS_BELOW: f32 = 110.0;
const DOCK_GAP: f32 = 24.0;
const DOTS_BELOW_FREE: f32 = 24.0;
const DOT: f32 = 6.0;
const DOT_SHOWN: f32 = 8.0;
const DOT_SPACING: f32 = 7.0;
const DOT_OPACITY: f32 = 0.3;
const DOT_SHOWN_OPACITY: f32 = 0.9;
const FOLDER_COLUMNS: usize = 3;
const FOLDER_ROWS: usize = 3;
const FOLDER_RADIUS: f32 = 28.0;
const FOLDER_PADDING: Sides = Sides {
    top: 20.0,
    right: 24.0,
    bottom: 24.0,
    left: 24.0,
};
const FOLDER_TITLE: f32 = 30.0;
const FOLDER_TITLE_BELOW: f32 = 14.0;
const FOLDER_DOTS_ABOVE: f32 = 8.0;
const ZOOMED: f32 = 1.06;
const BEHIND: f32 = 0.97;
const BEHIND_SHOWS: f32 = 0.3;
const FOLDER_CLOSED: f32 = 0.86;
const FOLDER: &str = "folder:";

type ShownListener = Box<dyn Fn(bool)>;

#[derive(Clone)]
enum Tile {
    App(gio_unix::DesktopAppInfo),
    Folder(Rc<Folder>),
}

impl Tile {
    fn key(&self) -> String {
        match self {
            Self::App(app) => gio::prelude::AppInfoExt::id(app)
                .map(|id| id.to_string())
                .unwrap_or_default(),
            Self::Folder(folder) => folder_key(&folder.id),
        }
    }

    fn name(&self) -> String {
        match self {
            Self::App(app) => gio::prelude::AppInfoExt::name(app).to_string(),
            Self::Folder(folder) => folder.name.clone(),
        }
    }
}

pub struct AppGrid {
    app: App<Grid>,
    shown_listener: Rc<RefCell<Option<ShownListener>>>,
    keyboard: glib::JoinHandle<()>,
}

impl Drop for AppGrid {
    fn drop(&mut self) {
        self.keyboard.abort();
    }
}

impl AppGrid {
    /// `settings` is `org.meridian.dock`, where the apps started last and
    /// the order of the icons are kept.
    pub fn new(shell: &Rc<Shell>, settings: Option<&gio::Settings>) -> Rc<Self> {
        let shown_listener = Rc::default();
        let folders = folders::settings();
        let app = App::new(&shell.display, |sender| {
            let mut grid = Grid {
                sender,
                shell: Rc::clone(shell),
                settings: settings.cloned(),
                folders: folders.clone(),
                shown_listener: Rc::clone(&shown_listener),
                outputs: shell.display.outputs(),
                output: None,
                open: false,
                vanishing: None,
                pulled: false,
                apps: Vec::new(),
                stale: true,
                size: (0, 0),
                tiles: Tiles::FULL,
                dock: None,
                under_dock: true,
                pages: Vec::new(),
                shown_folders: Vec::new(),
                page: 0,
                text: String::new(),
                found: Vec::new(),
                folder: None,
                in_folder: Vec::new(),
                folder_room: (1, 1),
                folder_page: 0,
                folder_shown: false,
                chosen: None,
                menu: None,
                lifted: None,
                carried: None,
                onto_found: None,
                turning: None,
                opening: None,
                landing: None,
                renaming: None,
                renamed_by_finger: false,
                keyboard: (false, false),
                behaviour: crate::room::behaviour(),
            };
            grid.lay_out();
            grid
        });
        let told = app.sender();
        let keyboard =
            crate::session::follow_meridian(&["--state", "on-screen-keyboard"], move |event| {
                if event["event"] == "on-screen-keyboard" {
                    told.send(Message::Keyboard(
                        event["available"] == true,
                        event["shown"] == true,
                    ));
                }
            });
        let grid = Rc::new(Self {
            app,
            shown_listener,
            keyboard,
        });
        grid.follow(shell, settings, folders.as_ref());
        grid
    }

    /// Lays the tiles out again as apps are installed or removed, folders
    /// change, their order kept changes, or apps are pinned to the dock.
    fn follow(
        &self,
        shell: &Rc<Shell>,
        settings: Option<&gio::Settings>,
        folders: Option<&gio::Settings>,
    ) {
        let sender = self.app.sender();
        shell
            .apps
            .connect_changed(move || sender.send(Message::Stale));
        let sender = self.app.sender();
        shell
            .display
            .on_outputs(move |outputs| sender.send(Message::Outputs(outputs.to_vec())));
        if let Some(folders) = folders {
            let sender = self.app.sender();
            folders.connect_changed(None, move |_, _| sender.send(Message::Stale));
        }
        if let Some(settings) = settings {
            let sender = self.app.sender();
            settings.connect_changed(Some(order::KEY), move |_, _| sender.send(Message::Stale));
            // Pinned, an app leaves the grid for the dock; unpinned, it
            // comes back.
            let sender = self.app.sender();
            settings.connect_changed(Some("favorite-apps"), move |_, _| {
                sender.send(Message::Pinned);
            });
        }
    }

    /// Runs `listener` as it opens, with whether the dock goes over it, and
    /// once it is gone, with false.
    pub fn connect_shown(&self, listener: impl Fn(bool) + 'static) {
        self.shown_listener.replace(Some(Box::new(listener)));
    }

    /// Opens it on the display named `output`, or closes it.
    pub fn toggle(&self, output: Option<String>) {
        self.app.sender().send(Message::Toggle(output));
    }

    pub fn close(&self) {
        self.app.sender().send(Message::Close);
    }

    /// Taken open or shut by fingers, as Meridian tells.
    pub fn pull(&self, pull: Pull) {
        self.app.sender().send(Message::Pull(pull));
    }

    /// Kept hidden on the display named, as the dock goes on it, to open
    /// there as it was made.
    pub fn go_on(&self, output: String) {
        self.app.sender().send(Message::GoOn(output));
    }

    /// Keeps its pages clear of the dock along `edge`, whose plate reaches
    /// `depth` in from it.
    pub fn keep_clear_of_dock(&self, edge: Edge, depth: f32) {
        self.app.sender().send(Message::DockReaches(edge, depth));
    }
}

/// What fingers taking the grid do to it, which Meridian fades and zooms
/// as they go.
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
    Toggle(Option<String>),
    Close,
    Pull(Pull),
    GoOn(String),
    DockReaches(Edge, f32),
    NotSlid(bool, Option<String>),
    Vanish,
    Gone,
    Stale,
    Pinned,
    Outputs(Vec<Output>),
    Typed(String),
    Key(Keysym),
    Turned(usize),
    FolderTurned(usize),
    Pressed(String),
    Beside,
    FolderBeside,
    TileMenu(String, Option<Board>, bool),
    PagesMenu(f32, f32),
    MenuClosed,
    Opened(String),
    AppChose(String, AppChoice),
    TakeOut(String),
    SortByName,
    Rename(bool),
    Renamed(String),
    RenameEnded(bool),
    TitleFocused(bool),
    Keyboard(bool, bool),
    Keys,
    Lifted(String, Option<Board>),
    Ended,
    Over(Board, f32, f32),
    Left,
    Dropped(Board, f32, f32),
    OverFound(String),
    LeftFound(String),
    DroppedOnFound(String, String),
    EdgeTurn,
    OpenHeld(String),
}

struct Grid {
    sender: Sender<Message>,
    shell: Rc<Shell>,
    settings: Option<gio::Settings>,
    folders: Option<gio::Settings>,
    shown_listener: Rc<RefCell<Option<ShownListener>>>,
    outputs: Vec<Output>,
    output: Option<String>,
    open: bool,
    vanishing: Option<Timer>,
    pulled: bool,
    apps: Vec<(gio_unix::DesktopAppInfo, Searchable)>,
    /// Apps were installed or removed, or folders changed, since the pages
    /// were made.
    stale: bool,
    size: (usize, usize),
    tiles: Tiles,
    dock: Option<(Edge, f32)>,
    under_dock: bool,
    pages: Vec<Vec<Tile>>,
    shown_folders: Vec<Rc<Folder>>,
    page: usize,
    text: String,
    found: Vec<Tile>,
    folder: Option<Rc<Folder>>,
    in_folder: Vec<Tile>,
    folder_room: (usize, usize),
    folder_page: usize,
    folder_shown: bool,
    chosen: Option<String>,
    menu: Option<Menu>,
    lifted: Option<Lifted>,
    carried: Option<Carried>,
    onto_found: Option<String>,
    turning: Option<(bool, Timer)>,
    opening: Option<(String, Timer)>,
    landing: Option<drags::Landing>,
    renaming: Option<String>,
    renamed_by_finger: bool,
    keyboard: (bool, bool),
    behaviour: Option<gio::Settings>,
}

impl Grid {
    fn toggle(&mut self, output: Option<String>) {
        if self.open && self.vanishing.is_none() {
            self.close();
        } else {
            self.open_on(output);
        }
    }

    fn open_on(&mut self, output: Option<String>) {
        if !self.pulled
            && let Some(mobile) = crate::mobile::display(&self.outputs)
            && output.as_ref().or(self.output.as_ref()) == Some(&mobile.name)
        {
            self.slide(true, Some(mobile.name.clone()));
            return;
        }
        self.show_on(output);
    }

    fn slide(&self, open: bool, output: Option<String>) {
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let mut words = vec!["slide", "app-grid", if open { "in" } else { "out" }];
            words.extend(output.as_deref());
            if let Err(error) = session::ask_meridian(&words).await {
                tracing::warn!("meridian did not slide the app grid: {error}");
                sender.send(Message::NotSlid(open, output));
            }
        });
    }

    fn not_slid(&mut self, open: bool, output: Option<String>) {
        if open {
            self.show_on(output);
        } else {
            self.pulled = false;
            self.close_now();
        }
    }

    fn show_on(&mut self, output: Option<String>) {
        self.vanishing = None;
        let sender = self.sender.clone();
        self.shell
            .overlays
            .opening(OVERLAY, move || sender.send(Message::Close));
        if output.is_some() {
            self.output = output;
        }
        self.lay_out();
        self.open = true;
        self.tell_shown(self.under_dock);
    }

    fn lay_out(&mut self) {
        self.under_dock = true;
        let (size, tiles) = if self.display().is_some() {
            let (width, height) = self.display_size();
            if self.mobile() {
                let (fit, under_dock) = fitting_mobile(width, height, Room::of(self.dock));
                self.under_dock = under_dock;
                fit
            } else {
                fitting(width, height, Room::of(self.dock))
            }
        } else {
            ((6, 4), Tiles::FULL)
        };
        self.tiles = tiles;
        let resized = std::mem::replace(&mut self.size, size) != size;
        if std::mem::take(&mut self.stale) || resized {
            self.list_apps();
            self.make_pages();
        }
        self.text.clear();
        self.found.clear();
        self.page = 0;
        self.menu = None;
        self.chosen = None;
        self.folder_shown = false;
        self.renaming = None;
    }

    fn close(&mut self) {
        if !self.open || self.vanishing.is_some() {
            return;
        }
        if !self.pulled && self.mobile() {
            self.pulled = true;
            self.slide(false, None);
            return;
        }
        self.close_now();
    }

    fn close_now(&mut self) {
        if !self.open || self.vanishing.is_some() {
            return;
        }
        self.shell.overlays.closed(OVERLAY);
        self.menu = None;
        if self.folder_described() {
            self.vanishing = Some(self.sender.after(Duration::ZERO, Message::Vanish));
        } else {
            self.vanish();
        }
    }

    fn vanish(&mut self) {
        self.vanishing = None;
        self.open = false;
        self.folder_shown = false;
    }

    fn pull(&mut self, pull: Pull) {
        match pull {
            Pull::Open(output) => {
                self.pulled = true;
                if !self.open || self.vanishing.is_some() {
                    self.open_on(Some(output));
                }
            }
            Pull::Kept => self.pulled = false,
            Pull::Shut if self.pulled => self.close(),
            Pull::Shut => {}
        }
    }

    fn gone(&mut self) {
        self.pulled = false;
        self.tell_shown(false);
        self.lay_out_hidden();
    }

    fn go_on(&mut self, output: String) {
        if !self.open {
            self.output = Some(output);
            self.lay_out_hidden();
        }
    }

    fn keep_clear_of_dock(&mut self, edge: Edge, depth: f32) {
        self.dock = Some((edge, depth));
        self.lay_out_hidden();
    }

    fn lay_out_hidden(&mut self) {
        if !self.open {
            self.lay_out();
        }
    }

    fn tell_shown(&self, shown: bool) {
        if let Some(listener) = &*self.shown_listener.borrow() {
            listener(shown);
        }
    }

    fn room(&self) -> Room {
        let room = Room::of(self.dock);
        if self.under_dock {
            room
        } else {
            Room {
                below: DOTS_BELOW_FREE,
                ..room
            }
        }
    }

    fn mobile(&self) -> bool {
        crate::mobile::display(&self.outputs)
            .is_some_and(|mobile| self.output.as_deref() == Some(mobile.name.as_str()))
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
        let mut apps: Vec<(gio_unix::DesktopAppInfo, Searchable)> = gio::AppInfo::all()
            .into_iter()
            .filter(gio::prelude::AppInfoExt::should_show)
            .filter_map(|app| app.downcast::<gio_unix::DesktopAppInfo>().ok())
            .filter_map(|app| Searchable::of(&app).map(|(_, searchable)| (app, searchable)))
            .collect();
        apps.sort_by_key(|(app, _)| gio::prelude::AppInfoExt::name(app).to_lowercase());
        self.apps = apps;
    }

    /// The folders and the apps in none of them, in the order kept: with
    /// none, the folders first, by name, then the apps. An app pinned to the
    /// dock is there instead, and a folder left with nothing to show goes.
    fn tiles(&self) -> Vec<Tile> {
        let pinned = self.pinned();
        let in_dock = |app: &gio_unix::DesktopAppInfo| {
            gio::prelude::AppInfoExt::id(app)
                .is_some_and(|id| pinned.iter().any(|kept| *kept == id))
        };
        let mut folders = self
            .folders
            .as_ref()
            .map(|settings| folders::read(settings, &self.apps))
            .unwrap_or_default();
        folders.sort_by_key(|folder| folder.name.to_lowercase());
        let in_folder =
            |app: &gio_unix::DesktopAppInfo| folders.iter().any(|folder| folder.apps.contains(app));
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
        order::arranged(by_name, &self.kept_order(), Tile::key)
    }

    fn make_pages(&mut self) {
        self.chosen = None;
        let (columns, rows) = self.size;
        let tiles = self.tiles();
        self.shown_folders = tiles
            .iter()
            .filter_map(|tile| match tile {
                Tile::Folder(folder) => Some(Rc::clone(folder)),
                Tile::App(_) => None,
            })
            .collect();
        self.pages = tiles
            .chunks((columns * rows).max(1))
            .map(<[Tile]>::to_vec)
            .collect();
    }

    fn refresh(&mut self) {
        let folder_page = self.folder_page;
        self.make_pages();
        self.page = self.page.min(self.pages.len().saturating_sub(1));
        let text = self.text.to_lowercase();
        if !text.trim().is_empty() {
            self.find(&text);
        }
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

    fn find(&mut self, text: &str) {
        self.chosen = None;
        if text.trim().is_empty() {
            self.found.clear();
            return;
        }
        let (columns, rows) = self.size;
        let mut found: Vec<(u8, &gio_unix::DesktopAppInfo)> = self
            .apps
            .iter()
            .filter_map(|(app, searchable)| Some((searchable.rank(text)?, app)))
            .collect();
        // Already by name, which the sort keeps among equals.
        found.sort_by_key(|(rank, _)| *rank);
        found.truncate(columns * rows);
        self.found = found
            .into_iter()
            .map(|(_, app)| Tile::App(app.clone()))
            .collect();
        // What Enter starts.
        self.chosen = self.found.first().map(Tile::key);
    }

    fn typed(&mut self, text: String) {
        self.text = text;
        self.menu = None;
        let text = self.text.to_lowercase();
        self.find(&text);
    }

    fn tile_by_key(&self, key: &str) -> Option<Tile> {
        self.pages
            .iter()
            .flatten()
            .chain(&self.in_folder)
            .chain(&self.found)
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

    fn start(&mut self, app: &gio_unix::DesktopAppInfo) {
        apps::launch(app, false);
        self.started(app);
    }

    fn started(&mut self, app: &gio_unix::DesktopAppInfo) {
        if let Some(settings) = &self.settings {
            remember_started(settings, app);
        }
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
                .is_some_and(|lifted| lifted.board == Some(Board::Folder))
    }

    fn on_pages(&self) -> bool {
        !self.folder_shown && self.text.is_empty()
    }
}

impl Component for Grid {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    #[expect(clippy::too_many_lines, reason = "one arm for each message")]
    fn update(&mut self, message: Message) {
        match message {
            Message::Toggle(output) => self.toggle(output),
            Message::Close => self.close(),
            Message::Pull(pull) => self.pull(pull),
            Message::GoOn(output) => self.go_on(output),
            Message::DockReaches(edge, depth) => self.keep_clear_of_dock(edge, depth),
            Message::NotSlid(open, output) => self.not_slid(open, output),
            Message::Vanish => self.vanish(),
            Message::Gone => self.gone(),
            Message::Stale => self.stale = true,
            Message::Pinned => {
                if self.open {
                    self.refresh();
                } else {
                    self.stale = true;
                }
            }
            Message::Outputs(outputs) => {
                self.outputs = outputs;
                self.lay_out_hidden();
            }
            Message::Typed(text) => self.typed(text),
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
            Message::TileMenu(key, board, grabs) => self.open_menu(key, board, grabs),
            Message::PagesMenu(x, y) => self.offer_sorting(x, y),
            Message::MenuClosed => self.menu = None,
            Message::Opened(key) => {
                self.menu = None;
                self.open_tile(&key);
            }
            Message::AppChose(key, choice) => self.app_chose(&key, &choice),
            Message::TakeOut(key) => self.take_out(&key),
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
            Message::OverFound(key) => self.onto_found = Some(key),
            Message::LeftFound(key) => {
                self.onto_found.take_if(|onto| *onto == key);
            }
            Message::DroppedOnFound(key, dropped) => self.dropped_on_found(&key, &dropped),
            Message::EdgeTurn => self.edge_turn(),
            Message::OpenHeld(key) => {
                self.opening = None;
                self.carry_into_folder(&key);
            }
        }
    }

    /// Kept hidden while closed, so that its icons are drawn before it
    /// opens and it is not made again each time.
    fn view(&self, style: &Style) -> Vec<Surface<Message>> {
        let options = |namespace: &str, held: bool| LayerOptions {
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
        };
        let pages = layer(
            "app-grid",
            options("app-grid", true),
            self.pages_root(style),
        );
        let pages = if self.pulled {
            pages
        } else {
            pages.zooming(Spring::SWIFT, ZOOMED)
        };
        let mut surfaces = vec![pages.hidden(!self.open).on_gone(Message::Gone)];
        if self.folder_described() {
            // Kept for a drag begun on it, the card is gone from sight and
            // lets what is under it be carried over.
            let folder = layer(
                "app-grid-folder",
                options("app-grid-folder", self.folder_shown),
                self.folder_root(style),
            );
            surfaces.push(if self.vanishing.is_some() {
                folder.fading(Spring::SWIFT)
            } else {
                folder.zooming(Spring::SWIFT, FOLDER_CLOSED)
            });
        }
        surfaces
    }
}

impl Grid {
    fn pages_root(&self, style: &Style) -> View<Message> {
        let found = !self.text.trim().is_empty();
        let shown = stack(
            found,
            [
                self.pages_view(style).key(false),
                self.found_view(style).key(true),
            ],
        )
        .crossfade(Spring::QUICK)
        .expand(true, true);
        // Kept in place while they do not show, so that the pages stay
        // where they are.
        let dots = dots(self.pages.len(), self.page)
            .opacity(if found || self.pages.len() < 2 {
                0.0
            } else {
                1.0
            })
            .margin(Sides {
                bottom: self.room().below,
                ..Sides::default()
            });
        let (scale, opacity) = if self.folder_shown {
            (BEHIND, BEHIND_SHOWS)
        } else {
            (1.0, 1.0)
        };
        let content = column([self.search(style), shown, dots])
            .foreground(style.card.foreground)
            .scale(scale)
            .opacity(opacity)
            .animate(Spring::SWIFT);
        let mut layers = vec![
            empty().expand(true, true).part(style, Tier::Backdrop),
            content,
        ];
        layers.extend(self.pages_menu(style));
        let takes = self.carried.is_some();
        // The field keeps the focus, reading the keys first.
        let root = overlay(layers)
            .on_key(keys::struck)
            .focusable(false)
            .on_press(Message::Beside)
            .on_secondary_press(Message::PagesMenu)
            .on_carried(move |carry| carried(takes, Board::Pages, &carry));
        if self.mobile() {
            root.shut_by(Swipe::Down)
        } else {
            root
        }
    }

    fn search(&self, style: &Style) -> View<Message> {
        let mut parts = vec![
            icon("system-search-symbolic", SEARCH_SYMBOL)
                .opacity(SEARCH_SYMBOL_OPACITY)
                .align(Align::Center, Align::Center),
            entry(&self.text)
                .placeholder(gettext("Search"))
                .ringless()
                .autofocus()
                .on_input(Message::Typed)
                .on_key(keys::struck)
                .expand(true, false)
                .align(Align::Fill, Align::Center),
        ];
        if !self.text.is_empty() {
            parts.push(
                icon("edit-clear-symbolic", SEARCH_SYMBOL)
                    .opacity(SEARCH_SYMBOL_OPACITY)
                    .align(Align::Center, Align::Center)
                    .on_press(Message::Typed(String::new())),
            );
        }
        let shades = style.controls(style.glass);
        overlay([row(parts).spacing(SEARCH_SPACING).margin(Sides {
            left: SEARCH_SIDES,
            right: SEARCH_SIDES,
            ..Sides::default()
        })])
        .least(SEARCH_WIDTH + 2.0 * SEARCH_SIDES, SEARCH_HEIGHT)
        .radius(SEARCH_HEIGHT / 2.0)
        .fill(Paint::Current(shades.hover))
        .inset(style)
        .holds_presses()
        .align(Align::Center, Align::Start)
        .margin(Sides {
            top: SEARCH_ABOVE,
            bottom: SEARCH_BELOW,
            ..Sides::default()
        })
    }

    fn pages_view(&self, style: &Style) -> View<Message> {
        let places = self.places(Board::Pages);
        pages(
            Axis::Across,
            self.pages.iter().enumerate().map(|(page, tiles)| {
                self.page_view(style, Board::Pages, page, tiles, places.as_ref())
            }),
        )
        .showing(self.page)
        .on_turned(Message::Turned)
    }

    fn found_view(&self, style: &Style) -> View<Message> {
        let (columns, _) = self.size;
        let corner = self.corner_in_page(Board::Pages);
        overlay(self.found.iter().enumerate().map(|(slot, tile)| {
            let (x, y) = cell(slot, columns, self.tiles);
            self.tile_view(style, tile, None)
                .align(Align::Start, Align::Start)
                .offset(corner.0 + x, corner.1 + y)
                .key(tile.key())
        }))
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
            .holds_presses()
            .align(Align::Center, Align::Center);
        let takes = self.carried.is_some();
        let renaming = self.renaming.is_some();
        overlay([card])
            .on_press(Message::FolderBeside)
            .on_carried(move |carry| carried(takes, Board::Folder, &carry))
            .on_key(move |keystroke| {
                if renaming {
                    None
                } else {
                    keys::struck(keystroke)
                }
            })
    }

    fn folder_card(&self, style: &Style) -> View<Message> {
        let (columns, rows) = self.folder_room;
        let places = self.places(Board::Folder);
        let chunks: Vec<&[Tile]> = self.in_folder.chunks((columns * rows).max(1)).collect();
        let count = chunks.len();
        let folder_pages = pages(
            Axis::Across,
            chunks.into_iter().enumerate().map(|(page, tiles)| {
                self.page_view(style, Board::Folder, page, tiles, places.as_ref())
            }),
        )
        .showing(self.folder_page)
        .on_turned(Message::FolderTurned)
        .least(
            float(columns) * self.tiles.width(),
            float(rows) * self.tiles.height(),
        )
        .align(Align::Center, Align::Start);
        let mut parts = vec![
            overlay([self.folder_title(style).align(Align::Center, Align::Center)])
                .least(0.0, FOLDER_TITLE)
                .margin(Sides {
                    bottom: FOLDER_TITLE_BELOW,
                    ..Sides::default()
                }),
            folder_pages,
        ];
        if count > 1 {
            parts.push(dots(count, self.folder_page).margin(Sides {
                top: FOLDER_DOTS_ABOVE,
                ..Sides::default()
            }));
        }
        overlay([column(parts).margin(FOLDER_PADDING)])
            .radius(FOLDER_RADIUS)
            .part(style, Tier::Card)
    }
}

fn carried(takes: bool, board: Board, carry: &meridian_toolkit::Carry) -> Option<Message> {
    if !takes || carry.carried == meridian_toolkit::Carried::Files {
        return None;
    }
    Some(match carry.phase {
        meridian_toolkit::CarryPhase::Over => Message::Over(board, carry.x, carry.y),
        meridian_toolkit::CarryPhase::Left => Message::Left,
        meridian_toolkit::CarryPhase::Dropped(_) => Message::Dropped(board, carry.x, carry.y),
    })
}

pub(crate) fn dots<M: 'static>(count: usize, shown: usize) -> View<M> {
    row((0..count).map(|page| {
        let (scale, opacity) = if page == shown {
            (DOT_SHOWN / DOT, DOT_SHOWN_OPACITY)
        } else {
            (1.0, DOT_OPACITY)
        };
        empty()
            .least(DOT, DOT)
            .radius(DOT / 2.0)
            .fill(Paint::Current(1.0))
            .scale(scale)
            .opacity(opacity)
            .animate(Spring::SMOOTH)
            .align(Align::Center, Align::Center)
            .key(page)
    }))
    .spacing(DOT_SPACING)
    .least(0.0, DOTS)
    .align(Align::Center, Align::Start)
}

fn folder_size(apps: usize) -> (usize, usize) {
    let columns = apps.clamp(1, FOLDER_COLUMNS);
    (columns, apps.div_ceil(columns).clamp(1, FOLDER_ROWS))
}

fn folder_key(id: &str) -> String {
    format!("{FOLDER}{id}")
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a few whole columns and rows, clamped"
)]
fn fitting(width: f32, height: f32, room: Room) -> ((usize, usize), Tiles) {
    let across = width - room.left - room.right - 2.0 * beside_pages(width);
    let down = height - PAGES_TOP - ROOM_ABOVE - DOTS - ROOM_BELOW - room.below;
    let by_columns = across / (FEWEST_COLUMNS * TILE_WIDTH);
    let by_rows = (down / FEWEST_ROWS - (TILE_HEIGHT - ICON_SIZE)) / ICON_SIZE;
    let tiles = Tiles {
        scale: by_columns.min(by_rows).clamp(Tiles::SMALLEST, 1.0),
        two_lines: false,
    };
    let most_rows = (MOST_ROWS / tiles.scale).floor().min(MOST_ROWS_SMALL);
    let columns = (across / tiles.width())
        .floor()
        .clamp(FEWEST_COLUMNS, MOST_COLUMNS);
    let rows = (down / tiles.height())
        .floor()
        .clamp(FEWEST_ROWS, most_rows);
    ((columns as usize, rows as usize), tiles)
}

fn fitting_mobile(width: f32, height: f32, room: Room) -> (((usize, usize), Tiles), bool) {
    let fit = fitting_mobile_in(width, height, room);
    let (_, rows) = fit.0;
    if rows >= ROWS_UNDER_DOCK || room.below <= DOTS_BELOW_FREE {
        return (fit, true);
    }
    let free = Room {
        below: DOTS_BELOW_FREE,
        ..room
    };
    (fitting_mobile_in(width, height, free), false)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a few whole rows, clamped"
)]
fn fitting_mobile_in(width: f32, height: f32, room: Room) -> ((usize, usize), Tiles) {
    let across = width - room.left - room.right - 2.0 * BESIDE_PAGES_LEAST;
    let down = height - PAGES_TOP - ROOM_ABOVE - DOTS - ROOM_BELOW - room.below;
    let below_icon = TILE_HEIGHT + TWO_LINES_MORE - ICON_SIZE;
    let by_rows = (down / FEWEST_ROWS - below_icon) / ICON_SIZE;
    // On its side the tiles keep the size they have upright, where the
    // rows let them, and as many columns as fit go across: a page holds
    // about as many apps either way.
    let by_columns = if width > height {
        fitting_mobile_in(height, width, Room::of(None)).1.scale
    } else {
        across / (MOBILE_COLUMNS * TILE_WIDTH)
    };
    let tiles = Tiles {
        scale: by_columns.min(by_rows).clamp(Tiles::SMALLEST, 1.0),
        two_lines: true,
    };
    let columns = (across / tiles.width()).floor().max(MOBILE_COLUMNS);
    let columns = if width > height {
        columns
    } else {
        MOBILE_COLUMNS
    };
    let rows = (down / tiles.height())
        .floor()
        .clamp(FEWEST_ROWS, MOST_ROWS_SMALL);
    ((columns as usize, rows as usize), tiles)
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

/// How large the places of a page are: full size, or smaller on a display
/// where the fewest columns and rows do not fit at full size. Names keep
/// their font, so a tile loses height only with its icon; on a Mobile
/// display they take two lines of a smaller one, so that apps of one
/// family are told apart.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Tiles {
    scale: f32,
    two_lines: bool,
}

impl Tiles {
    const FULL: Self = Self {
        scale: 1.0,
        two_lines: false,
    };
    /// The smallest, its icon half as large.
    const SMALLEST: f32 = 0.5;

    fn width(self) -> f32 {
        (TILE_WIDTH * self.scale).round()
    }

    fn height(self) -> f32 {
        let more = if self.two_lines { TWO_LINES_MORE } else { 0.0 };
        TILE_HEIGHT + more - ICON_SIZE + self.icon()
    }

    fn icon(self) -> f32 {
        (ICON_SIZE * self.scale).round()
    }
}

#[expect(clippy::cast_precision_loss, reason = "counts of tiles are small")]
fn float(count: usize) -> f32 {
    count as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits_across(width: f32, room: Room, columns: usize, tiles: Tiles) -> bool {
        float(columns) * tiles.width() <= width - room.left - room.right - 2.0 * beside_pages(width)
    }

    #[test]
    fn a_desktop_s_pages_keep_their_full_size_tiles() {
        assert_eq!(
            fitting(1280.0, 800.0, Room::of(None)),
            ((6, 3), Tiles::FULL)
        );
        let below = Room::of(Some((Edge::Bottom, 76.0)));
        assert_eq!(fitting(1280.0, 800.0, below), ((6, 3), Tiles::FULL));
    }

    #[test]
    fn an_upright_phone_s_pages_shrink_their_tiles_to_fit_four_across() {
        let room = Room::of(Some((Edge::Bottom, 76.0)));
        let ((columns, rows), tiles) = fitting(400.0, 869.0, room);
        assert_eq!(columns, 4);
        assert!(fits_across(400.0, room, columns, tiles), "{tiles:?}");
        assert!(rows > 4, "{rows} rows");
        let down = 869.0 - PAGES_TOP - ROOM_ABOVE - DOTS - ROOM_BELOW - room.below;
        assert!(float(rows) * tiles.height() <= down);
    }

    #[test]
    fn a_mobile_display_s_pages_take_four_columns_across_its_width() {
        let room = Room::of(Some((Edge::Bottom, 76.0)));
        let (((columns, rows), tiles), under_dock) = fitting_mobile(400.0, 869.0, room);
        assert!(under_dock);
        assert_eq!(columns, 4);
        assert!(tiles.two_lines);
        let across = 400.0 - 2.0 * BESIDE_PAGES_LEAST;
        assert!(
            (float(columns) * tiles.width() - across).abs() <= 2.0,
            "{tiles:?}"
        );
        let down = 869.0 - PAGES_TOP - ROOM_ABOVE - DOTS - ROOM_BELOW - room.below;
        assert!((4..=6).contains(&rows), "{rows} rows");
        assert!(float(rows) * tiles.height() <= down);
    }

    #[test]
    fn a_mobile_display_on_its_side_has_the_dock_give_way_to_its_pages() {
        let room = Room::of(Some((Edge::Bottom, 76.0)));
        let (((_, rows), tiles), under_dock) = fitting_mobile(869.0, 400.0, room);
        assert!(!under_dock);
        // The gaps above and under the pages may go, but nothing is cut.
        let pages = 400.0 - PAGES_TOP - DOTS - DOTS_BELOW_FREE;
        assert!(float(rows) * tiles.height() <= pages, "{rows} of {tiles:?}");
    }

    #[test]
    fn a_mobile_display_on_its_side_takes_as_many_columns_as_fit_at_its_upright_size() {
        let room = Room::of(Some((Edge::Bottom, 76.0)));
        let (((_, _), upright), _) = fitting_mobile(400.0, 869.0, room);
        let (((columns, _), tiles), _) = fitting_mobile(869.0, 400.0, room);
        // No larger than upright: smaller only where two rows need it.
        assert!(
            tiles.width() <= upright.width(),
            "{tiles:?} against {upright:?}"
        );
        let across = 869.0 - 2.0 * BESIDE_PAGES_LEAST;
        assert_eq!(columns, (across / tiles.width()).floor() as usize);
        assert!(columns > 4, "{columns} columns");
    }

    #[test]
    fn a_phone_on_its_side_keeps_its_pages_clear_of_a_dock_along_the_right() {
        let room = Room::of(Some((Edge::Right, 76.0)));
        assert!((room.right - 76.0).abs() < f32::EPSILON, "{room:?}");
        let ((columns, rows), tiles) = fitting(869.0, 400.0, room);
        assert!(
            fits_across(869.0, room, columns, tiles),
            "{columns} of {tiles:?}"
        );
        // The gaps above and under the pages may go, but nothing is cut.
        let pages = 400.0 - PAGES_TOP - DOTS - room.below;
        assert!(float(rows) * tiles.height() <= pages, "{rows} of {tiles:?}");
    }
}
