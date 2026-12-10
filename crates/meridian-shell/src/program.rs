//! Applets that are programs, as the shell runs them: a process for each
//! place one has, or one for all of them, started again when it ends, whose
//! lines of JSON on its standard output tell what it shows, and to whose
//! standard input go lines telling what is done with it. What it shows is drawn in the shell's own
//! look: an icon, a label and a tooltip, a menu and a card it describes.

use meridian_locale::tr;
use std::{
    cell::{Cell, Ref, RefCell},
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    pin::pin,
    rc::{Rc, Weak},
    time::{Duration, Instant, SystemTime},
};

use futures_util::{AsyncReadExt, AsyncWriteExt};
use meridian_applets::{
    folders,
    program::{Manifest, RESTART_ACTION},
    settings::Kind as SettingKind,
};
use meridian_config::groups;
use meridian_toolkit::{Paint, paint};
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use crate::config;

mod applet;
mod edited;
mod journal;
mod notice;
mod scope;
mod session;

pub use applet::{Applet, Event, Picked, Popup, applet_card, described_menu, gauge};
use journal::ErrorLog;
use scope::Scope;

/// How long it waits to start the program again after each end in a row.
const BACKOFF: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(5)];
const ENDS_TO_BREAK: usize = 3;
const BROKEN_WITHIN: Duration = Duration::from_mins(1);
/// How long a broken one waits to be tried again the first time, as what
/// it needs may not have been there yet, and each time after.
const FIRST_RETRY: Duration = Duration::from_mins(5);
const RETRY: Duration = Duration::from_mins(30);
/// The longest line read from a program; one longer is passed over.
const LONGEST_LINE: usize = 1 << 20;
/// How far apart programs placed together start, those placed as the
/// shell starts among them, so they do not all start up at once.
const STARTED_APART: Duration = Duration::from_millis(100);
const LOGGED_BAD_LINES: usize = 3;
const SHOWN_CHARS: usize = 200;
const CHUNK: usize = 64 * 1024;
/// How many lines wait to be written to a program that reads none, beside
/// its newest settings and the newest value of each slider, which take
/// the place of those before them.
const MAX_WAITING: usize = 64;
const MAX_WIDGETS: usize = 200;
const MAX_ITEMS: usize = 500;
const MAX_CHARS: usize = 4096;

/// The applets enabled that can run, by id: looked for off the main loop,
/// and again whenever which are enabled, or where from, changes, or the
/// files of one enabled from a folder are edited.
pub struct Enabled {
    found: RefCell<HashMap<String, Manifest>>,
    looks: Cell<u64>,
    following: RefCell<Option<config::Following>>,
    changed: Box<dyn Fn()>,
    edits: edited::Edits,
}

impl Enabled {
    pub fn new(changed: impl Fn() + 'static) -> Rc<Self> {
        let enabled = Rc::new(Self {
            found: RefCell::default(),
            looks: Cell::new(0),
            following: RefCell::default(),
            changed: Box::new(changed),
            edits: edited::Edits::default(),
        });
        let weak = Rc::downgrade(&enabled);
        let was = config::get::<groups::Panel>();
        let kept = RefCell::new((was.enabled_applets, was.applet_sources));
        let following = config::follow::<groups::Panel>(move |panel| {
            let now = (panel.enabled_applets, panel.applet_sources);
            if *kept.borrow() != now
                && let Some(enabled) = weak.upgrade()
            {
                kept.replace(now);
                enabled.look();
            }
        });
        enabled.following.replace(Some(following));
        enabled.look();
        enabled
    }

    pub fn get(&self, id: &str) -> Option<Manifest> {
        self.found.borrow().get(id).cloned()
    }

    fn look(self: &Rc<Self>) {
        let look = self.looks.get() + 1;
        self.looks.set(look);
        let weak = Rc::downgrade(self);
        let panel = config::get::<groups::Panel>();
        meridian_loop::spawn(async move {
            let found = meridian_applets::program::runnable(&panel).await;
            if let Some(enabled) = weak.upgrade()
                && enabled.looks.get() == look
            {
                edited::restart_edited(&enabled.edits.take(), &found);
                enabled.found.replace(found);
                enabled.follow_edits();
                (enabled.changed)();
            }
            remove_unused_checkouts(panel).await;
        });
    }
}

thread_local! {
    static RUNNING_FROM: RefCell<HashMap<PathBuf, usize>> = RefCell::default();
    static STARTS: RefCell<Starts> = RefCell::default();
    static SHARED: RefCell<HashMap<PathBuf, Weak<Process>>> = RefCell::default();
    static PROCESSES: RefCell<Vec<Weak<Process>>> = RefCell::default();
}

#[derive(Default)]
struct Starts {
    shown: bool,
    waiting: VecDeque<Weak<Process>>,
    pacing: bool,
}

/// Adds the action `meridian applet restart` runs: the program of the
/// instance it names started again now, as Restart in its menu does; for
/// an applet whose instances share one, that one.
pub fn add_actions(application: &crate::actions::Actions) {
    application.add(RESTART_ACTION, Some("s"), |instance| {
        let Some(instance) = instance.and_then(|instance| String::try_from(instance).ok()) else {
            return;
        };
        let processes: Vec<Rc<Process>> = PROCESSES.with_borrow(|processes| {
            (processes.iter())
                .filter_map(Weak::upgrade)
                .filter(|process| {
                    (process.instances().iter()).any(|program| program.instance == instance)
                })
                .collect()
        });
        for process in processes {
            process.restart();
        }
    });
}

