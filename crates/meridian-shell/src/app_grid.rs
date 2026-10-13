//! Show Apps: the installed apps as pages of icons over all of the
//! desktop, frosted, with the folders kept in `org.gnome.desktop.app-folders`
//! among them: those first, until the icons are dragged into an order of
//! the user's own. Typing searches all the apps. The arrow keys move a
//! highlight among the icons, turning the page at its edge, and Enter opens
//! the one it is on; the scroll wheel and a swipe turn the pages too. A
//! secondary click on an icon opens its menu, and one on nothing a menu to
//! sort them by name again. A click on nothing, or Escape, closes an open
//! folder and then the whole.
//!
//! In tablet mode it is the home screen instead: under the windows, there
//! for as long as tablet mode is, where the desktop's icons are otherwise,
//! its icons on the bare wallpaper.

mod drags;
mod folders;
mod keys;
mod menus;
mod order;
mod page;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use self::{
    drags::{Board, Carried},
    folders::Folder,
    page::TilePage,
};
use crate::{
    Shell, apps,
    motion::{self, Crossfade, Spring, Sprung, Unfold},
    overlays,
    search::{Searchable, remember_started},
    session,
    slide::{Pose, Slide},
};
use meridian_glass::{Corners, Tier};
use meridian_i18n::gettext;

const STYLE: &str = include_str!("app_grid/app_grid.css");
const OVERLAY: &str = "apps";
const ICON_SIZE: i32 = 96;
const PREVIEW_SIZE: i32 = 24;
const PREVIEWED: usize = 9;
const TILE_WIDTH: i32 = 168;
const TILE_HEIGHT: i32 = 152;
const TILE_RADIUS: i32 = 24;
const FOLDER_ICON_RADIUS: i32 = 26;
const MARGIN_X: i32 = 96;
const ROOM_ABOVE: i32 = 132;
const ROOM_BELOW: i32 = 150;
const FOLDER_COLUMNS: usize = 3;
const FOLDER_ROWS: usize = 3;
const FOLDER: &str = "folder:";
/// How the pages are drawn before they come: a little large.
const ZOOMED: Pose = Pose::scaled(1.06);
const BEHIND: Pose = Pose::scaled(0.97);
const BEHIND_SHOWS: f64 = 0.3;
/// How a folder's card is drawn before it opens: small.
const FOLDER_CLOSED: Pose = Pose::scaled(0.86);

type ShownListener = Box<dyn Fn(bool)>;

#[derive(Clone)]
enum Tile {
    App(gio_unix::DesktopAppInfo),
    Folder(Rc<Folder>),
}

#[derive(Clone)]
struct Placed {
    tile: Tile,
    button: gtk::Button,
}

pub struct AppGrid {
    shell: Rc<Shell>,
    settings: Option<gio::Settings>,
    window: gtk::Window,
    root: gtk::Overlay,
    search: gtk::SearchEntry,
    shown_part: Crossfade,
    carousel: adw::Carousel,
    dots: adw::CarouselIndicatorDots,
    found_page: gtk::Box,
    behind: Sprung,
    folder_window: gtk::Window,
    folder_layer: gtk::Box,
    folder_slide: Slide,
    folder_card: gtk::Box,
    folder_title: gtk::EditableLabel,
    folder_pages: adw::Carousel,
    folder_dots: adw::CarouselIndicatorDots,
    open_folder: RefCell<Option<Rc<Folder>>>,
    shown_folders: RefCell<Vec<Rc<Folder>>>,
    folder_shown: Rc<Cell<bool>>,
    unfold: Unfold,
    apps: RefCell<Vec<(gio_unix::DesktopAppInfo, Searchable)>>,
    pages: RefCell<Vec<Vec<Placed>>>,
    found: RefCell<Vec<Placed>>,
    in_folder: RefCell<Vec<Placed>>,
    folder_room: Cell<(usize, usize)>,
    page: Cell<usize>,
    folder_page: Cell<usize>,
    chosen: RefCell<Option<gtk::Button>>,
    menu_open: Cell<bool>,
    menu: RefCell<Option<gtk::Popover>>,
    held: Cell<bool>,
    long_pressed: Cell<bool>,
    carried: RefCell<Option<Carried>>,
    turning: RefCell<Option<(bool, glib::SourceId)>>,
    opening: RefCell<Option<(String, glib::SourceId)>>,
    /// Apps were installed or removed, or folders changed, since the pages
    /// were made.
    stale: Cell<bool>,
    size: Cell<(usize, usize)>,
    closing: Rc<Cell<bool>>,
    home: Cell<bool>,
    heard_home: RefCell<Option<glib::JoinHandle<()>>>,
    folders: Option<gio::Settings>,
    shown_listener: RefCell<Option<ShownListener>>,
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
}

