//! Applets that are programs, as the shell runs them: a process for each
//! place one has, started again when it ends, whose lines of JSON on its
//! standard output tell what it shows, and to whose standard input go lines
//! telling what is done with it. What it shows is drawn in the shell's own
//! look: an icon, a label and a tooltip, a menu and a card it describes.

use std::{
    cell::{Cell, Ref, RefCell},
    collections::{HashMap, VecDeque},
    rc::{Rc, Weak},
    time::{Duration, Instant, SystemTime},
};

use adw::prelude::*;
use meridian_applets::program::Manifest;
use meridian_i18n::gettext_f;
use serde_json::{Map, Value, json};

use crate::{
    Shell,
    menu::{self, Opens},
    motion,
};

const STYLE: &str = include_str!("program.css");
/// How long it waits to start the program again after each end in a row.
const BACKOFF: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
];
const ENDS_TO_BREAK: usize = 3;
const BROKEN_WITHIN: Duration = Duration::from_mins(1);
/// The longest line read from a program; one longer is passed over.
const LONGEST_LINE: usize = 1 << 20;
const CHUNK: usize = 64 * 1024;
/// The most pictures of applets kept read.
const PICTURES_KEPT: usize = 64;

thread_local! {
    static PICTURES: RefCell<HashMap<(String, SystemTime), gtk::gdk::Texture>> =
        RefCell::default();
}

pub fn load_style() {
    motion::add_timed_style(STYLE);
}

/// The applets enabled that can run, by id: looked for off the main loop,
/// and again whenever which are enabled, or where from, changes.
pub struct Enabled {
    panel: gio::Settings,
    found: RefCell<HashMap<String, Manifest>>,
    looks: Cell<u64>,
    handler: RefCell<Option<glib::SignalHandlerId>>,
    changed: Box<dyn Fn()>,
}

impl Enabled {
    pub fn new(panel: &gio::Settings, changed: impl Fn() + 'static) -> Rc<Self> {
        let enabled = Rc::new(Self {
            panel: panel.clone(),
            found: RefCell::default(),
            looks: Cell::new(0),
            handler: RefCell::default(),
            changed: Box::new(changed),
        });
        let weak = Rc::downgrade(&enabled);
        let handler = panel.connect_changed(None, move |_, key| {
            if let Some(enabled) = weak.upgrade()
                && [
                    meridian_applets::program::ENABLED,
                    meridian_applets::sources::SOURCES,
                ]
                .contains(&key)
            {
                enabled.look();
            }
        });
        enabled.handler.replace(Some(handler));
        enabled.look();
        enabled
    }

    pub fn get(&self, id: &str) -> Option<Manifest> {
        self.found.borrow().get(id).cloned()
    }

    fn look(self: &Rc<Self>) {
        let look = self.looks.get() + 1;
        self.looks.set(look);
        let (weak, panel) = (Rc::downgrade(self), self.panel.clone());
        glib::spawn_future_local(async move {
            let found = meridian_applets::program::runnable(&panel).await;
            if let Some(enabled) = weak.upgrade()
                && enabled.looks.get() == look
            {
                enabled.found.replace(found);
                (enabled.changed)();
            }
        });
    }
}

impl Drop for Enabled {
    fn drop(&mut self) {
        if let Some(handler) = self.handler.take() {
            self.panel.disconnect(handler);
        }
    }
}

/// What the program last said it shows.
#[derive(Debug, Default)]
pub struct State {
    /// An icon name, or the path of a picture.
    pub icon: Option<String>,
    pub label: String,
    pub tooltip: String,
    pub urgent: bool,
    pub menu: Vec<Value>,
    pub card: Option<Value>,
    /// Once it ended too often: the last it wrote of what went wrong.
    pub broken: Option<String>,
}

impl State {
    fn merge(&mut self, update: &Map<String, Value>) {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        for (key, value) in update {
            match key.as_str() {
                "icon" => self.icon = value.as_str().map(str::to_owned),
                "label" => self.label = text(value),
                "tooltip" => self.tooltip = text(value),
                "urgent" => self.urgent = value.as_bool().unwrap_or(false),
                "menu" => self.menu = value.as_array().cloned().unwrap_or_default(),
                "card" => self.card = Some(value.clone()).filter(Value::is_object),
                _ => {}
            }
        }
    }
}