/// Lets the programs placed start, the shell's bar or dock having first
/// shown.
pub fn shell_shown() {
    STARTS.with_borrow_mut(|starts| starts.shown = true);
    start_next();
}

fn start_next() {
    let next = STARTS.with_borrow_mut(|starts| {
        if !starts.shown || starts.pacing {
            return None;
        }
        let next =
            std::iter::from_fn(|| starts.waiting.pop_front()).find_map(|waiting| waiting.upgrade());
        starts.pacing = next.is_some();
        next
    });
    let Some(process) = next else {
        return;
    };
    process.spawn();
    meridian_loop::after(STARTED_APART, || {
        STARTS.with_borrow_mut(|starts| starts.pacing = false);
        start_next();
    })
    .keep();
}

async fn remove_unused_checkouts(panel: groups::Panel) {
    let in_use = |checkout: &Path| {
        RUNNING_FROM
            .with_borrow(|running| running.keys().any(|folder| folder.starts_with(checkout)))
    };
    meridian_applets::sources::remove_unused_checkouts(panel, in_use).await;
}

impl Drop for Enabled {
    fn drop(&mut self) {
        self.edits.stop();
    }
}

/// What the program last said it shows.
#[derive(Debug, Default)]
pub struct State {
    /// An icon name, or the path of a picture.
    pub icon: Option<String>,
    /// A meter drawn under the icon.
    pub gauge: Option<Gauge>,
    pub label: String,
    /// Text as wide as the room kept for the label, so that its figures
    /// changing do not move what is beside it.
    pub label_room: String,
    pub tooltip: String,
    pub urgent: bool,
    pub menu: Vec<Value>,
    pub card: Option<Value>,
    /// Once it ended too often: the last it wrote of what went wrong.
    pub broken: Option<String>,
}

impl State {
    fn merge(&mut self, update: &Map<String, Value>) -> bool {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let mut changed = false;
        for (key, value) in update {
            changed |= match key.as_str() {
                "icon" => {
                    let (icon, gauge) = match value {
                        Value::Object(drawn) => (
                            drawn.get("name").and_then(Value::as_str).map(str::to_owned),
                            Gauge::of(drawn),
                        ),
                        _ => (value.as_str().map(str::to_owned), None),
                    };
                    put(&mut self.icon, icon) | put(&mut self.gauge, gauge)
                }
                "label" => put(&mut self.label, text(value)),
                "label_room" => put(&mut self.label_room, text(value)),
                "tooltip" => put(&mut self.tooltip, text(value)),
                "urgent" => put(&mut self.urgent, value.as_bool().unwrap_or(false)),
                "menu" => put(
                    &mut self.menu,
                    value.as_array().cloned().unwrap_or_default(),
                ),
                "card" => put(&mut self.card, Some(value.clone()).filter(Value::is_object)),
                _ => false,
            };
        }
        changed
    }
}

fn fit(update: &mut Map<String, Value>) -> bool {
    let mut cut = false;
    if let Some(Value::Array(widgets)) = update
        .get_mut("card")
        .and_then(|card| card.get_mut("widgets"))
    {
        cut = widgets.len() > MAX_WIDGETS;
        widgets.truncate(MAX_WIDGETS);
    }
    for value in update.values_mut() {
        cut |= cut_to_size(value);
    }
    cut
}

fn cut_to_size(value: &mut Value) -> bool {
    match value {
        Value::String(text) => match text.char_indices().nth(MAX_CHARS) {
            Some((at, _)) => {
                text.truncate(at);
                true
            }
            None => false,
        },
        Value::Array(items) => {
            let mut cut = items.len() > MAX_ITEMS;
            items.truncate(MAX_ITEMS);
            for item in items {
                cut |= cut_to_size(item);
            }
            cut
        }
        Value::Object(fields) => {
            let mut cut = false;
            for field in fields.values_mut() {
                cut |= cut_to_size(field);
            }
            cut
        }
        _ => false,
    }
}

/// A meter the shell draws under a program's icon: how full it is, and
/// the signal it is drawn in, if any.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gauge {
    pub share: f32,
    pub level: Option<Level>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Success,
    Warning,
    Error,
}

impl Gauge {
    fn of(drawn: &Map<String, Value>) -> Option<Self> {
        let share = drawn
            .get("gauge")
            .and_then(Value::as_f64)
            .filter(|share| share.is_finite())?;
        Some(Self {
            share: share.clamp(0.0, 1.0) as f32,
            level: Level::of(drawn.get("level")),
        })
    }
}