impl AppGrid {
    pub fn new(
        shell: &Rc<Shell>,
        application: &adw::Application,
        settings: Option<&gio::Settings>,
    ) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let window = window_over_all(application, "app-grid");

        let backdrop = gtk::Box::builder()
            .hexpand(true)
            .vexpand(true)
            .css_classes(["app-grid-backdrop"])
            .build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text(gettext("Search"))
            .search_delay(0)
            .halign(gtk::Align::Center)
            .css_classes(["app-grid-search"])
            .build();
        let carousel = adw::Carousel::builder()
            .allow_scroll_wheel(true)
            .allow_mouse_drag(true)
            .vexpand(true)
            .build();
        let dots = adw::CarouselIndicatorDots::builder()
            .carousel(&carousel)
            .css_classes(["app-grid-dots"])
            .build();
        let found_page = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let shown_part = Crossfade::default();
        shown_part.set_vexpand(true);
        shown_part.add(&carousel);
        shown_part.add(&found_page);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["app-grid-content"])
            .build();
        content.append(&search);
        content.append(&shown_part);
        content.append(&dots);

        let (folder_layer, folder_slide, folder_card, folder_title, folder_pages, folder_dots) =
            folder_parts();
        let folder_window = window_over_all(application, "app-grid-folder");
        folder_window.set_child(Some(&folder_layer));

        let dimmed = Slide::new(&content);
        let zoomed = Slide::new(&dimmed);
        let root = gtk::Overlay::new();
        root.set_child(Some(&backdrop));
        root.add_overlay(&zoomed);
        window.set_child(Some(&root));
        let unfold = comes_and_goes(&root, &content, zoomed, folder_layer.clone());
        let behind = goes_behind(dimmed);

        let grid = Rc::new(Self {
            settings: settings.cloned(),
            unfold,
            window,
            root,
            search,
            shown_part,
            carousel,
            dots,
            found_page,
            behind,
            folder_window,
            folder_layer,
            folder_slide,
            folder_card,
            folder_title,
            folder_pages,
            folder_dots,
            folder_shown: Rc::default(),
            open_folder: RefCell::default(),
            shown_folders: RefCell::default(),
            apps: RefCell::default(),
            pages: RefCell::default(),
            found: RefCell::default(),
            in_folder: RefCell::default(),
            folder_room: Cell::new((1, 1)),
            page: Cell::new(0),
            folder_page: Cell::new(0),
            chosen: RefCell::default(),
            menu_open: Cell::new(false),
            menu: RefCell::default(),
            held: Cell::new(false),
            long_pressed: Cell::new(false),
            carried: RefCell::default(),
            turning: RefCell::default(),
            opening: RefCell::default(),
            stale: Cell::new(true),
            size: Cell::new((0, 0)),
            closing: Rc::default(),
            home: Cell::new(false),
            heard_home: RefCell::default(),
            folders: folders::settings(),
            shown_listener: RefCell::default(),
            shell: Rc::clone(shell),
        });
        grid.glaze(backdrop.upcast_ref());
        grid.connect(shell);
        grid.add_actions();
        grid.follow_tablet();
        grid
    }

    fn glaze(&self, backdrop: &gtk::Widget) {
        let glass = &self.shell.glass;
        glass.make(backdrop, Corners::Radius(0), Tier::Backdrop);
        glass.make(&self.search, Corners::Pill, Tier::Inset);
        glass.make(&self.folder_card, Corners::Radius(28), Tier::Card);
        glass.make_while(&self.folder_title, Corners::Radius(10), |title| {
            title.has_css_class("editing")
        });
    }

    fn connect(self: &Rc<Self>, shell: &Rc<Shell>) {
        let weak = Rc::downgrade(self);
        shell.apps.connect_changed(move || {
            if let Some(grid) = weak.upgrade() {
                grid.stale.set(true);
            }
        });
        if let Some(folders) = &self.folders {
            let weak = Rc::downgrade(self);
            folders.connect_changed(None, move |_, _| {
                if let Some(grid) = weak.upgrade() {
                    grid.stale.set(true);
                }
            });
        }
        self.follow_dock_settings();
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |search| {
            if let Some(grid) = weak.upgrade() {
                grid.find(&search.text().to_lowercase());
            }
        });

        // Turned by the wheel or a swipe, the page has nothing chosen on it.
        let weak = Rc::downgrade(self);
        self.carousel.connect_page_changed(move |_, page| {
            if let Some(grid) = weak.upgrade()
                && grid.page.replace(page as usize) != page as usize
                && grid.on_pages()
            {
                grid.choose(None);
            }
        });
        let weak = Rc::downgrade(self);
        self.folder_pages.connect_page_changed(move |_, page| {
            if let Some(grid) = weak.upgrade()
                && grid.folder_page.replace(page as usize) != page as usize
                && grid.folder_shown.get()
            {
                grid.choose(None);
            }
        });
        let weak = Rc::downgrade(self);
        self.folder_title.connect_editing_notify(move |title| {
            if let Some(grid) = weak.upgrade()
                && !title.is_editing()
            {
                grid.rename_folder();
            }
        });
        self.takes_carried();
        if self.folders.is_some() {
            self.takes_carried_in_folder();
        }

        for window in [&self.window, &self.folder_window] {
            let keys = gtk::EventControllerKey::new();
            keys.set_propagation_phase(gtk::PropagationPhase::Capture);
            let weak = Rc::downgrade(self);
            keys.connect_key_pressed(move |_, key, _, _| {
                let Some(grid) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                grid.key(key)
            });
            window.add_controller(keys);
        }

        self.takes_clicks_beside();
    }

    fn takes_clicks_beside(self: &Rc<Self>) {
        let clicks = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(self);
        clicks.connect_released(move |clicks, _, x, y| {
            let Some(grid) = weak.upgrade() else {
                return;
            };
            if grid.menu_open.get() {
                grid.close_menu();
                return;
            }
            let Some(picked) = grid.root.pick(x, y, gtk::PickFlags::DEFAULT) else {
                return;
            };
            let on =
                |kind: glib::Type| picked.is::<gtk::Button>() || picked.ancestor(kind).is_some();
            if on(gtk::Button::static_type()) || on(gtk::SearchEntry::static_type()) {
                return;
            }
            if clicks.current_button() == gdk::BUTTON_SECONDARY && grid.on_pages() {
                grid.offer_sorting(x, y);
                return;
            }
            grid.close();
        });
        self.root.add_controller(clicks);

        let clicks = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(self);
        clicks.connect_released(move |_, _, x, y| {
            let Some(grid) = weak.upgrade() else {
                return;
            };
            if grid.menu_open.get() {
                grid.close_menu();
            } else if let Some(picked) = grid.folder_layer.pick(x, y, gtk::PickFlags::DEFAULT)
                && picked != grid.folder_card
                && !picked.is_ancestor(&grid.folder_card)
            {
                grid.close_folder();
            }
        });
        self.folder_layer.add_controller(clicks);
    }

    /// Lays the tiles out again as their order kept, or the apps pinned to
    /// the dock, change.
    fn follow_dock_settings(self: &Rc<Self>) {
        let Some(settings) = &self.settings else {
            return;
        };
        let weak = Rc::downgrade(self);
        settings.connect_changed(Some(order::KEY), move |_, _| {
            if let Some(grid) = weak.upgrade() {
                grid.stale.set(true);
            }
        });
        // Pinned, an app leaves the grid for the dock; unpinned, it
        // comes back. Pinned from its tile's menu, once the menu has
        // let go of the tile.
        let weak = Rc::downgrade(self);
        settings.connect_changed(Some("favorite-apps"), move |_, _| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(grid) = weak.upgrade() {
                    if grid.shown() {
                        grid.refresh();
                    } else {
                        grid.stale.set(true);
                    }
                }
            });
        });
    }

    /// Whether it is open over everything: the home screen does not count.
    pub fn shown(&self) -> bool {
        self.window.is_visible() && !self.closing.get() && !self.home.get()
    }

    /// Runs `listener` as it opens, with true, and as it closes.
    pub fn connect_shown(&self, listener: impl Fn(bool) + 'static) {
        self.shown_listener.replace(Some(Box::new(listener)));
    }

    fn tell_shown(&self, shown: bool) {
        if let Some(listener) = &*self.shown_listener.borrow() {
            listener(shown);
        }
    }

    /// Opens it or closes it; as the home screen, goes home.
    pub fn toggle(self: &Rc<Self>, monitor: Option<&gdk::Monitor>) {
        if self.home.get() {
            glib::spawn_future_local(async {
                if let Err(error) = session::ask_meridian(&["action", "home"]).await {
                    tracing::warn!("meridian was not asked to go home: {error}");
                }
            });
        } else if self.shown() {
            self.close();
        } else {
            self.open(monitor);
        }
    }

    fn open(self: &Rc<Self>, monitor: Option<&gdk::Monitor>) {
        self.unfold.stop();
        self.closing.set(false);
        let weak = Rc::downgrade(self);
        self.shell.overlays.opening(OVERLAY, move || {
            if let Some(grid) = weak.upgrade() {
                grid.close();
            }
        });
        self.lay_out(monitor);
        self.window.present();
        overlays::hold(&self.window);
        self.search.grab_focus();
        self.unfold.to(true, || ());
        self.tell_shown(true);
    }

    fn lay_out(self: &Rc<Self>, monitor: Option<&gdk::Monitor>) {
        let size = monitor.map_or((6, 4), |monitor| {
            let area = monitor.geometry();
            fitting(area.width(), area.height())
        });
        let resized = self.size.replace(size) != size;
        if self.stale.replace(false) || resized {
            self.list_apps();
            self.make_pages();
        }
        self.window.set_monitor(monitor);
        self.folder_window.set_monitor(monitor);
        self.search.set_text("");
        // Pages turn as the workspaces do, at the speed set now.
        for pages in [&self.carousel, &self.folder_pages] {
            pages.set_scroll_params(&motion::spring_params(Spring::SMOOTH));
        }
        self.shown_part.set_shown(&self.carousel);
        self.show_page(0, false);
        self.close_folder_now();
    }

    /// Closes it; the home screen closes its open folder, or ends the
    /// search, instead.
    pub fn close(self: &Rc<Self>) {
        if self.home.get() {
            if self.folder_shown.get() {
                self.close_folder();
            } else {
                self.search.set_text("");
            }
            return;
        }
        if !self.shown() {
            return;
        }
        self.shell.overlays.closed(OVERLAY);
        overlays::let_through(&self.window);
        overlays::let_through(&self.folder_window);
        self.closing.set(true);
        let weak = Rc::downgrade(self);
        // Told once gone, so that what goes back under it meanwhile, as the
        // dock does, is not covered as it fades.
        self.unfold.to(false, move || {
            if let Some(grid) = weak.upgrade() {
                grid.closing.set(false);
                grid.window.set_visible(false);
                grid.folder_window.set_visible(false);
                grid.tell_shown(false);
            }
        });
    }

    fn follow_tablet(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.shell.tablet.follow(move |on| {
            if let Some(grid) = weak.upgrade() {
                grid.be_home(on);
            }
        });
        // Gone home to, the home screen is back at its start.
        let weak = Rc::downgrade(self);
        let heard = session::follow_meridian(&["home"], move |event| {
            if event["event"] == "home"
                && let Some(grid) = weak.upgrade()
                && grid.home.get()
            {
                grid.search.set_text("");
                if grid.folder_shown.get() {
                    grid.close_folder();
                }
                grid.show_page(0, true);
            }
        });
        self.heard_home.replace(Some(heard));
        if self.shell.tablet.on() {
            self.be_home(true);
        }
        // The home screen's pages are laid out again as its display turns,
        // and it moves as displays come and go.
        let Some(display) = gdk::Display::default() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let follow = move |monitor: &gdk::Monitor| {
            let weak = weak.clone();
            monitor.connect_geometry_notify(move |monitor| {
                if let Some(grid) = weak.upgrade()
                    && grid.home.get()
                    && home_monitor().as_ref() == Some(monitor)
                {
                    grid.lay_out(Some(monitor));
                }
            });
        };
        let monitors = display.monitors();
        monitors
            .iter::<gdk::Monitor>()
            .flatten()
            .for_each(|monitor| follow(&monitor));
        let weak = Rc::downgrade(self);
        monitors.connect_items_changed(move |monitors, at, _, added| {
            (at..at + added)
                .filter_map(|index| monitors.item(index).and_downcast::<gdk::Monitor>())
                .for_each(|monitor| follow(&monitor));
            if let Some(grid) = weak.upgrade()
                && grid.home.get()
            {
                grid.lay_out(home_monitor().as_ref());
            }
        });
    }

    fn be_home(self: &Rc<Self>, home: bool) {
        if self.home.get() == home {
            return;
        }
        if self.shown() {
            self.shell.overlays.closed(OVERLAY);
            self.tell_shown(false);
        }
        self.home.set(home);
        self.closing.set(false);
        self.bare(home);
        let (layer, keys) = if home {
            (Layer::Bottom, KeyboardMode::OnDemand)
        } else {
            (Layer::Overlay, KeyboardMode::Exclusive)
        };
        for window in [&self.window, &self.folder_window] {
            window.set_layer(layer);
            window.set_keyboard_mode(keys);
        }
        if !home {
            self.unfold.stop();
            self.unfold.set(false);
            self.window.set_visible(false);
            self.folder_window.set_visible(false);
            return;
        }
        self.lay_out(home_monitor().as_ref());
        self.window.present();
        if let Some(surface) = self.window.surface() {
            surface.set_input_region(None);
        }
        self.unfold.to(true, || ());
    }

    fn bare(&self, bare: bool) {
        let Some(backdrop) = self.root.child() else {
            return;
        };
        if bare {
            self.shell.glass.unmake(&backdrop);
        } else {
            self.shell
                .glass
                .make(&backdrop, Corners::Radius(0), Tier::Backdrop);
        }
        backdrop.set_opacity(if bare { 0.0 } else { 1.0 });
    }

    fn list_apps(&self) {
        let mut apps: Vec<(gio_unix::DesktopAppInfo, Searchable)> = gio::AppInfo::all()
            .into_iter()
            .filter(gio::prelude::AppInfoExt::should_show)
            .filter_map(|app| app.downcast::<gio_unix::DesktopAppInfo>().ok())
            .filter_map(|app| Searchable::of(&app).map(|(_, searchable)| (app, searchable)))
            .collect();
        apps.sort_by_key(|(app, _)| gio::prelude::AppInfoExt::name(app).to_lowercase());
        self.apps.replace(apps);
    }

    /// The folders and the apps in none of them, in the order kept: with
    /// none, the folders first, by name, then the apps. An app pinned to the
    /// dock is there instead, and a folder left with nothing to show goes.
    fn tiles(&self) -> Vec<Tile> {
        let apps = self.apps.borrow();
        let pinned = self.pinned();
        let in_dock = |app: &gio_unix::DesktopAppInfo| {
            gio::prelude::AppInfoExt::id(app)
                .is_some_and(|id| pinned.iter().any(|kept| *kept == id))
        };
        let mut folders = self
            .folders
            .as_ref()
            .map(|settings| folders::read(settings, &apps))
            .unwrap_or_default();
        folders.sort_by_key(|folder| folder.name.to_lowercase());
        let in_folder =
            |app: &gio_unix::DesktopAppInfo| folders.iter().any(|folder| folder.apps.contains(app));
        let loose: Vec<Tile> = apps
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

    fn make_pages(self: &Rc<Self>) {
        self.choose(None);
        while self.carousel.n_pages() > 0 {
            self.carousel.remove(&self.carousel.nth_page(0));
        }
        let (columns, rows) = self.size.get();
        let tiles = self.tiles();
        self.shown_folders.replace(
            tiles
                .iter()
                .filter_map(|tile| match tile {
                    Tile::Folder(folder) => Some(Rc::clone(folder)),
                    Tile::App(_) => None,
                })
                .collect(),
        );
        let mut pages = Vec::new();
        for chunk in tiles.chunks(columns * rows) {
            // As wide as the display, so that the next one is out of sight.
            let page = TilePage::new(columns, rows);
            page.set_hexpand(true);
            let placed: Vec<Placed> = chunk
                .iter()
                .enumerate()
                .map(|(index, tile)| {
                    let button = self.movable_tile(tile, true);
                    page.add(&button, index);
                    Placed {
                        tile: tile.clone(),
                        button,
                    }
                })
                .collect();
            pages.push(placed);
            self.carousel.append(&page);
        }
        self.pages.replace(pages);
        self.show_dots(true);
    }

    /// Shows the dots under the pages, while there is more than one page, or
    /// leaves them out; kept in place either way, so that the pages stay
    /// where they are.
    fn show_dots(&self, shown: bool) {
        let shown = shown && self.carousel.n_pages() > 1;
        self.dots.set_opacity(if shown { 1.0 } else { 0.0 });
    }

    fn tile(self: &Rc<Self>, tile: &Tile) -> gtk::Button {
        let (icon, name): (gtk::Widget, String) = match tile {
            Tile::App(app) => (apps::marked(app, &app_icon(app)), app_name(app)),
            Tile::Folder(folder) => {
                let icon = folder_icon(folder);
                let glass = Rc::clone(&self.shell.glass);
                icon.connect_map(move |icon| {
                    glass.make(icon, Corners::Radius(FOLDER_ICON_RADIUS), Tier::Bar);
                });
                (icon.upcast(), folder.name.clone())
            }
        };
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .valign(gtk::Align::Center)
            .build();
        content.append(&icon);
        content.append(
            &gtk::Label::builder()
                .label(&name)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(14)
                .build(),
        );
        let button = gtk::Button::builder()
            .child(&content)
            .focusable(false)
            .width_request(TILE_WIDTH - 12)
            .height_request(TILE_HEIGHT - 12)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .css_classes(["app-grid-tile", "sinks"])
            .build();
        self.shell
            .glass
            .make_while(&button, Corners::Radius(TILE_RADIUS), |tile| {
                tile.has_css_class("chosen") || meridian_glass::lit(tile)
            });
        let weak = Rc::downgrade(self);
        match tile {
            Tile::App(app) => {
                let app = app.clone();
                button.connect_clicked(move |_| {
                    if let Some(grid) = weak.upgrade()
                        && grid.tile_clicked()
                    {
                        grid.start(&app);
                    }
                });
            }
            Tile::Folder(folder) => {
                let folder = Rc::clone(folder);
                button.connect_clicked(move |_| {
                    if let Some(grid) = weak.upgrade()
                        && grid.tile_clicked()
                    {
                        grid.open_folder(&folder, 0);
                    }
                });
            }
        }
        button
    }

    fn open_folder(self: &Rc<Self>, folder: &Rc<Folder>, more: usize) {
        self.show_folder(folder, more);
        self.folder_shown.set(true);
        self.folder_window.present();
        overlays::hold(&self.folder_window);
        self.behind.to(1.0, Spring::SWIFT, || ());
        self.folder_slide
            .show(true, FOLDER_CLOSED, Spring::SWIFT, || ());
    }

    fn show_folder(self: &Rc<Self>, folder: &Rc<Folder>, more: usize) {
        self.open_folder.replace(Some(Rc::clone(folder)));
        self.folder_title.set_text(&folder.name);
        self.choose(None);
        while self.folder_pages.n_pages() > 0 {
            self.folder_pages.remove(&self.folder_pages.nth_page(0));
        }
        let (columns, rows) = folder_size(folder.apps.len() + more);
        self.folder_room.set((columns, rows));
        let mut placed = Vec::new();
        for chunk in folder.apps.chunks(columns * rows) {
            let page = TilePage::new(columns, rows);
            for (index, app) in chunk.iter().enumerate() {
                let tile = Tile::App(app.clone());
                let button = self.tile(&tile);
                self.offers_menu(&button, &tile, true);
                self.lets_drag(&button, &tile, Some(Board::Folder));
                page.add(&button, index);
                placed.push(Placed { tile, button });
            }
            self.folder_pages.append(&page);
        }
        self.in_folder.replace(placed);
        self.folder_page.set(0);
        self.folder_dots
            .set_visible(self.folder_pages.n_pages() > 1);
    }

    pub(super) fn show_folder_page(&self, index: usize, moving: bool) {
        let Some(last) = self.folder_pages.n_pages().checked_sub(1) else {
            return;
        };
        let index = u32::try_from(index).unwrap_or(last).min(last);
        self.folder_page.set(index as usize);
        self.folder_pages
            .scroll_to(&self.folder_pages.nth_page(index), moving);
    }

    fn movable_tile(self: &Rc<Self>, tile: &Tile, on_pages: bool) -> gtk::Button {
        let button = self.tile(tile);
        self.offers_menu(&button, tile, false);
        self.lets_drag(&button, tile, on_pages.then_some(Board::Pages));
        if !on_pages && self.folders.is_some() {
            self.takes_drops(&button, tile);
        }
        button
    }

    fn takes_drops(self: &Rc<Self>, button: &gtk::Button, tile: &Tile) {
        let target = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
        target.connect_enter(|target, _, _| {
            if let Some(button) = target.widget() {
                button.add_css_class("drop-target");
            }
            gdk::DragAction::MOVE
        });
        target.connect_leave(|target| {
            if let Some(button) = target.widget() {
                button.remove_css_class("drop-target");
            }
        });
        let weak = Rc::downgrade(self);
        let tile = tile.clone();
        target.connect_drop(move |target, value, _, _| {
            if let Some(button) = target.widget() {
                button.remove_css_class("drop-target");
            }
            let (Some(grid), Ok(dropped)) = (weak.upgrade(), value.get::<String>()) else {
                return false;
            };
            let Some(folder) = grid.put_into_folder(&tile, &dropped) else {
                return false;
            };
            grid.keep_folded(&tile.key(), &folder, &dropped);
            grid.refresh();
            true
        });
        button.add_controller(target);
    }

    fn put_into_folder(&self, tile: &Tile, dropped: &str) -> Option<String> {
        let folders = self.folders.as_ref()?;
        match tile {
            Tile::App(app) => {
                let id = gio::prelude::AppInfoExt::id(app)?;
                if id == dropped {
                    return None;
                }
                let name = {
                    let apps = self.apps.borrow();
                    let searchable = |wanted: &str| {
                        apps.iter()
                            .find(|(app, _)| {
                                gio::prelude::AppInfoExt::id(app).is_some_and(|id| id == wanted)
                            })
                            .map(|(_, searchable)| searchable)
                    };
                    searchable(&id)
                        .zip(searchable(dropped))
                        .and_then(|(first, second)| folders::shared_name(first, second))
                };
                Some(folder_key(&folders::make(folders, &id, dropped, name)))
            }
            Tile::Folder(folder) => {
                if folder.holds(dropped) {
                    return None;
                }
                folder.add(dropped);
                Some(folder_key(&folder.id))
            }
        }
    }

    fn refresh(self: &Rc<Self>) {
        let (page, folder_page) = (self.page.get(), self.folder_page.get());
        self.make_pages();
        self.show_page(page, false);
        let text = self.search.text().to_lowercase();
        if !text.is_empty() {
            self.find(&text);
        }
        let open = self
            .open_folder
            .borrow()
            .as_ref()
            .map(|folder| folder.id.clone());
        let Some(open) = open else {
            return;
        };
        let now = self
            .shown_folders
            .borrow()
            .iter()
            .find(|folder| folder.id == open)
            .cloned();
        match now {
            Some(folder) if self.folder_shown.get() => {
                self.show_folder(&folder, 0);
                self.show_folder_page(folder_page, false);
            }
            Some(folder) => {
                self.open_folder.replace(Some(folder));
            }
            None => {
                self.open_folder.take();
                if self.folder_shown.get() {
                    self.close_folder();
                }
            }
        }
    }

    fn rename_folder(self: &Rc<Self>) {
        let name = self.folder_title.text().trim().to_owned();
        let folder = self.open_folder.borrow().clone();
        let Some(folder) = folder else {
            return;
        };
        if name.is_empty() || name == folder.name {
            self.folder_title.set_text(&folder.name);
            return;
        }
        folder.rename(&name);
        self.refresh();
    }

    fn close_folder(self: &Rc<Self>) {
        // The arrows go back to the folder they went into.
        let chosen = self.chosen.borrow().is_some();
        let folder = self
            .open_folder
            .borrow()
            .as_ref()
            .map(|folder| folder.id.clone());
        let behind = self.pages.borrow().iter().flatten().find_map(|placed| {
            matches!(&placed.tile, Tile::Folder(shown) if Some(&shown.id) == folder.as_ref())
                .then(|| placed.button.clone())
        });
        self.folder_shown.set(false);
        self.choose(behind.as_ref().filter(|_| chosen));
        self.behind.to(0.0, Spring::SWIFT, || ());
        overlays::let_through(&self.folder_window);
        let weak = Rc::downgrade(self);
        self.folder_slide
            .show(false, FOLDER_CLOSED, Spring::SWIFT, move || {
                // A drag begun in it goes on until put down.
                if let Some(grid) = weak.upgrade()
                    && grid.carried.borrow().is_none()
                {
                    grid.folder_window.set_visible(false);
                }
            });
    }

    fn close_folder_now(&self) {
        self.choose(None);
        self.folder_shown.set(false);
        self.behind.set(0.0);
        self.folder_slide.set_shown(false);
        self.folder_window.set_visible(false);
    }

    fn find(self: &Rc<Self>, text: &str) {
        self.choose(None);
        if text.trim().is_empty() {
            self.found.borrow_mut().clear();
            self.shown_part.show(&self.carousel, Spring::QUICK);
            self.show_dots(true);
            return;
        }
        self.show_dots(false);
        let (columns, rows) = self.size.get();
        let mut found: Vec<(u8, gio_unix::DesktopAppInfo)> = self
            .apps
            .borrow()
            .iter()
            .filter_map(|(app, searchable)| Some((searchable.rank(text)?, app.clone())))
            .collect();
        // Already by name, which the sort keeps among equals.
        found.sort_by_key(|(rank, _)| *rank);
        found.truncate(columns * rows);
        while let Some(child) = self.found_page.first_child() {
            self.found_page.remove(&child);
        }
        let page = TilePage::new(columns, rows);
        let found: Vec<Placed> = found
            .into_iter()
            .enumerate()
            .map(|(index, (_, app))| {
                let tile = Tile::App(app);
                let button = self.movable_tile(&tile, false);
                page.add(&button, index);
                Placed { tile, button }
            })
            .collect();
        self.found_page.append(&page);
        // What Enter starts.
        self.choose(found.first().map(|placed| &placed.button));
        self.found.replace(found);
        self.shown_part.show(&self.found_page, Spring::QUICK);
    }

    fn start(self: &Rc<Self>, app: &gio_unix::DesktopAppInfo) {
        crate::apps::launch(app, false, &WidgetExt::display(&self.window));
        if let Some(settings) = &self.settings {
            remember_started(settings, app);
        }
        self.close();
    }
}