pub struct Program {
    manifest: Manifest,
    instance: String,
    place: &'static str,
    settings: RefCell<Value>,
    state: RefCell<State>,
    process: RefCell<Option<gio::Subprocess>>,
    queue: RefCell<VecDeque<String>>,
    writing: Cell<bool>,
    ends: RefCell<Vec<Instant>>,
    error: RefCell<String>,
    restart: RefCell<Option<glib::SourceId>>,
    changed: RefCell<Vec<Box<dyn Fn()>>>,
    noticing: Cell<bool>,
}

impl Program {
    /// Runs the applet of `manifest` as `instance`, placed in `place`,
    /// with `settings` sent to it first.
    pub fn start(
        manifest: Manifest,
        instance: &str,
        place: &'static str,
        settings: Value,
    ) -> Rc<Self> {
        let program = Rc::new(Self {
            manifest,
            instance: instance.to_owned(),
            place,
            settings: RefCell::new(settings),
            state: RefCell::default(),
            process: RefCell::default(),
            queue: RefCell::default(),
            writing: Cell::new(false),
            ends: RefCell::default(),
            error: RefCell::default(),
            restart: RefCell::default(),
            changed: RefCell::default(),
            noticing: Cell::new(false),
        });
        program.spawn();
        program
    }

    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    /// The folder it runs in, another one for each commit approved.
    pub fn folder(&self) -> &std::path::Path {
        &self.manifest.folder
    }