impl Level {
    /// The level `named` names, as a line writes it.
    pub fn of(named: Option<&Value>) -> Option<Self> {
        match named?.as_str()? {
            "success" => Some(Self::Success),
            "warning" => Some(Self::Warning),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    /// What it fills.
    pub fn fill(self) -> Paint {
        match self {
            Self::Success => paint::SUCCESS,
            Self::Warning => paint::WARNING,
            Self::Error => paint::ERROR,
        }
    }

    /// Text and symbols in it.
    pub fn text(self) -> Paint {
        match self {
            Self::Success => paint::SUCCESS_TEXT,
            Self::Warning => paint::WARNING_TEXT,
            Self::Error => paint::ERROR_TEXT,
        }
    }
}

fn put<T: PartialEq>(field: &mut T, value: T) -> bool {
    if *field == value {
        return false;
    }
    *field = value;
    true
}

/// An applet placed: what its program last said it shows there, and what
/// it is told of what is done with it.
pub struct Program {
    process: Rc<Process>,
    instance: String,
    place: &'static str,
    settings: RefCell<Value>,
    state: RefCell<State>,
    card_shown: Cell<bool>,
    visible: Cell<bool>,
    changed: RefCell<Vec<Box<dyn Fn()>>>,
    opening: RefCell<Vec<Box<dyn Fn()>>>,
    /// Its secret settings as the keyring keeps them, by key; whether they
    /// were read since it was placed, for its program to be told its
    /// settings only once they are; and the last time they were asked
    /// for, whose answer alone is taken.
    secrets: RefCell<HashMap<String, Zeroizing<String>>>,
    secrets_read: Cell<bool>,
    secrets_asked: Cell<u64>,
    noticing: Cell<bool>,
}

impl Program {
    /// Runs the applet of `manifest` as `instance`, placed in `place`,
    /// with `settings` sent to it first: in a program of its own started
    /// in its turn, or in the one its instances share.
    pub fn start(
        manifest: Manifest,
        instance: &str,
        place: &'static str,
        settings: Value,
    ) -> Rc<Self> {
        let (process, fresh) = Process::of(manifest, instance);
        let program = Rc::new(Self {
            process: Rc::clone(&process),
            instance: instance.to_owned(),
            place,
            settings: RefCell::new(settings),
            state: RefCell::default(),
            card_shown: Cell::new(false),
            visible: Cell::new(true),
            changed: RefCell::default(),
            opening: RefCell::default(),
            secrets: RefCell::default(),
            secrets_read: Cell::new(true),
            secrets_asked: Cell::new(0),
            noticing: Cell::new(false),
        });
        if !program.secret_marks(&program.settings.borrow()).is_empty() {
            program.secrets_read.set(false);
            program.read_secrets();
        }
        process.instances.borrow_mut().push(Rc::downgrade(&program));
        RUNNING_FROM.with_borrow_mut(|running| {
            *running.entry(process.manifest.folder.clone()).or_default() += 1;
        });
        if fresh {
            STARTS.with_borrow_mut(|starts| starts.waiting.push_back(Rc::downgrade(&process)));
            start_next();
        } else {
            program.introduce();
        }
        program
    }

    pub fn name(&self) -> &str {
        &self.process.manifest.name
    }

    pub fn instance(&self) -> &str {
        &self.instance
    }

    /// "panel" or "dock".
    pub fn place(&self) -> &'static str {
        self.place
    }

    /// The applet's manifest, as it was read when it started.
    pub fn manifest(&self) -> &Manifest {
        &self.process.manifest
    }

    pub fn state(&self) -> Ref<'_, State> {
        self.state.borrow()
    }

    /// The icon it shows, an icon name or the path of a picture: its
    /// manifest's until it names one, and a broken one once it ended too
    /// often.
    pub fn icon(&self) -> String {
        let state = self.state();
        if state.broken.is_some() {
            return "dialog-error-symbolic".to_owned();
        }
        state
            .icon
            .clone()
            .filter(|icon| !icon.is_empty())
            .unwrap_or_else(|| self.process.manifest.icon.clone())
    }

    /// The meter it draws under its icon, unless it is broken.
    pub fn gauge(&self) -> Option<Gauge> {
        let state = self.state();
        state.gauge.filter(|_| state.broken.is_none())
    }

    /// What screen readers call it: its name, and the label it shows.
    pub fn accessible_name(&self) -> String {
        let state = self.state();
        spoken(self.name(), &state.label, state.broken.is_some())
    }