fn home_monitor() -> Option<gdk::Monitor> {
    const BUILT_IN: [&str; 3] = ["eDP", "LVDS", "DSI"];
    let monitors: Vec<gdk::Monitor> = gdk::Display::default()?
        .monitors()
        .iter::<gdk::Monitor>()
        .flatten()
        .collect();
    let built_in = monitors.iter().find(|monitor| {
        monitor
            .connector()
            .is_some_and(|connector| BUILT_IN.iter().any(|prefix| connector.starts_with(prefix)))
    });
    built_in.or(monitors.first()).cloned()
}

fn window_over_all(application: &adw::Application, namespace: &str) -> gtk::Window {
    let window = gtk::Window::builder()
        .application(application)
        .title(gettext("Apps"))
        .css_classes(["app-grid"])
        .build();
    window.init_layer_shell();
    window.set_namespace(Some(namespace));
    window.set_layer(Layer::Overlay);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::Exclusive);
    window
}

fn comes_and_goes(
    root: &gtk::Overlay,
    content: &gtk::Box,
    zoomed: Slide,
    folder_layer: gtk::Box,
) -> Unfold {
    let unfold = Unfold::moving(root, content, move |shown| {
        zoomed.set_pose(ZOOMED.by(1.0 - shown));
        folder_layer.set_opacity(shown);
    });
    unfold.set(false);
    unfold
}