    pub fn state(&self) -> Ref<'_, State> {
        self.state.borrow()
    }

    /// Has `changed` run whenever what it shows changes.
    pub fn connect_changed(&self, changed: impl Fn() + 'static) {
        self.changed.borrow_mut().push(Box::new(changed));
    }

    fn notify(&self) {
        for changed in self.changed.borrow().iter() {
            changed();
        }
    }

    fn notify_soon(self: &Rc<Self>) {
        if self.noticing.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(program) = weak.upgrade() {
                program.noticing.set(false);
                program.notify();
            }
        });
    }

    /// Tells it what its settings are now, as `panel` keeps them, unless
    /// it was told so already.
    pub fn take_settings(self: &Rc<Self>, panel: &gio::Settings) {
        let settings = settings_json(&meridian_applets::settings::values(
            panel,
            &self.instance,
            &self.manifest.settings,
        ));
        if *self.settings.borrow() == settings {
            return;
        }
        self.settings.replace(settings.clone());
        self.send(&json!({"event": "settings", "settings": settings}));
    }

    fn spawn(self: &Rc<Self>) {
        let launcher = gio::SubprocessLauncher::new(
            gio::SubprocessFlags::STDIN_PIPE
                | gio::SubprocessFlags::STDOUT_PIPE
                | gio::SubprocessFlags::STDERR_PIPE,
        );
        launcher.set_cwd(&self.manifest.folder);
        launcher.setenv("MERIDIAN_APPLET_INSTANCE", &self.instance, true);
        launcher.setenv("MERIDIAN_APPLET_PLACE", self.place, true);
        let process = match launcher.spawn(&[self.manifest.exec.as_os_str()]) {
            Ok(process) => process,
            Err(error) => {
                self.error.replace(error.to_string());
                self.ended();
                return;
            }
        };
        self.queue.borrow_mut().clear();
        self.writing.set(false);
        self.read_lines(&process);
        let weak = Rc::downgrade(self);
        let waited = process.clone();
        glib::spawn_future_local(async move {
            let _ = waited.wait_future().await;
            if let Some(program) = weak.upgrade()
                && program.process.borrow().as_ref() == Some(&waited)
            {
                program.process.replace(None);
                program.ended();
            }
        });
        self.process.replace(Some(process));
        let settings = self.settings.borrow().clone();
        self.send(&json!({"event": "settings", "settings": settings}));
    }

    fn read_lines(self: &Rc<Self>, process: &gio::Subprocess) {
        if let Some(stdout) = process.stdout_pipe() {
            let (mut lines, weak) = (Lines::new(stdout, &self.instance), Rc::downgrade(self));
            glib::spawn_future_local(async move {
                while let Some(line) = lines.next().await {
                    let Some(program) = weak.upgrade() else {
                        break;
                    };
                    program.take_in(&line);
                }
            });
        }
        if let Some(stderr) = process.stderr_pipe() {
            let (mut lines, weak) = (Lines::new(stderr, &self.instance), Rc::downgrade(self));
            glib::spawn_future_local(async move {
                while let Some(line) = lines.next().await {
                    let Some(program) = weak.upgrade() else {
                        break;
                    };
                    if !line.trim().is_empty() {
                        tracing::debug!("applet {}: {line}", program.instance);
                        program.error.replace(line.trim().to_owned());
                    }
                }
            });
        }
    }

    fn take_in(self: &Rc<Self>, line: &str) {
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Object(update)) => {
                self.state.borrow_mut().merge(&update);
                self.notify_soon();
            }
            Ok(_) => tracing::warn!("applet {}: a line that is no object: {line}", self.instance),
            Err(error) => tracing::warn!("applet {}: {error}: {line}", self.instance),
        }
    }

    fn ended(self: &Rc<Self>) {
        let now = Instant::now();
        let ends = {
            let mut ends = self.ends.borrow_mut();
            ends.retain(|end| now.duration_since(*end) < BROKEN_WITHIN);
            ends.push(now);
            ends.len()
        };
        if ends >= ENDS_TO_BREAK {
            let error = self.error.borrow().clone();
            tracing::warn!(
                "applet {} keeps ending, the last error: {error}",
                self.instance
            );
            self.state.borrow_mut().broken = Some(error);
            self.notify();
            return;
        }
        let weak = Rc::downgrade(self);
        let wait = BACKOFF[(ends - 1).min(BACKOFF.len() - 1)];
        self.restart
            .replace(Some(glib::timeout_add_local_once(wait, move || {
                if let Some(program) = weak.upgrade() {
                    program.restart.replace(None);
                    program.spawn();
                }
            })));
    }

    /// Writes `event` to the program, as a line, after those before it;
    /// while it is not running, nothing is kept for it.
    pub fn send(self: &Rc<Self>, event: &Value) {
        let Some(stdin) = self
            .process
            .borrow()
            .as_ref()
            .and_then(gio::Subprocess::stdin_pipe)
        else {
            return;
        };
        self.queue.borrow_mut().push_back(format!("{event}\n"));
        if self.writing.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            loop {
                let Some(program) = weak.upgrade() else {
                    return;
                };
                let Some(line) = program.queue.borrow_mut().pop_front() else {
                    program.writing.set(false);
                    return;
                };
                drop(program);
                if stdin
                    .write_all_future(line.into_bytes(), glib::Priority::DEFAULT)
                    .await
                    .is_err()
                {
                    if let Some(program) = weak.upgrade() {
                        program.writing.set(false);
                    }
                    return;
                }
            }
        });
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        if let Some(restart) = self.restart.take() {
            restart.remove();
        }
        if let Some(process) = self.process.take() {
            process.force_exit();
        }
    }
}

/// The settings of an applet, as JSON: strings, booleans and numbers.
pub fn settings_json(values: &[(String, glib::Variant)]) -> Value {
    let mut settings = Map::new();
    for (key, value) in values {
        let value = if let Some(flag) = value.get::<bool>() {
            json!(flag)
        } else if let Some(number) = value.get::<i32>() {
            json!(number)
        } else {
            json!(value.str().unwrap_or_default())
        };
        settings.insert(key.clone(), value);
    }
    Value::Object(settings)
}

/// The lines a program writes, not held up by bytes that are no UTF-8,
/// each read up to [`LONGEST_LINE`]: one longer is passed over, so that a
/// program writing without end cannot fill the shell's memory.
struct Lines {
    stream: gio::InputStream,
    instance: String,
    read: Vec<u8>,
    searched: usize,
    skipping: bool,
}

impl Lines {
    fn new(stream: impl IsA<gio::InputStream>, instance: &str) -> Self {
        Self {
            stream: stream.upcast(),
            instance: instance.to_owned(),
            read: Vec::new(),
            searched: 0,
            skipping: false,
        }
    }