    /// What it says while the pointer rests on it.
    pub fn tooltip(&self) -> String {
        let state = self.state();
        match &state.broken {
            Some(error) if error.is_empty() => {
                tr!("applet-stopped-working", applet = self.name())
            }
            Some(error) => tr!(
                "applet-stopped-working-error",
                applet = self.name(),
                error = error
            ),
            None if state.tooltip.is_empty() => self.name().to_owned(),
            None => state.tooltip.clone(),
        }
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

    /// Has `open` run whenever its card or menu is asked to open.
    pub fn connect_opening(&self, open: impl Fn() + 'static) {
        self.opening.borrow_mut().push(Box::new(open));
    }

    fn ask_open(&self) {
        for open in self.opening.borrow().iter() {
            open();
        }
    }

    fn notify_soon(self: &Rc<Self>) {
        if self.noticing.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        meridian_loop::idle(move || {
            if let Some(program) = weak.upgrade() {
                program.noticing.set(false);
                program.notify();
            }
        });
    }

    /// Tells it what its settings are now, as `panel` keeps them, unless
    /// it was told so already.
    pub fn take_settings(self: &Rc<Self>, panel: &groups::Panel) {
        let settings = meridian_applets::settings::json(&meridian_applets::settings::values(
            panel,
            &self.instance,
            &self.process.manifest.settings,
        ));
        if *self.settings.borrow() == settings {
            return;
        }
        let kept_again = self.secret_marks(&settings) != self.secret_marks(&self.settings.borrow());
        self.settings.replace(settings);
        // Told once what the keyring keeps now is read.
        if kept_again {
            self.read_secrets();
        } else {
            self.send(&self.settings_event());
        }
    }

    fn secret_marks(&self, settings: &Value) -> Vec<String> {
        self.process
            .manifest
            .settings
            .iter()
            .filter(|setting| setting.kind == SettingKind::Secret)
            .filter_map(|setting| settings.get(&setting.key)?.as_str())
            .filter(|marked| !marked.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn read_secrets(self: &Rc<Self>) {
        let asked = self.secrets_asked.get() + 1;
        self.secrets_asked.set(asked);
        let (weak, instance) = (Rc::downgrade(self), self.instance.clone());
        meridian_loop::spawn(async move {
            let read = meridian_applets::secrets::read(&instance).await;
            let Some(program) = weak
                .upgrade()
                .filter(|program| program.secrets_asked.get() == asked)
            else {
                return;
            };
            let read = read.unwrap_or_else(|error| {
                tracing::warn!("the secrets of {instance} could not be read: {error}");
                HashMap::new()
            });
            program.secrets.replace(read);
            let process = &program.process;
            if program.secrets_read.replace(true) {
                program.send(&program.settings_event());
            } else if process.held.replace(false) {
                process.spawn();
            } else if process.process.borrow().is_some() {
                program.introduce();
            }
        });
    }

    fn settings_event(&self) -> Value {
        let mut settings = self.settings.borrow().clone();
        let secrets = self.secrets.borrow();
        for setting in &self.process.manifest.settings {
            if setting.kind == SettingKind::Secret {
                let secret = secrets
                    .get(&setting.key)
                    .map_or("", |secret| secret.as_str());
                settings[&setting.key] = json!(secret);
            }
        }
        let mut event = json!({"event": "settings", "settings": settings});
        if self.process.manifest.shared {
            event["place"] = json!(self.place);
        }
        event
    }

    fn introduce(&self) {
        if !self.secrets_read.get() {
            return;
        }
        self.send(&self.settings_event());
        if self.card_shown.get() {
            self.send(&json!({"event": "opened"}));
        }
        if !self.visible.get() {
            self.tell_visible();
        }
    }

    /// Takes in whether a panel or the dock shows it in sight, telling a
    /// program written for the second protocol as that changes.
    pub fn set_visible(&self, visible: bool) {
        if self.visible.replace(visible) != visible {
            self.tell_visible();
        }
    }

    fn tell_visible(&self) {
        if self.process.manifest.protocol >= 2 {
            self.send(&json!({"event": "visible", "visible": self.visible.get()}));
        }
    }

    /// Tells it its card shows, or no longer does.
    pub fn card_shown(&self, shown: bool) {
        self.card_shown.set(shown);
        self.send(&json!({"event": if shown { "opened" } else { "closed" }}));
    }

    /// Starts its program again now, broken or not, as Restart in its
    /// menu asks.
    pub fn restart(&self) {
        self.process.restart();
    }

    /// Writes `event` to its program, as a line, after those before it,
    /// saying which instance it is about when the program runs for all of
    /// them; while the program is not running, nothing is kept for it.
    pub fn send(&self, event: &Value) {
        if self.process.manifest.shared {
            let mut event = event.clone();
            event["instance"] = json!(self.instance);
            self.process.send(&event);
        } else {
            self.process.send(event);
        }
    }
}

struct Process {
    manifest: Manifest,
    name: String,
    instances: RefCell<Vec<Weak<Program>>>,
    process: RefCell<Option<Running>>,
    scope: RefCell<Option<Scope>>,
    queue: RefCell<Waiting>,
    writing: Cell<bool>,
    ends: RefCell<Vec<Instant>>,
    /// When it last started, and how many times it was left broken since
    /// it last ran a while.
    started: Cell<Option<Instant>>,
    breaks: Cell<u32>,
    error: RefCell<String>,
    error_log: ErrorLog,
    /// How many lines it wrote that are no JSON objects since it started.
    bad_lines: Cell<usize>,
    /// Whether what it showed was cut since it started.
    cut: Cell<bool>,
    restart: RefCell<Option<meridian_loop::Source>>,
    held: Cell<bool>,
    saved: Cell<Option<SystemTime>>,
}

impl Process {
    fn of(manifest: Manifest, instance: &str) -> (Rc<Self>, bool) {
        if !manifest.shared {
            return (Self::new(manifest, instance.to_owned()), true);
        }
        let folder = manifest.folder.clone();
        // One running from a manifest edited since goes once its last
        // instance is started again from the new one.
        if let Some(process) = SHARED
            .with_borrow(|shared| shared.get(&folder).and_then(Weak::upgrade))
            .filter(|process| process.manifest == manifest)
        {
            return (process, false);
        }
        let name = manifest.id.clone();
        let process = Self::new(manifest, name);
        SHARED.with_borrow_mut(|shared| {
            shared.retain(|_, process| process.strong_count() > 0);
            shared.insert(folder, Rc::downgrade(&process));
        });
        (process, true)
    }

    fn new(manifest: Manifest, name: String) -> Rc<Self> {
        let process = Rc::new(Self {
            manifest,
            name,
            instances: RefCell::default(),
            process: RefCell::default(),
            scope: RefCell::default(),
            queue: RefCell::default(),
            writing: Cell::new(false),
            ends: RefCell::default(),
            started: Cell::new(None),
            breaks: Cell::new(0),
            error: RefCell::default(),
            error_log: ErrorLog::default(),
            bad_lines: Cell::new(0),
            cut: Cell::new(false),
            restart: RefCell::default(),
            held: Cell::new(false),
            saved: Cell::new(None),
        });
        PROCESSES.with_borrow_mut(|processes| {
            processes.retain(|process| process.strong_count() > 0);
            processes.push(Rc::downgrade(&process));
        });
        process
    }

    fn instances(&self) -> Vec<Rc<Program>> {
        self.instances
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .collect()
    }

    fn spawn(self: &Rc<Self>) {
        if self
            .instances()
            .iter()
            .any(|program| !program.secrets_read.get())
        {
            self.held.set(true);
            return;
        }
        let scope = Scope::new();
        let command = scope.as_ref().map_or_else(
            || vec![self.manifest.exec.clone().into_os_string()],
            |scope| scope.command(&self.name, &self.manifest.exec),
        );
        let mut launcher = async_process::Command::new(&command[0]);
        launcher
            .args(&command[1..])
            .current_dir(&self.manifest.folder)
            .stdin(async_process::Stdio::piped())
            .stdout(async_process::Stdio::piped())
            .stderr(async_process::Stdio::piped())
            .kill_on_drop(true);
        if !self.manifest.shared
            && let Some(program) = self.instances().first()
        {
            launcher.env("MERIDIAN_APPLET_INSTANCE", &program.instance);
            launcher.env("MERIDIAN_APPLET_PLACE", program.place);
        }
        match folders::make(&self.name) {
            Ok(made) => {
                for (variable, folder) in folders::VARIABLES.iter().zip(made) {
                    launcher.env(variable, folder);
                }
            }
            Err(error) => tracing::warn!("no folders of its own for {}: {error}", self.name),
        }
        let mut process = match launcher.spawn() {
            Ok(process) => process,
            Err(error) => {
                self.error.replace(error.to_string());
                self.ended();
                return;
            }
        };
        self.queue.borrow_mut().clear();
        self.writing.set(false);
        self.bad_lines.set(0);
        self.cut.set(false);
        self.started.set(Some(Instant::now()));
        self.saved.set(edited::saved(&self.manifest));
        self.read_lines(&mut process);
        let input = Rc::new(RefCell::new(process.stdin.take()));
        let (stop, stopped) = async_channel::bounded::<()>(1);
        let (weak, waited) = (Rc::downgrade(self), Rc::clone(&input));
        meridian_loop::spawn(async move {
            let ended = {
                let ended = async {
                    let _ = process.status().await;
                    true
                };
                let stopped = async {
                    let _ = stopped.recv().await;
                    false
                };
                futures_util::future::select(pin!(ended), pin!(stopped))
                    .await
                    .factor_first()
                    .0
            };
            // Stopped, it is killed as it is dropped here.
            drop(process);
            if ended
                && let Some(running) = weak.upgrade()
                && running.is_current_input(&waited)
            {
                running.process.replace(None);
                running.scope.replace(None);
                running.ended();
            }
        });
        self.process.replace(Some(Running { _stop: stop, input }));
        self.scope.replace(scope);
        if self.manifest.protocol >= 2 {
            self.send(&json!({
                "event": "hello",
                "protocol": meridian_applets::program::PROTOCOL,
                "features": meridian_applets::program::FEATURES,
            }));
        }
        for program in self.instances() {
            program.introduce();
        }
        if self.manifest.protocol >= 2 {
            for event in session::as_it_is(tell_all) {
                self.send(&event);
            }
        }
    }

    fn read_lines(self: &Rc<Self>, process: &mut async_process::Child) {
        if let Some(stdout) = process.stdout.take() {
            let (mut lines, weak) = (Lines::new(stdout, &self.name), Rc::downgrade(self));
            meridian_loop::spawn(async move {
                while let Some(line) = lines.next().await {
                    let Some(running) = weak.upgrade() else {
                        break;
                    };
                    running.take_in(&line);
                }
            });
        }
        if let Some(stderr) = process.stderr.take() {
            let (mut lines, weak) = (Lines::new(stderr, &self.name), Rc::downgrade(self));
            meridian_loop::spawn(async move {
                while let Some(line) = lines.next().await {
                    let Some(running) = weak.upgrade() else {
                        break;
                    };
                    if !line.trim().is_empty() {
                        running.error_log.log(&running.name, line.trim_end());
                        running
                            .error
                            .replace(cut(line.trim(), SHOWN_CHARS).to_owned());
                    }
                }
            });
        }
    }

    fn take_in(&self, line: &str) {
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Object(mut update)) => {
                if fit(&mut update) && !self.cut.replace(true) {
                    tracing::warn!(
                        "applet {} shows more than the shell takes; the rest is cut",
                        self.name
                    );
                }
                let named = update.remove("instance").filter(|_| self.manifest.shared);
                let meant_for = |program: &Program| {
                    named
                        .as_ref()
                        .is_none_or(|named| named.as_str() == Some(program.instance.as_str()))
                };
                // Posted once, for all the instances it is meant for.
                if let Some(Value::Object(notice)) = update.remove("notify")
                    && let Some(program) = self
                        .instances()
                        .into_iter()
                        .find(|program| meant_for(program))
                {
                    notice::post(&program, &notice);
                }
                for program in self.instances() {
                    if meant_for(&program) && program.state.borrow_mut().merge(&update) {
                        program.notify_soon();
                    }
                }
            }
            Ok(_) => self.bad_line("a line that is no object", line),
            Err(error) => self.bad_line(&error.to_string(), line),
        }
    }

    fn bad_line(&self, why: &str, line: &str) {
        let count = self.bad_lines.get() + 1;
        self.bad_lines.set(count);
        if count <= LOGGED_BAD_LINES {
            let shown = cut(line, SHOWN_CHARS);
            tracing::warn!("applet {}: {why}: {shown}", self.name);
        } else if count == LOGGED_BAD_LINES + 1 {
            tracing::warn!(
                "applet {}: more lines that are no JSON objects, not logged",
                self.name
            );
        }
    }

    fn show_broken(&self, broken: Option<&str>) {
        for program in self.instances() {
            program.state.borrow_mut().broken = broken.map(str::to_owned);
            program.notify();
        }
    }

    fn ended(self: &Rc<Self>) {
        let now = Instant::now();
        if self
            .started
            .get()
            .is_some_and(|started| now.duration_since(started) >= BROKEN_WITHIN)
        {
            self.breaks.set(0);
        }
        let ends = {
            let mut ends = self.ends.borrow_mut();
            ends.retain(|end| now.duration_since(*end) < BROKEN_WITHIN);
            ends.push(now);
            ends.len()
        };
        if ends >= ENDS_TO_BREAK {
            let error = self.error.borrow().clone();
            tracing::warn!("applet {} keeps ending, the last error: {error}", self.name);
            self.show_broken(Some(&error));
            let breaks = self.breaks.get();
            self.breaks.set(breaks + 1);
            self.start_after(if breaks == 0 { FIRST_RETRY } else { RETRY });
            return;
        }
        self.start_after(BACKOFF[(ends - 1).min(BACKOFF.len() - 1)]);
    }

    fn start_after(self: &Rc<Self>, wait: Duration) {
        let weak = Rc::downgrade(self);
        let restart = meridian_loop::after(wait, move || {
            if let Some(process) = weak.upgrade() {
                process.restart.replace(None);
                process.show_broken(None);
                process.spawn();
            }
        });
        self.restart.replace(Some(restart));
    }

    fn restart(self: &Rc<Self>) {
        self.restart.take();
        self.ends.borrow_mut().clear();
        self.breaks.set(0);
        self.process.take();
        self.scope.replace(None);
        self.show_broken(None);
        self.spawn();
    }

    fn is_current_input(&self, input: &Rc<RefCell<Option<async_process::ChildStdin>>>) -> bool {
        self.process
            .borrow()
            .as_ref()
            .is_some_and(|now| Rc::ptr_eq(&now.input, input))
    }

    fn send(self: &Rc<Self>, event: &Value) {
        let Some(input) = (self.process.borrow().as_ref()).map(|running| Rc::clone(&running.input))
        else {
            return;
        };
        if !self.queue.borrow_mut().push(event) {
            tracing::warn!(
                "applet {} reads nothing it is told; what it is told is left out",
                self.name
            );
        }
        if self.writing.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            loop {
                let Some(process) = weak.upgrade() else {
                    return;
                };
                if !process.is_current_input(&input) {
                    return;
                }
                let Some(line) = process.queue.borrow_mut().pop() else {
                    process.writing.set(false);
                    return;
                };
                drop(process);
                // Out of its cell while it is written to, and back after.
                let Some(mut stdin) = input.take() else {
                    return;
                };
                let written = stdin.write_all(line.as_bytes()).await;
                input.replace(Some(stdin));
                if written.is_err() {
                    if let Some(process) = weak.upgrade()
                        && process.is_current_input(&input)
                    {
                        process.writing.set(false);
                    }
                    return;
                }
            }
        });
    }
}