fn goes_behind(dimmed: Slide) -> Sprung {
    Sprung::new(&dimmed.clone(), 0.0, move |behind| {
        dimmed.set_pose(BEHIND.by(behind));
        dimmed.set_opacity(1.0 - (1.0 - BEHIND_SHOWS) * behind.clamp(0.0, 1.0));
    })
}

fn folder_parts() -> (
    gtk::Box,
    Slide,
    gtk::Box,
    gtk::EditableLabel,
    adw::Carousel,
    adw::CarouselIndicatorDots,
) {
    let title = gtk::EditableLabel::builder()
        .halign(gtk::Align::Center)
        .css_classes(["app-grid-folder-title"])
        .build();
    title.set_alignment(0.5);
    let pages = adw::Carousel::builder()
        .allow_scroll_wheel(true)
        .allow_mouse_drag(true)
        .build();
    let dots = adw::CarouselIndicatorDots::builder()
        .carousel(&pages)
        .css_classes(["app-grid-folder-dots"])
        .build();
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .css_classes(["app-grid-folder"])
        .build();
    card.append(&title);
    card.append(&pages);
    card.append(&dots);
    let slide = Slide::new(&card);
    slide.set_hexpand(true);
    slide.set_opacity(0.0);
    let layer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    layer.append(&slide);
    (layer, slide, card, title, pages, dots)
}