    async fn next(&mut self) -> Option<String> {
        loop {
            let unsearched = &self.read[self.searched..];
            if let Some(end) = unsearched.iter().position(|&byte| byte == b'\n') {
                let end = self.searched + end;
                self.searched = 0;
                let line: Vec<u8> = self.read.drain(..=end).collect();
                if std::mem::take(&mut self.skipping) {
                    continue;
                }
                return Some(String::from_utf8_lossy(&line[..end]).into_owned());
            }
            if self.read.len() > LONGEST_LINE {
                if !self.skipping {
                    tracing::warn!(
                        "applet {}: passing over a line longer than {LONGEST_LINE} bytes",
                        self.instance
                    );
                }
                self.read.clear();
                self.skipping = true;
            }
            self.searched = self.read.len();
            let chunk = self
                .stream
                .read_bytes_future(CHUNK, glib::Priority::DEFAULT)
                .await
                .ok()?;
            if chunk.is_empty() {
                let last = std::mem::take(&mut self.read);
                return (!last.is_empty() && !self.skipping)
                    .then(|| String::from_utf8_lossy(&last).into_owned());
            }
            self.read.extend_from_slice(&chunk);
        }
    }
}

/// The picture `icon` names: a file when it is a path, else from the
/// theme.
pub fn set_icon(image: &gtk::Image, icon: Option<&str>, fallback: &str, program: &Weak<Program>) {
    match icon.filter(|icon| !icon.is_empty()) {
        Some(path) if path.starts_with('/') => match picture(path, program) {
            Some(texture) => image.set_paintable(Some(&texture)),
            None => image.clear(),
        },
        Some(name) => image.set_icon_name(Some(name)),
        None => image.set_icon_name(Some(fallback)),
    }
}

fn picture(path: &str, program: &Weak<Program>) -> Option<gtk::gdk::Texture> {
    let changed = std::fs::metadata(path)
        .and_then(|file| file.modified())
        .ok()?;
    let key = (path.to_owned(), changed);
    if let Some(texture) = PICTURES.with_borrow(|pictures| pictures.get(&key).cloned()) {
        return Some(texture);
    }
    let program = program.clone();
    glib::spawn_future_local(async move {
        let path = key.0.clone();
        let read = gio::spawn_blocking(move || gtk::gdk::Texture::from_filename(&path)).await;
        match read {
            Ok(Ok(texture)) => {
                PICTURES.with_borrow_mut(|pictures| {
                    if pictures.len() >= PICTURES_KEPT {
                        pictures.clear();
                    }
                    pictures.insert(key, texture);
                });
                if let Some(program) = program.upgrade() {
                    program.notify_soon();
                }
            }
            Ok(Err(error)) => tracing::warn!("reading the picture {}: {error}", key.0),
            Err(_) => {}
        }
    });
    None
}

/// The menu and the card of a program applet, opened from `on`: the card
/// by a primary click while it has one, else the menu; the menu by a
/// secondary click.
pub struct Popups {
    program: Rc<Program>,
    on: gtk::Widget,
    menu: gio::Menu,
    menu_popover: gtk::PopoverMenu,
    actions: gio::SimpleActionGroup,
    card_popover: gtk::Popover,
    card: Card,
}