fn tell_all(event: &Value) {
    let processes: Vec<Rc<Process>> =
        PROCESSES.with_borrow(|processes| processes.iter().filter_map(Weak::upgrade).collect());
    for process in processes {
        if process.manifest.protocol >= 2 {
            process.send(event);
        }
    }
}

struct Running {
    _stop: async_channel::Sender<()>,
    input: Rc<RefCell<Option<async_process::ChildStdin>>>,
}

#[derive(Default)]
struct Waiting {
    lines: VecDeque<(Option<String>, String)>,
    /// Whether one was left out since it started.
    full: bool,
}

impl Waiting {
    fn push(&mut self, event: &Value) -> bool {
        let stands_in = stands_in(event);
        if stands_in.is_some() {
            self.lines.retain(|(waiting, _)| *waiting != stands_in);
        } else if self.lines.len() >= MAX_WAITING {
            return std::mem::replace(&mut self.full, true);
        }
        self.lines.push_back((stands_in, format!("{event}\n")));
        true
    }

    fn pop(&mut self) -> Option<String> {
        self.lines.pop_front().map(|(_, line)| line)
    }

    fn clear(&mut self) {
        self.lines.clear();
        self.full = false;
    }
}

/// What `event` tells all of, so that a later one makes it stale: the
/// settings of an instance, or the value of one of its sliders.
fn stands_in(event: &Value) -> Option<String> {
    match event["event"].as_str()? {
        "settings" => Some(format!("settings {}", event["instance"])),
        "card" if event.get("value").is_some() => {
            Some(format!("value {} {}", event["instance"], event["id"]))
        }
        _ => None,
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.process
            .instances
            .borrow_mut()
            .retain(|program| program.strong_count() > 0);
        // A program going on for its other instances stops showing it.
        if self.process.manifest.shared && !self.process.instances.borrow().is_empty() {
            self.process
                .send(&json!({"event": "removed", "instance": self.instance}));
        }
        let last = RUNNING_FROM.with_borrow_mut(|running| {
            let folder = &self.process.manifest.folder;
            let count = running.get_mut(folder).map(|count| {
                *count -= 1;
                *count
            });
            if count == Some(0) {
                running.remove(folder);
            }
            count == Some(0)
        });
        // What an update moved it from may be left unused.
        if last {
            let panel = config::get::<groups::Panel>();
            meridian_loop::spawn(remove_unused_checkouts(panel));
        }
    }
}