fn folder_size(apps: usize) -> (usize, usize) {
    let columns = apps.clamp(1, FOLDER_COLUMNS);
    (columns, apps.div_ceil(columns).clamp(1, FOLDER_ROWS))
}

fn folder_key(id: &str) -> String {
    format!("{FOLDER}{id}")
}

fn int(count: usize) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}

fn place(grid: &gtk::Grid, widget: &impl IsA<gtk::Widget>, index: usize, columns: usize) {
    grid.attach(widget, int(index % columns), int(index / columns), 1, 1);
}

fn fitting(width: i32, height: i32) -> (usize, usize) {
    let columns = ((width - 2 * MARGIN_X) / TILE_WIDTH).clamp(3, 8);
    let rows = ((height - ROOM_ABOVE - ROOM_BELOW) / TILE_HEIGHT).clamp(2, 4);
    (columns as usize, rows as usize)
}

fn app_name(app: &gio_unix::DesktopAppInfo) -> String {
    gio::prelude::AppInfoExt::name(app).to_string()
}

fn app_icon(app: &gio_unix::DesktopAppInfo) -> gtk::Image {
    let image = gtk::Image::builder().pixel_size(ICON_SIZE).build();
    match gio::prelude::AppInfoExt::icon(app) {
        Some(icon) => image.set_from_gicon(&icon),
        None => image.set_icon_name(Some("application-x-executable")),
    }
    image
}

fn folder_icon(folder: &Folder) -> gtk::Box {
    const SPACING: i32 = 4;
    let inset = (ICON_SIZE - 3 * PREVIEW_SIZE - 2 * SPACING) / 2;
    let grid = gtk::Grid::builder()
        .row_spacing(SPACING)
        .column_spacing(SPACING)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .margin_start(inset)
        .margin_top(inset)
        .build();
    for (index, app) in folder.apps.iter().take(PREVIEWED).enumerate() {
        let image = app_icon(app);
        image.set_pixel_size(PREVIEW_SIZE);
        place(&grid, &image, index, 3);
    }
    let icon = gtk::Box::builder()
        .width_request(ICON_SIZE)
        .height_request(ICON_SIZE)
        .halign(gtk::Align::Center)
        .css_classes(["app-grid-folder-icon"])
        .build();
    icon.append(&grid);
    icon
}