impl Popups {
    pub fn new(
        shell: &Rc<Shell>,
        program: &Rc<Program>,
        on: &gtk::Widget,
        opens: Opens,
    ) -> Rc<Self> {
        let menu = gio::Menu::new();
        let menu_popover = gtk::PopoverMenu::from_model(Some(&menu));
        menu_popover.set_parent(on);
        menu::dress(shell, menu_popover.upcast_ref(), opens);
        let actions = gio::SimpleActionGroup::new();
        on.insert_action_group("applet", Some(&actions));
        let card = Card::new(program);
        let card_popover = menu::applet_card(shell, &card.content, opens);
        card_popover.set_parent(on);
        let popups = Rc::new(Self {
            program: Rc::clone(program),
            on: on.clone(),
            menu,
            menu_popover,
            actions,
            card_popover,
            card,
        });
        for popover in [
            popups.menu_popover.upcast_ref::<gtk::Popover>(),
            &popups.card_popover,
        ] {
            let weak = Rc::downgrade(&popups);
            popover.connect_show(move |popover| {
                if let Some(popups) = weak.upgrade() {
                    popups.on.set_state_flags(gtk::StateFlags::CHECKED, false);
                    if *popover == popups.card_popover {
                        popups.program.send(&json!({"event": "opened"}));
                    }
                }
            });
            let weak = Rc::downgrade(&popups);
            popover.connect_closed(move |popover| {
                if let Some(popups) = weak.upgrade() {
                    popups.on.unset_state_flags(gtk::StateFlags::CHECKED);
                    if *popover == popups.card_popover {
                        popups.program.send(&json!({"event": "closed"}));
                    }
                }
            });
        }
        popups
    }

    /// What the program shows now, in the menu and on the card.
    pub fn show(self: &Rc<Self>) {
        let state = self.program.state();
        self.menu.remove_all();
        for name in self.actions.list_actions() {
            self.actions.remove_action(&name);
        }
        fill_menu(
            &self.menu,
            &self.actions,
            &self.program,
            &state.menu,
            &mut 0,
        );
        match &state.card {
            Some(card) => self.card.show(card),
            None => self.card_popover.popdown(),
        }
    }

    /// A press of `button` on it: 1 the primary, 2 the middle, 3 the
    /// secondary.
    pub fn press(&self, button: u32) {
        let (has_card, has_menu) = {
            let state = self.program.state();
            (
                state.card.is_some() && state.broken.is_none(),
                !state.menu.is_empty(),
            )
        };
        match button {
            1 if has_card => self.card_popover.popup(),
            1 | 3 if has_menu => self.menu_popover.popup(),
            _ => self
                .program
                .send(&json!({"event": "click", "button": button})),
        }
    }

    /// The wheel turned over it, by `dx` and `dy` notches.
    pub fn scroll(&self, dx: f64, dy: f64) {
        self.program
            .send(&json!({"event": "scroll", "dx": dx, "dy": dy}));
    }

    pub fn program(&self) -> &Rc<Program> {
        &self.program
    }

    /// Its menu and its card.
    pub fn popovers(&self) -> [gtk::Popover; 2] {
        [
            self.menu_popover.clone().upcast(),
            self.card_popover.clone(),
        ]
    }

    /// The icon it shows, a broken one once it ended too often, and
    /// whether it asks for attention.
    pub fn icon_and_urgent(&self) -> (String, bool) {
        let state = self.program.state();
        let icon = if state.broken.is_some() {
            "dialog-error-symbolic".to_owned()
        } else {
            state
                .icon
                .clone()
                .unwrap_or_else(|| "application-x-executable".to_owned())
        };
        (icon, state.urgent)
    }

    /// What it says while the pointer rests on it.
    pub fn tooltip(&self) -> String {
        let state = self.program.state();
        match &state.broken {
            Some(error) if error.is_empty() => gettext_f(
                "{applet} stopped working",
                &[("applet", self.program.name())],
            ),
            Some(error) => gettext_f(
                "{applet} stopped working: {error}",
                &[("applet", self.program.name()), ("error", error)],
            ),
            None if state.tooltip.is_empty() => self.program.name().to_owned(),
            None => state.tooltip.clone(),
        }
    }
}

impl Drop for Popups {
    fn drop(&mut self) {
        self.menu_popover.unparent();
        self.card_popover.unparent();
    }
}