fn cut(text: &str, most: usize) -> &str {
    text.char_indices()
        .nth(most)
        .map_or(text, |(at, _)| &text[..at])
}

fn spoken(name: &str, label: &str, broken: bool) -> String {
    if label.is_empty() || broken {
        name.to_owned()
    } else {
        tr!("applet-label", applet = name, label = label)
    }
}

/// The lines a program writes, not held up by bytes that are no UTF-8,
/// each read up to [`LONGEST_LINE`]: one longer is passed over, so that a
/// program writing without end cannot fill the shell's memory.
struct Lines<R> {
    stream: R,
    instance: String,
    read: Vec<u8>,
    searched: usize,
    skipping: bool,
}

impl<R: futures_util::AsyncRead + Unpin> Lines<R> {
    fn new(stream: R, instance: &str) -> Self {
        Self {
            stream,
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
            // What is read is often there at once, a thread having read it
            // ahead: the loop runs what waits, drawing first, before more,
            // so that a program writing without a pause cannot keep the
            // shell from drawing; its pipe fills and holds it back instead.
            meridian_loop::yield_now().await;
            let mut chunk = vec![0; CHUNK];
            let read = self.stream.read(&mut chunk).await.ok()?;
            let chunk = &chunk[..read];
            if chunk.is_empty() {
                let last = std::mem::take(&mut self.read);
                return (!last.is_empty() && !self.skipping)
                    .then(|| String::from_utf8_lossy(&last).into_owned());
            }
            self.read.extend_from_slice(chunk);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, path::PathBuf, rc::Rc};

    use async_process::{Command, Stdio};
    use futures_util::AsyncReadExt;
    use meridian_applets::{Place, program::Manifest};
    use serde_json::{Value, json};

    use super::{
        Gauge, Level, MAX_CHARS, MAX_ITEMS, MAX_WIDGETS, Process, Running, State, Waiting, fit,
        spoken,
    };

    fn test_process() -> Rc<Process> {
        Process::new(
            Manifest {
                id: "test/applet".to_owned(),
                name: "Test".to_owned(),
                description: String::new(),
                icon: String::new(),
                exec: PathBuf::from("/bin/true"),
                places: vec![Place::Panel],
                shared: false,
                protocol: 2,
                folder: PathBuf::from("/tmp"),
                settings: Vec::new(),
            },
            "test/applet".to_owned(),
        )
    }

    fn attach_child(
        process: &Process,
        child: &mut async_process::Child,
    ) -> Rc<RefCell<Option<async_process::ChildStdin>>> {
        let (stop, _stopped) = async_channel::bounded::<()>(1);
        let input = Rc::new(RefCell::new(child.stdin.take()));
        process.process.replace(Some(Running {
            _stop: stop,
            input: Rc::clone(&input),
        }));
        process.queue.borrow_mut().clear();
        process.writing.set(false);
        input
    }

    #[test]
    fn screen_readers_hear_an_applet_s_name_and_its_label() {
        assert_eq!(spoken("Uptime", "", false), "Uptime");
        assert_eq!(spoken("Uptime", "3 days", false), "Uptime: 3 days");
        assert_eq!(spoken("Uptime", "3 days", true), "Uptime");
    }

    #[test]
    fn what_a_program_shows_is_cut_to_the_most_the_shell_takes() {
        let long = "é".repeat(MAX_CHARS + 10);
        let mut items: Vec<_> = (0..MAX_ITEMS + 10)
            .map(|item| json!({"id": item.to_string()}))
            .collect();
        items[0]["label"] = json!(long);
        let widgets: Vec<_> = (0..MAX_WIDGETS + 10)
            .map(|_| json!({"type": "list", "items": items}))
            .collect();
        let mut update = json!({
            "label": long,
            "menu": [{"label": "More", "submenu": items}],
            "card": {"widgets": widgets},
        });
        let update = update.as_object_mut().expect("an object");
        assert!(fit(update));
        let chars =
            |value: &serde_json::Value| value.as_str().map_or(0, |text| text.chars().count());
        assert_eq!(chars(&update["label"]), MAX_CHARS);
        let submenu = update["menu"][0]["submenu"].as_array().expect("a submenu");
        assert_eq!(submenu.len(), MAX_ITEMS);
        assert_eq!(chars(&submenu[0]["label"]), MAX_CHARS);
        let widgets = update["card"]["widgets"].as_array().expect("widgets");
        assert_eq!(widgets.len(), MAX_WIDGETS);
        assert_eq!(
            widgets[0]["items"].as_array().map(Vec::len),
            Some(MAX_ITEMS)
        );
        assert!(!fit(update));
    }

    #[test]
    fn a_slider_s_newest_value_stands_in_for_those_before() {
        let mut waiting = Waiting::default();
        for value in [0.1, 0.2, 0.3] {
            assert!(waiting.push(&json!({"event": "card", "id": "volume", "value": value})));
            assert!(waiting.push(&json!({"event": "card", "id": "bass", "value": value / 2.0})));
        }
        assert!(waiting.push(&json!({"event": "card", "id": "go"})));
        let lines: Vec<String> = std::iter::from_fn(|| waiting.pop()).collect();
        assert_eq!(
            lines,
            [
                "{\"event\":\"card\",\"id\":\"volume\",\"value\":0.3}\n",
                "{\"event\":\"card\",\"id\":\"bass\",\"value\":0.15}\n",
                "{\"event\":\"card\",\"id\":\"go\"}\n",
            ]
        );
    }

    #[test]
    fn a_line_saying_what_shows_already_changes_nothing() {
        let mut state = State::default();
        let line = json!({"label": "18°", "menu": [{"id": "refresh"}], "card": {"widgets": []}});
        let update = line.as_object().expect("an object");
        assert!(state.merge(update));
        assert!(!state.merge(update));
        assert!(state.merge(json!({"label": "19°"}).as_object().expect("an object")));
    }

    #[test]
    fn a_gauge_is_kept_from_empty_to_full() {
        let mut state = State::default();
        let mut shown = |icon: Value| {
            state.merge(json!({ "icon": icon }).as_object().expect("an object"));
            (state.icon.clone(), state.gauge)
        };
        let full = shown(json!({"name": "disk-symbolic", "gauge": 1.7, "level": "warning"}));
        assert_eq!(
            full,
            (
                Some("disk-symbolic".to_owned()),
                Some(Gauge {
                    share: 1.0,
                    level: Some(Level::Warning),
                })
            )
        );
        let unknown = shown(json!({"name": "disk-symbolic", "gauge": -1, "level": "loud"}));
        assert_eq!(
            unknown.1,
            Some(Gauge {
                share: 0.0,
                level: None,
            })
        );
        assert_eq!(shown(json!({"name": "disk-symbolic"})).1, None);
        assert_eq!(shown(json!("disk-symbolic")).1, None);
    }

    #[test]
    fn a_stale_writer_does_not_steal_events_from_a_restarted_process() {
        let mut running = meridian_loop::Loop::new().expect("a loop");
        let process = test_process();

        let mut first = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("first cat");
        let mut first_out = first.stdout.take().expect("first stdout");
        let _ = attach_child(&process, &mut first);
        process.send(&json!({"event": "stale"}));

        let mut second = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("second cat");
        let mut second_out = second.stdout.take().expect("second stdout");
        let _ = attach_child(&process, &mut second);
        process.send(&json!({"event": "hello"}));

        running.turn_until(|| !process.writing.get() && process.queue.borrow().lines.is_empty());
        process.process.take();
        drop(process);

        let (seen_first, seen_second) = zbus::block_on(async {
            let mut a = String::new();
            let mut b = String::new();
            first_out.read_to_string(&mut a).await.expect("first read");
            second_out
                .read_to_string(&mut b)
                .await
                .expect("second read");
            (a, b)
        });
        assert!(
            seen_first.is_empty(),
            "stale child received restarted events: {seen_first:?}"
        );
        assert_eq!(seen_second, "{\"event\":\"hello\"}\n");
    }

    #[test]
    fn a_stale_writer_error_does_not_clear_writing_for_a_restarted_process() {
        let mut running = meridian_loop::Loop::new().expect("a loop");
        let process = test_process();
        let fill = json!({"event": "fill", "data": "x".repeat(512 * 1024)});

        let mut first = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("first sleep");
        let first_input = attach_child(&process, &mut first);
        process.send(&fill);
        running.turn_until(|| first_input.borrow().is_none());

        let mut second = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("second sleep");
        let second_input = attach_child(&process, &mut second);
        process.send(&fill);
        running.turn_until(|| second_input.borrow().is_none());

        let _ = first.kill();
        let _ = zbus::block_on(first.status());
        running.turn_until(|| first_input.borrow().is_some());

        assert!(
            process.writing.get(),
            "stale writer error cleared writing flag while restarted writer was active"
        );
        let _ = second.kill();
        let _ = zbus::block_on(second.status());
    }
}