fn fill_menu(
    menu: &gio::Menu,
    actions: &gio::SimpleActionGroup,
    program: &Rc<Program>,
    items: &[Value],
    count: &mut usize,
) {
    let mut section = gio::Menu::new();
    for item in items {
        if item.get("separator").and_then(Value::as_bool) == Some(true) {
            if section.n_items() > 0 {
                menu.append_section(None, &section);
            }
            section = gio::Menu::new();
            continue;
        }
        let label = item
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Some(submenu) = item.get("submenu").and_then(Value::as_array) {
            let inner = gio::Menu::new();
            fill_menu(&inner, actions, program, submenu, count);
            section.append_submenu(Some(label), &inner);
            continue;
        }
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let entry = gio::MenuItem::new(Some(label), None);
        if let Some(checked) = item.get("checked").and_then(Value::as_bool) {
            *count += 1;
            let name = format!("check-{count}");
            let action = gio::SimpleAction::new_stateful(&name, None, &checked.to_variant());
            let weak = Rc::downgrade(program);
            action.connect_activate(move |_, _| {
                if let Some(program) = weak.upgrade() {
                    program.send(&json!({"event": "menu", "id": id, "checked": !checked}));
                }
            });
            actions.add_action(&action);
            entry.set_detailed_action(&format!("applet.{name}"));
        } else {
            if actions.lookup_action("menu").is_none() {
                let action = gio::SimpleAction::new("menu", Some(glib::VariantTy::STRING));
                let weak = Rc::downgrade(program);
                action.connect_activate(move |_, id| {
                    if let (Some(program), Some(id)) =
                        (weak.upgrade(), id.and_then(glib::Variant::str))
                    {
                        program.send(&json!({"event": "menu", "id": id}));
                    }
                });
                actions.add_action(&action);
            }
            entry.set_action_and_target_value(Some("applet.menu"), Some(&id.to_variant()));
        }
        section.append_item(&entry);
    }
    if section.n_items() > 0 {
        menu.append_section(None, &section);
    }
}

struct Card {
    program: Weak<Program>,
    content: gtk::Box,
    shape: RefCell<Vec<(String, String)>>,
    parts: RefCell<Vec<gtk::Widget>>,
    moved: Rc<RefCell<Vec<(gtk::Widget, Instant)>>>,
    showing: Rc<Cell<bool>>,
}

impl Card {
    fn new(program: &Rc<Program>) -> Self {
        Self {
            program: Rc::downgrade(program),
            content: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(8)
                .css_classes(["applet-card-content"])
                .build(),
            shape: RefCell::default(),
            parts: RefCell::default(),
            moved: Rc::default(),
            showing: Rc::default(),
        }
    }

    fn show(&self, card: &Value) {
        let widgets: Vec<Value> = card
            .get("widgets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let field = |widget: &Value, key: &str| {
            widget
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let shape: Vec<(String, String)> = widgets
            .iter()
            .map(|widget| (field(widget, "type"), field(widget, "id")))
            .collect();
        self.showing.set(true);
        if *self.shape.borrow() == shape {
            for (part, widget) in self.parts.borrow().iter().zip(&widgets) {
                // Not a slider being moved, which the value told is behind.
                let moving = self.moved.borrow().iter().any(|(moved, when)| {
                    moved == part && when.elapsed() < Duration::from_millis(500)
                });
                if !moving {
                    update_part(part, widget);
                }
            }
        } else {
            self.moved.borrow_mut().clear();
            while let Some(child) = self.content.first_child() {
                self.content.remove(&child);
            }
            if let Some(title) = card.get("title").and_then(Value::as_str) {
                self.content.append(
                    &gtk::Label::builder()
                        .label(title)
                        .xalign(0.0)
                        .css_classes(["applet-card-title"])
                        .build(),
                );
            }
            let parts: Vec<gtk::Widget> = widgets.iter().map(|widget| self.part(widget)).collect();
            for part in &parts {
                self.content.append(part);
            }
            self.parts.replace(parts);
            self.shape.replace(shape);
        }
        self.showing.set(false);
    }

    fn sender(&self, id: &str) -> impl Fn(Value) + 'static {
        let (program, showing, id) = (
            self.program.clone(),
            Rc::clone(&self.showing),
            id.to_owned(),
        );
        move |mut event: Value| {
            if showing.get() {
                return;
            }
            if let (Some(program), Some(fields)) = (program.upgrade(), event.as_object_mut()) {
                fields.insert("event".to_owned(), json!("card"));
                fields.insert("id".to_owned(), json!(id));
                program.send(&event);
            }
        }
    }

    fn part(&self, widget: &Value) -> gtk::Widget {
        let text = |key: &str| widget.get(key).and_then(Value::as_str).unwrap_or_default();
        match text("type") {
            "row" => self.row(widget).upcast(),
            "slider" => self.slider(widget).upcast(),
            "progress" => gtk::ProgressBar::builder()
                .fraction(widget.get("value").and_then(Value::as_f64).unwrap_or(0.0))
                .build()
                .upcast(),
            "image" => {
                let shown = gtk::Picture::new();
                shown.set_paintable(picture(text("path"), &self.program).as_ref());
                shown.set_can_shrink(true);
                shown.upcast()
            }
            "buttons" => {
                let buttons = gtk::Box::builder().spacing(8).homogeneous(true).build();
                for button in widget
                    .get("buttons")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let field =
                        |key: &str| button.get(key).and_then(Value::as_str).unwrap_or_default();
                    buttons.append(&self.button(field("id"), field("label")));
                }
                buttons.upcast()
            }
            "separator" => gtk::Separator::new(gtk::Orientation::Horizontal).upcast(),
            "list" => self.list(widget).upcast(),
            _ => gtk::Label::builder()
                .label(text("text"))
                .xalign(0.0)
                .wrap(true)
                .css_classes(match text("style") {
                    "title" => vec!["applet-card-title"],
                    "dim" => vec!["dim-label"],
                    _ => Vec::new(),
                })
                .build()
                .upcast(),
        }
    }

    fn row(&self, widget: &Value) -> gtk::Box {
        let text = |key: &str| widget.get(key).and_then(Value::as_str).unwrap_or_default();
        let row = gtk::Box::builder()
            .spacing(12)
            .css_classes(["applet-card-row"])
            .build();
        if !text("icon").is_empty() {
            let icon = gtk::Image::new();
            set_icon(&icon, Some(text("icon")), "", &self.program);
            row.append(&icon);
        }
        row.append(&words(text("title"), text("subtitle"), true));
        if let Some(active) = widget.get("switch").and_then(Value::as_bool) {
            let switch = gtk::Switch::builder()
                .active(active)
                .valign(gtk::Align::Center)
                .build();
            let send = self.sender(text("id"));
            switch.connect_active_notify(move |switch| {
                send(json!({"active": switch.is_active()}));
            });
            row.append(&switch);
        } else if let Some(label) = widget.get("button").and_then(Value::as_str) {
            row.append(&self.button(text("id"), label));
        }
        row
    }

    fn slider(&self, widget: &Value) -> gtk::Scale {
        let number =
            |key: &str, fallback: f64| widget.get(key).and_then(Value::as_f64).unwrap_or(fallback);
        let slider = gtk::Scale::with_range(
            gtk::Orientation::Horizontal,
            number("min", 0.0),
            number("max", 1.0),
            number("step", 0.01),
        );
        slider.set_value(number("value", 0.0));
        slider.set_hexpand(true);
        let send = self.sender(widget.get("id").and_then(Value::as_str).unwrap_or_default());
        slider.connect_value_changed(move |slider| {
            send(json!({"value": slider.value()}));
        });
        let moved = Rc::clone(&self.moved);
        slider.connect_change_value(move |slider, _, _| {
            let part: gtk::Widget = slider.clone().upcast();
            let mut moved = moved.borrow_mut();
            moved.retain(|(other, _)| *other != part);
            moved.push((part, Instant::now()));
            glib::Propagation::Proceed
        });
        slider
    }

    fn list(&self, widget: &Value) -> gtk::Box {
        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .build();
        for item in widget
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let field = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default();
            let entry = gtk::Button::builder()
                .child(&words(field("title"), field("subtitle"), false))
                .css_classes(["applet-card-item"])
                .build();
            let send = self.sender(widget.get("id").and_then(Value::as_str).unwrap_or_default());
            let picked = field("id").to_owned();
            entry.connect_clicked(move |_| send(json!({"item": picked})));
            list.append(&entry);
        }
        list
    }

    fn button(&self, id: &str, label: &str) -> gtk::Button {
        let button = gtk::Button::builder()
            .label(label)
            .valign(gtk::Align::Center)
            .css_classes(["applet-card-button"])
            .build();
        let send = self.sender(id);
        button.connect_clicked(move |_| send(json!({})));
        button
    }
}

fn words(title: &str, subtitle: &str, expand: bool) -> gtk::Box {
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(expand)
        .valign(gtk::Align::Center)
        .build();
    words.append(
        &gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .wrap(true)
            .build(),
    );
    if !subtitle.is_empty() {
        words.append(
            &gtk::Label::builder()
                .label(subtitle)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }
    words
}

fn update_part(part: &gtk::Widget, widget: &Value) {
    let number = |key: &str| widget.get(key).and_then(Value::as_f64);
    if let Some(slider) = part.downcast_ref::<gtk::Scale>() {
        if let Some(value) = number("value") {
            slider.set_value(value);
        }
    } else if let Some(progress) = part.downcast_ref::<gtk::ProgressBar>() {
        progress.set_fraction(number("value").unwrap_or(0.0));
    } else if let Some(label) = part.downcast_ref::<gtk::Label>() {
        label.set_label(
            widget
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
    } else if let Some(row) = part.downcast_ref::<gtk::Box>()
        && row.has_css_class("applet-card-row")
    {
        let mut child = row.first_child();
        while let Some(widget_in_row) = child {
            if let Some(switch) = widget_in_row.downcast_ref::<gtk::Switch>()
                && let Some(active) = widget.get("switch").and_then(Value::as_bool)
            {
                switch.set_active(active);
            }
            child = widget_in_row.next_sibling();
        }
    }
}

/// What a program applet shows on the panel: its icon, a label while it
/// has one, and its menu and card.
pub struct PanelButton {
    pub button: gtk::Button,
    pub program: Rc<Program>,
    icon: gtk::Image,
    label: gtk::Label,
    popups: Rc<Popups>,
}

impl PanelButton {
    pub fn new(shell: &Rc<Shell>, program: &Rc<Program>) -> Rc<Self> {
        let icon = gtk::Image::new();
        let label = gtk::Label::new(None);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&icon);
        content.append(&label);
        let button = gtk::Button::builder()
            .child(&content)
            .css_classes(["panel-program"])
            .build();
        let popups = Popups::new(shell, program, button.upcast_ref(), Opens::Downward);
        let applet = Rc::new(Self {
            button,
            program: Rc::clone(program),
            icon,
            label,
            popups,
        });
        let weak = Rc::downgrade(&applet);
        applet.button.connect_clicked(move |_| {
            if let Some(applet) = weak.upgrade() {
                applet.popups.press(1);
            }
        });
        let others = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(&applet);
        others.connect_pressed(move |gesture, _, _, _| {
            let button = gesture.current_button();
            if let Some(applet) = weak.upgrade()
                && button != gtk::gdk::BUTTON_PRIMARY
            {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                applet.popups.press(button);
            }
        });
        applet.button.add_controller(others);
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::DISCRETE,
        );
        let weak = Rc::downgrade(&applet);
        scroll.connect_scroll(move |_, dx, dy| {
            if let Some(applet) = weak.upgrade() {
                applet.popups.scroll(dx, dy);
            }
            glib::Propagation::Stop
        });
        applet.button.add_controller(scroll);
        let weak = Rc::downgrade(&applet);
        program.connect_changed(move || {
            if let Some(applet) = weak.upgrade() {
                applet.show();
            }
        });
        applet.show();
        applet
    }

    fn show(&self) {
        {
            let state = self.popups.program.state();
            let broken = state.broken.is_some();
            let icon = if broken {
                Some("dialog-error-symbolic")
            } else {
                state.icon.as_deref()
            };
            set_icon(
                &self.icon,
                icon,
                "application-x-executable-symbolic",
                &Rc::downgrade(&self.popups.program),
            );
            self.label.set_text(&state.label);
            let labelled = !broken && !state.label.is_empty();
            self.label.set_visible(labelled);
            // An icon while it has one, or nothing else to show.
            self.icon.set_visible(icon.is_some() || !labelled);
            if state.urgent {
                self.button.add_css_class("urgent");
            } else {
                self.button.remove_css_class("urgent");
            }
        }
        self.button.set_tooltip_text(Some(&self.popups.tooltip()));
        self.popups.show();
    }
}
