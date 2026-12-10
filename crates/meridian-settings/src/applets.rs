//! The applets on the panel and in the dock: the panel's layout of every
//! display, or of one with a layout of its own, and the dock's layout, in
//! their three lanes; applets added, taken off, and dragged between lanes.

use meridian_locale::tr;
use std::{path::PathBuf, rc::Rc, time::Duration};

use meridian_applets::{
    EVERY_DISPLAY, Lane, Place, Placement,
    program::{self, Found, ManifestError, Unreadable},
    settings::{self as applet_settings, AppletValue, Kind as SettingKind, Setting},
    sources,
};
use meridian_config::{Group, groups};
use meridian_toolkit::{
    Align, Answer, Insets, MenuItem, Paint, Reorder, ReorderDrop, ReorderEvent, ReorderItem,
    ReorderTarget, Secret, Sender, Side, Steps, Timer, View, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, card_list, color_chooser, column, combo_row, dialog, drag_handle,
    empty, entry, entry_row, hex, icon, label, list_row, menu, overlay, paint, parse_hex, picture,
    row, section, sections, spin_row, style::DISABLED, switch_row, toggle_group,
};

use crate::{
    config,
    date_time::{describe_zone, time_zones, zones_dialog},
    rows::row_button,
    window::{Asked, Message as Shown, Reply, Ui},
};
use meridian_toolkit::files;

/// How long the folders programs are put in stay unchanged before they
/// are looked in again: copying an applet in changes them many times.
const SETTLED: Duration = Duration::from_millis(300);
const DIALOG_WIDTH: f32 = 420.0;
const GROUPS_SPACING: f32 = 24.0;

/// Whose applets: the panel's or the dock's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Panel,
    Dock,
}

impl Owner {
    fn place(self) -> Place {
        match self {
            Self::Panel => Place::Panel,
            Self::Dock => Place::Dock,
        }
    }
}

#[derive(Clone)]
pub enum Message {
    Found(u64, Rc<[Found]>, Rc<[Unreadable]>),
    /// A folder applets are put in changed, and once it settled.
    Changed,
    Settled(u64),
    /// The list of applets to add, for a lane of the panel.
    Pick(Option<Lane>),
    /// An applet picked to add: its kind, and the source of a program.
    Picked(String, Option<String>),
    /// A program enabled: its kind, from a source.
    Enable(String, String),
    Place(String),
    Remove(String),
    /// An instance moved a place up, or down, in its lane, or past its
    /// end into the next.
    Step(String, bool),
    /// An instance moved to the end of a lane of the panel, by its index.
    ToLane(String, usize),
    /// An instance moved from the panel to the dock, or from the dock to
    /// the panel, its settings with it.
    MoveOver(String),
    /// A program's approval taken back, once asked and once answered.
    Revoke(String),
    RevokeNow(String),
    Reset,
    ResetNow,
    Settings(String),
    /// A setting of an instance set.
    Set(String, String, AppletValue),
    Color(String, String),
    Zones(String, String),
    /// A secret setting of an instance to be typed, by its name; the one
    /// typed, to be kept in the keyring; and the one kept to be deleted.
    AskSecret(String, String, String),
    KeepSecret(String, String, Secret),
    ClearSecret(String, String),
    Listed(Rc<[String]>),
    Search(String),
    Close,
    /// The display whose layout is shown, by its place in the list.
    Display(usize),
    OwnLayout(bool),
    Reorder(ReorderEvent<String>),
}

enum Open {
    Picker,
    Settings(String),
    Color {
        instance: String,
        key: String,
    },
    Zones {
        instance: String,
        key: String,
        search: String,
    },
}

#[derive(Clone)]
struct Offered {
    id: String,
    name: String,
    description: String,
    icon: String,
    once: bool,
    program: Option<Found>,
    settings: Vec<Setting>,
}

impl Offered {
    fn source(&self) -> Option<&str> {
        self.program.as_ref().map(|found| found.source.as_str())
    }
}

pub struct Applets {
    owner: Owner,
    sender: Sender<Shown>,
    found: Rc<[Found]>,
    unreadable: Rc<[Unreadable]>,
    looks: u64,
    settled: u64,
    settling: Option<Timer>,
    following: Option<meridian_toolkit::Task>,
    shown: bool,
    open: Option<Open>,
    lane: Option<Lane>,
    zones: Option<Rc<[String]>>,
    display: usize,
    reorder: Reorder<String>,
}

impl Applets {
    pub fn new(owner: Owner, sender: &Sender<Shown>) -> Self {
        Self {
            owner,
            sender: sender.clone(),
            found: Rc::from([]),
            unreadable: Rc::from([]),
            looks: 0,
            settled: 0,
            settling: None,
            following: None,
            shown: false,
            open: None,
            lane: None,
            zones: None,
            display: 0,
            reorder: Reorder::new(),
        }
    }

    /// Hears that its page shows, or no longer does: the folders are
    /// watched only while it does, and looked in again as it comes back.
    pub fn showing(&mut self, shown: bool) {
        if std::mem::replace(&mut self.shown, shown) == shown {
            return;
        }
        if shown {
            self.look();
            self.watch();
        } else {
            self.following = None;
        }
    }

    fn told(&self, message: Message) -> Shown {
        Shown::Applets(self.owner, message)
    }

    fn look(&mut self) {
        self.looks += 1;
        let panel = config::get::<groups::Panel>();
        let (sender, owner, look) = (self.sender.clone(), self.owner, self.looks);
        meridian_loop::spawn(async move {
            let (found, unreadable) = program::found(&panel).await;
            let found = Message::Found(look, found.into(), unreadable.into());
            sender.send(Shown::Applets(owner, found));
        });
    }

    fn watch(&mut self) {
        let roots: Vec<PathBuf> = std::iter::once(program::local_folder())
            .chain(
                sources::sources(&config::get())
                    .into_iter()
                    .filter(|source| source.kind == sources::Kind::Folder)
                    .map(|source| source.folder()),
            )
            .collect();
        let (sender, owner) = (self.sender.clone(), self.owner);
        self.following = Some(self.sender.spawn(async move {
            let folders = meridian_loop::off_thread(move || with_subfolders(roots))
                .await
                .unwrap_or_default();
            match meridian_files::Watch::new() {
                Ok(mut watch) => {
                    for folder in &folders {
                        let _ = watch.folder(folder);
                    }
                    while watch.next().await.is_ok() {
                        sender.send(Shown::Applets(owner, Message::Changed));
                    }
                }
                Err(error) => tracing::warn!("the applets' folders are not followed: {error}"),
            }
            std::future::pending().await
        }));
    }

    fn offered(&self, place: Place) -> Vec<Offered> {
        let built_ins = meridian_applets::BUILT_INS
            .iter()
            .filter(|built_in| built_in.places.contains(&place))
            .map(|built_in| Offered {
                id: built_in.id.to_owned(),
                name: built_in.name(),
                description: built_in.description(),
                icon: built_in.icon.to_owned(),
                once: built_in.once,
                program: None,
                settings: applet_settings::built_in(built_in.id),
            });
        let programs = self
            .found
            .iter()
            .filter(|found| found.manifest.places.contains(&place))
            .map(|found| Offered {
                id: found.manifest.id.clone(),
                name: found.manifest.name.clone(),
                description: found.manifest.description.clone(),
                icon: found.manifest.icon.clone(),
                once: false,
                settings: found.manifest.settings.clone(),
                program: Some(found.clone()),
            });
        built_ins.chain(programs).collect()
    }

    fn offered_as(&self, kind: &str) -> Option<Offered> {
        let enabled_from = program::enabled(&config::get())
            .remove(kind)
            .map(|(source, _)| source);
        let offered: Vec<Offered> = [Place::Panel, Place::Dock]
            .into_iter()
            .flat_map(|place| self.offered(place))
            .filter(|offered| offered.id == kind)
            .collect();
        let from_enabled = offered
            .iter()
            .position(|offered| offered.source() == enabled_from.as_deref());
        offered.into_iter().nth(from_enabled.unwrap_or(0))
    }

    fn displays(ui: &Ui) -> Vec<(String, String)> {
        std::iter::once((EVERY_DISPLAY.to_owned(), tr!("all-displays")))
            .chain(ui.outputs().iter().map(|output| {
                let description = if output.description.is_empty() {
                    output.name.clone()
                } else {
                    output.description.clone()
                };
                (
                    output.name.clone(),
                    format!("{description} ({})", output.name),
                )
            }))
            .collect()
    }

    fn connector(&self, ui: &Ui) -> String {
        Self::displays(ui)
            .into_iter()
            .nth(self.display)
            .map(|(connector, _)| connector)
            .unwrap_or_default()
    }

    fn has_own_layout(panel: &groups::Panel, connector: &str) -> bool {
        meridian_applets::layouts(panel).contains_key(connector)
    }

    fn layout(panel: &groups::Panel, connector: &str) -> (String, Vec<Placement>) {
        let kept = if Self::has_own_layout(panel, connector) {
            connector.to_owned()
        } else {
            EVERY_DISPLAY.to_owned()
        };
        let placements = meridian_applets::layout(panel, &kept);
        (kept, placements)
    }

    fn placed(&self, connector: &str) -> Vec<(usize, String)> {
        match self.owner {
            Owner::Panel => Self::layout(&config::get(), connector)
                .1
                .into_iter()
                .map(|placement| (placement.lane.index(), placement.instance))
                .collect(),
            Owner::Dock => meridian_applets::dock_layout(&config::get())
                .into_iter()
                .map(|placement| (placement.lane.index(), placement.instance))
                .collect(),
        }
    }

    fn keep(&self, connector: &str, placed: Vec<(usize, String)>) {
        match self.owner {
            Owner::Panel => {
                let placements: Vec<Placement> = placed
                    .into_iter()
                    .map(|(group, instance)| Placement::new(Lane::ALL[group], &instance))
                    .collect();
                let connector = connector.to_owned();
                config::change::<groups::Panel>(move |panel| {
                    let (kept, _) = Self::layout(panel, &connector);
                    meridian_applets::set_layout(panel, &kept, &placements);
                });
            }
            Owner::Dock => {
                let placements: Vec<Placement> = placed
                    .into_iter()
                    .map(|(group, instance)| Placement::new(Lane::ALL[group], &instance))
                    .collect();
                let applets = meridian_applets::dock_layout_to(&placements);
                config::change::<groups::Dock>(|dock| dock.applets = applets);
            }
        }
    }

    fn change(&self, ui: &Ui, change: impl FnOnce(&mut Vec<(usize, String)>)) {
        let connector = self.connector(ui);
        let mut placed = self.placed(&connector);
        change(&mut placed);
        self.keep(&connector, placed);
    }

    fn keep_own_layout(&self, ui: &Ui, own: bool) {
        let connector = self.connector(ui);
        if connector.is_empty() || own == Self::has_own_layout(&config::get(), &connector) {
            return;
        }
        config::change::<groups::Panel>(move |panel| {
            let mut layouts = meridian_applets::layouts(panel);
            if own {
                let every = layouts.get(EVERY_DISPLAY).cloned().unwrap_or_default();
                layouts.insert(connector, every);
            } else {
                layouts.remove(&connector);
            }
            panel.layouts = meridian_applets::layouts_to(&layouts);
        });
        Self::disable_unplaced();
    }

    fn reset(&self, ui: &Ui) {
        match self.owner {
            Owner::Panel => {
                let connector = self.connector(ui);
                config::change::<groups::Panel>(move |panel| {
                    let (kept, _) = Self::layout(panel, &connector);
                    let others = panel.layouts.keys().any(|display| display != EVERY_DISPLAY);
                    // With no display laid out on its own, the panel goes
                    // back to following this device's layout.
                    if kept == EVERY_DISPLAY && !others {
                        panel.layouts =
                            groups::Panel::default_on(meridian_device::current()).layouts;
                    } else {
                        meridian_applets::set_layout(
                            panel,
                            &kept,
                            &meridian_applets::default_layout(),
                        );
                    }
                });
            }
            Owner::Dock => {
                let applets = groups::Dock::default_on(meridian_device::current()).applets;
                config::change::<groups::Dock>(|dock| dock.applets = applets);
            }
        }
    }

    fn forget_unplaced(instance: &str) {
        let (dock, instance) = (config::get::<groups::Dock>(), instance.to_owned());
        config::change::<groups::Panel>(move |panel| {
            if !meridian_applets::placed_anywhere(panel, &dock, |placed| placed == instance) {
                applet_settings::forget(panel, &instance);
            }
        });
    }

    /// Moves `instance` from the panel to the end of the dock, or from
    /// the dock to the end of the panel every display without a layout of
    /// its own shows. Placed nowhere else, it goes on as it is; otherwise
    /// it goes over as another instance, its settings and secrets copied.
    fn move_over(&self, ui: &Ui, instance: &str) {
        self.change(ui, |placed| placed.retain(|(_, kept)| kept != instance));
        let kind = meridian_applets::kind(instance);
        let mut anywhere = meridian_applets::instances_anywhere(&config::get(), &config::get());
        let moved = if anywhere.iter().any(|placed| placed == instance) {
            let named = meridian_applets::new_instance(kind, anywhere.iter().map(String::as_str));
            anywhere.push(named.clone());
            copy_settings(instance, &named);
            named
        } else {
            instance.to_owned()
        };
        match self.owner {
            Owner::Panel => {
                let mut placements = meridian_applets::dock_layout(&config::get());
                placements.push(Placement::new(Lane::Center, &moved));
                let applets = meridian_applets::dock_layout_to(&placements);
                config::change::<groups::Dock>(|dock| dock.applets = applets);
            }
            Owner::Dock => config::change::<groups::Panel>(move |panel| {
                let mut placements = meridian_applets::layout(panel, EVERY_DISPLAY);
                placements.push(Placement::new(Lane::End, &moved));
                meridian_applets::set_layout(panel, EVERY_DISPLAY, &placements);
            }),
        }
    }

    fn disable_unplaced() {
        let dock = config::get::<groups::Dock>();
        config::change::<groups::Panel>(move |panel| program::disable_unplaced(panel, &dock));
    }

    fn found_as_enabled(&self, id: &str) -> Option<Found> {
        let (source, _) = program::enabled(&config::get()).remove(id)?;
        self.found
            .iter()
            .find(|found| found.manifest.id == id && found.source == source)
            .cloned()
    }

    fn ask_secret(&self, instance: &str, key: &str, name: &str) {
        let (owner, instance, key) = (self.owner, instance.to_owned(), key.to_owned());
        self.sender.send(Shown::Ask(Rc::new(Asked {
            field: Some(String::new()),
            secret: true,
            ..Asked::new(
                name.to_owned(),
                tr!("it-is-kept-in-your-keyring"),
                vec![
                    Reply::close(tr!("cancel")),
                    Reply::with_text(tr!("save"), Answer::Suggested, move |secret| {
                        Shown::Applets(
                            owner,
                            Message::KeepSecret(
                                instance.clone(),
                                key.clone(),
                                Secret::from(secret),
                            ),
                        )
                    }),
                ],
            )
        })));
    }

    fn keep_secret(&self, instance: &str, key: &str, secret: Option<Secret>) {
        let (sender, instance, key) = (self.sender.clone(), instance.to_owned(), key.to_owned());
        let label = tr!(
            "applet-setting-key-of-instance",
            key = &key,
            instance = &instance
        );
        meridian_loop::spawn(async move {
            let (kept, mark) = match &secret {
                Some(secret) => (
                    meridian_applets::secrets::store(&instance, &key, &label, secret.as_str())
                        .await,
                    applet_settings::secret_kept(),
                ),
                None => (
                    meridian_applets::secrets::delete(&instance, Some(&key)).await,
                    AppletValue::Text(String::new()),
                ),
            };
            match kept {
                Ok(()) => config::change::<groups::Panel>(move |panel| {
                    applet_settings::set(panel, &instance, &key, &mark);
                }),
                Err(error) => sender.send(Shown::Ask(Rc::new(Asked::failure(
                    if secret.is_some() {
                        tr!("the-keyring-could-not-keep-it")
                    } else {
                        tr!("could-not-clear-secret")
                    },
                    error.to_string(),
                )))),
            }
        });
    }

    fn place(&self, ui: &Ui, kind: &str) {
        let lane = self.lane.map_or(0, Lane::index);
        let anywhere = meridian_applets::instances_anywhere(&config::get(), &config::get());
        self.change(ui, |placed| {
            // Named as no instance on any display or in the dock is, whose
            // settings it would share.
            let instance = meridian_applets::new_instance(
                kind,
                placed
                    .iter()
                    .map(|(_, instance)| instance.as_str())
                    .chain(anywhere.iter().map(String::as_str)),
            );
            let at = placed
                .iter()
                .rposition(|(group, _)| *group == lane)
                .map_or(placed.len(), |last| last + 1);
            placed.insert(at, (lane, instance));
        });
    }

    fn reorder_groups(&self, ui: &Ui) -> Vec<Vec<ReorderItem<String>>> {
        let connector = self.connector(ui);
        let editable = self.owner == Owner::Dock
            || connector.is_empty()
            || Self::has_own_layout(&config::get(), &connector);
        let mut groups: Vec<Vec<ReorderItem<String>>> =
            (0..Lane::ALL.len()).map(|_| Vec::new()).collect();
        for (group, instance) in self.placed(&connector) {
            if let Some(items) = groups.get_mut(group) {
                items.push(if editable {
                    ReorderItem::movable(instance)
                } else {
                    ReorderItem::pinned(instance)
                });
            }
        }
        groups
    }

    fn move_to(&self, ui: &Ui, instance: String, group: usize, at: usize) {
        self.change(ui, |placed| {
            placed.retain(|(_, kept)| *kept != instance);
            let mut seen = 0;
            let to = placed
                .iter()
                .position(|(kept, _)| {
                    if *kept == group {
                        seen += 1;
                        seen > at
                    } else {
                        false
                    }
                })
                .or_else(|| {
                    placed
                        .iter()
                        .rposition(|(kept, _)| *kept == group)
                        .map(|last| last + 1)
                })
                .unwrap_or_else(|| {
                    placed
                        .iter()
                        .position(|(kept, _)| *kept > group)
                        .unwrap_or(placed.len())
                });
            placed.insert(to, (group, instance));
        });
    }

    pub fn update(&mut self, ui: &Ui, message: &Shown) {
        let message = match message {
            Shown::Applets(owner, message) if *owner == self.owner => message,
            Shown::Escape if self.open.is_some() => &Message::Close,
            _ => return,
        };
        match message {
            Message::Found(look, found, unreadable) => {
                if *look == self.looks {
                    self.found = Rc::clone(found);
                    self.unreadable = Rc::clone(unreadable);
                }
            }
            Message::Changed => {
                self.settled += 1;
                self.settling = Some(
                    self.sender
                        .after(SETTLED, self.told(Message::Settled(self.settled))),
                );
            }
            Message::Settled(settled) => {
                if *settled == self.settled {
                    self.settling = None;
                    self.look();
                    if self.shown {
                        self.watch();
                    }
                }
            }
            Message::Pick(lane) => {
                self.lane = *lane;
                self.open = Some(Open::Picker);
                self.look();
            }
            Message::Picked(kind, source) => {
                self.open = None;
                self.picked(ui, kind, source.as_deref());
            }
            Message::Enable(kind, source) => self.enable(kind, source),
            Message::Place(kind) => self.place(ui, kind),
            Message::Remove(instance) => {
                self.change(ui, |placed| placed.retain(|(_, kept)| kept != instance));
                Self::forget_unplaced(instance);
                Self::disable_unplaced();
            }
            Message::Step(instance, up) => {
                let groups = Lane::ALL.len();
                self.change(ui, |placed| step(placed, groups, instance, *up));
            }
            Message::ToLane(instance, lane) => self.move_to_lane(ui, instance, *lane),
            Message::MoveOver(instance) => self.move_over(ui, instance),
            Message::Revoke(id) => self.confirm_revoke(id),
            Message::RevokeNow(id) => Self::revoke_now(id),
            Message::Reset => self.confirm_reset(),
            Message::ResetNow => {
                self.reset(ui);
                Self::disable_unplaced();
            }
            Message::Settings(instance) => self.open = Some(Open::Settings(instance.clone())),
            Message::AskSecret(instance, key, name) => self.ask_secret(instance, key, name),
            Message::KeepSecret(instance, key, secret) => {
                self.keep_secret(instance, key, Some(secret.clone()));
            }
            Message::ClearSecret(instance, key) => self.keep_secret(instance, key, None),
            Message::Set(instance, key, value) => self.apply_setting(instance, key, value),
            Message::Color(instance, key) => {
                self.open = Some(Open::Color {
                    instance: instance.clone(),
                    key: key.clone(),
                });
            }
            Message::Zones(instance, key) => self.open_zones(instance, key),
            Message::Listed(zones) => self.zones = Some(Rc::clone(zones)),
            Message::Search(text) => {
                if let Some(Open::Zones { search, .. }) = &mut self.open {
                    search.clone_from(text);
                }
            }
            Message::Close => self.close_dialog(),
            Message::Display(at) => self.display = *at,
            Message::OwnLayout(own) => self.keep_own_layout(ui, *own),
            Message::Reorder(event) => self.apply_reorder(ui, event),
        }
    }

    fn move_to_lane(&self, ui: &Ui, instance: &str, lane: usize) {
        self.change(ui, |placed| {
            if let Some(at) = placed.iter().position(|(_, kept)| kept == instance) {
                let (_, moved) = placed.remove(at);
                let end = placed
                    .iter()
                    .rposition(|(group, _)| *group <= lane)
                    .map_or(0, |last| last + 1);
                placed.insert(end, (lane, moved));
            }
        });
    }

    fn confirm_revoke(&self, id: &str) {
        let name = self
            .found_as_enabled(id)
            .map_or_else(|| id.to_owned(), |found| found.manifest.name);
        self.sender.send(Shown::Ask(Rc::new(Asked::new(
            tr!("revoke-applet", applet = &name),
            tr!("it-stops-running-and-is-taken"),
            vec![
                Reply::close(tr!("cancel")),
                Reply::new(
                    tr!("revoke"),
                    Answer::Destructive,
                    self.told(Message::RevokeNow(id.to_owned())),
                ),
            ],
        ))));
    }

    fn revoke_now(id: &str) {
        meridian_applets::folders::delete(id);
        let docked = config::get::<groups::Dock>();
        let mut dock = docked.clone();
        meridian_applets::take_off_everywhere(&mut config::get::<groups::Panel>(), &mut dock, id);
        let revoked = id.to_owned();
        config::change::<groups::Panel>(move |panel| {
            program::set_enabled(panel, &revoked, None);
            let mut dock = docked.clone();
            for instance in meridian_applets::take_off_everywhere(panel, &mut dock, &revoked) {
                applet_settings::forget(panel, &instance);
            }
        });
        config::change::<groups::Dock>(move |kept| kept.applets = dock.applets);
    }

    fn confirm_reset(&self) {
        self.sender.send(Shown::Ask(Rc::new(Asked::new(
            tr!("reset-the-applets"),
            tr!("the-default-applets-go-back-in"),
            vec![
                Reply::close(tr!("cancel")),
                Reply::new(
                    tr!("reset"),
                    Answer::Destructive,
                    self.told(Message::ResetNow),
                ),
            ],
        ))));
    }

    fn apply_setting(&mut self, instance: &str, key: &str, value: &AppletValue) {
        let (set, key, value) = (instance.to_owned(), key.to_owned(), value.clone());
        config::change::<groups::Panel>(move |panel| {
            applet_settings::set(panel, &set, &key, &value);
        });
        match &self.open {
            Some(Open::Color { instance, key }) => {
                self.sender.send(Shown::Undraft(color_draft(key)));
                self.open = Some(Open::Settings(instance.clone()));
            }
            Some(Open::Zones { instance, .. }) => {
                self.open = Some(Open::Settings(instance.clone()));
            }
            _ => {}
        }
    }

    fn open_zones(&mut self, instance: &str, key: &str) {
        self.open = Some(Open::Zones {
            instance: instance.to_owned(),
            key: key.to_owned(),
            search: String::new(),
        });
        if self.zones.is_none() {
            let (sender, owner) = (self.sender.clone(), self.owner);
            meridian_loop::spawn(async move {
                if let Some(zones) = time_zones().await {
                    sender.send(Shown::Applets(owner, Message::Listed(zones)));
                }
            });
        }
    }

    fn close_dialog(&mut self) {
        self.open = match self.open.take() {
            Some(Open::Color { instance, key }) => {
                self.sender.send(Shown::Undraft(color_draft(&key)));
                Some(Open::Settings(instance))
            }
            Some(Open::Zones { instance, .. }) => Some(Open::Settings(instance)),
            _ => None,
        };
    }

    fn apply_reorder(&mut self, ui: &Ui, event: &ReorderEvent<String>) {
        let groups = self.reorder_groups(ui);
        if let Some(ReorderDrop {
            item: instance,
            target: ReorderTarget::Slot { group, index: at },
            ..
        }) = self.reorder.update(event, &groups)
        {
            self.move_to(ui, instance, group, at);
        }
    }

    fn picked(&self, ui: &Ui, kind: &str, source: Option<&str>) {
        let Some(offered) = self
            .offered(self.owner.place())
            .into_iter()
            .find(|offered| offered.id == kind && offered.source() == source)
        else {
            return;
        };
        let approved = program::enabled(&config::get()).remove(&offered.id);
        let to_enable = offered.program.as_ref().filter(|found| {
            approved
                .as_ref()
                .is_none_or(|approved| *approved != (found.source.clone(), found.commit.clone()))
        });
        let Some(found) = to_enable else {
            self.place(ui, kind);
            return;
        };
        let location = sources::sources(&config::get())
            .into_iter()
            .find(|source| source.name == found.source)
            .map(|source| source.location);
        let body = match location {
            Some(location) if !found.commit.is_empty() => tr!(
                "it-is-a-program-from-repository",
                repository = &location,
                commit = sources::Commit::short(&found.commit)
            ),
            _ => tr!(
                "it-is-a-program-in-folder",
                folder = &found.manifest.folder.display().to_string()
            ),
        };
        let body = if approved.is_some_and(|(from, _)| from != found.source) {
            format!("{body}\n\n{}", tr!("it-runs-from-another-source-now"))
        } else {
            body
        };
        self.sender.send(Shown::Ask(Rc::new(Asked::new(
            tr!("run-applet", applet = &found.manifest.name),
            body,
            vec![
                Reply::close(tr!("cancel")),
                Reply::new(
                    tr!("enable"),
                    Answer::Suggested,
                    self.told(Message::Enable(kind.to_owned(), found.source.clone())),
                ),
            ],
        ))));
    }

    fn enable(&self, kind: &str, source: &str) {
        let Some(found) = self
            .found
            .iter()
            .find(|found| found.manifest.id == kind && found.source == source)
            .cloned()
        else {
            return;
        };
        let (sender, owner, kind) = (self.sender.clone(), self.owner, kind.to_owned());
        meridian_loop::spawn(async move {
            if !found.commit.is_empty()
                && let Err(error) = sources::check_out(
                    &sources::clone_folder(&found.source),
                    &found.commit,
                    &sources::checkout_folder(&found.source, &found.commit),
                )
                .await
            {
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    tr!("could-not-enable-the-applet"),
                    error.to_string(),
                ))));
                return;
            }
            let enabled = kind.clone();
            config::change::<groups::Panel>(move |panel| {
                program::set_enabled(panel, &enabled, Some((&found.source, &found.commit)));
            });
            sender.send(Shown::Applets(owner, Message::Place(kind)));
        });
    }

    /// One reorderable card per lane.
    pub fn lane_cards(&self, ui: &Ui) -> Vec<View<Shown>> {
        let connector = self.connector(ui);
        let editable = self.owner == Owner::Dock
            || connector.is_empty()
            || Self::has_own_layout(&config::get(), &connector);
        let mut by_lane: Vec<Vec<(String, View<Shown>)>> =
            (0..Lane::ALL.len()).map(|_| Vec::new()).collect();
        for (group, instance) in self.placed(&connector) {
            if let Some(rows) = by_lane.get_mut(group) {
                let menu = ui
                    .is_open(&menu_id(&instance))
                    .then(|| self.row_menu(ui, &instance));
                let row = self.row(&instance, editable, menu);
                rows.push((instance, row));
            }
        }
        let owner = self.owner;
        by_lane
            .into_iter()
            .enumerate()
            .map(|(lane, rows)| {
                self.reorder.card(lane, rows, move |e| {
                    Shown::Applets(owner, Message::Reorder(e))
                })
            })
            .collect()
    }

    /// The row dragged, elevated over the window.
    pub fn lifted(&self) -> Option<View<Shown>> {
        self.reorder
            .lifted(|instance| self.row(instance, true, None))
    }

    fn row_menu(&self, ui: &Ui, instance: &str) -> View<Shown> {
        let item = |label: String, message: Message| {
            MenuItem::new(
                label,
                Shown::Both(Rc::from([Shown::Dismiss, self.told(message)])),
            )
        };
        let placed = self.placed(&self.connector(ui));
        let at = placed.iter().position(|(_, kept)| kept == instance);
        let lane = at.map(|at| placed[at].0);
        let in_lane = |range: &[(usize, String)]| {
            lane.is_some_and(|lane| range.iter().any(|(kept, _)| *kept == lane))
        };
        let first = at.is_none_or(|at| lane == Some(0) && !in_lane(&placed[..at]));
        let last =
            at.is_none_or(|at| lane == Some(Lane::ALL.len() - 1) && !in_lane(&placed[at + 1..]));
        let mut sections = Vec::new();
        if self.has_settings(instance) {
            sections.push(vec![item(
                tr!("settings"),
                Message::Settings(instance.to_owned()),
            )]);
        }
        sections.push(vec![
            item(tr!("move-up"), Message::Step(instance.to_owned(), true)).enabled(!first),
            item(tr!("move-down"), Message::Step(instance.to_owned(), false)).enabled(!last),
        ]);
        let lanes = [
            tr!("move-to-start"),
            tr!("move-to-centre"),
            tr!("move-to-end"),
        ];
        sections.push(
            lanes
                .into_iter()
                .enumerate()
                .map(|(index, label)| {
                    item(label, Message::ToLane(instance.to_owned(), index))
                        .enabled(lane != Some(index))
                })
                .collect(),
        );
        let (other, label) = match self.owner {
            Owner::Panel => (Place::Dock, tr!("move-to-dock")),
            Owner::Dock => (Place::Panel, tr!("move-to-panel")),
        };
        if self.fits_in(other, instance) {
            sections.push(vec![item(label, Message::MoveOver(instance.to_owned()))]);
        }
        menu(sections)
    }

    fn fits_in(&self, place: Place, instance: &str) -> bool {
        let kind = meridian_applets::kind(instance);
        let Some(offered) = self
            .offered(place)
            .into_iter()
            .find(|offered| offered.id == kind)
        else {
            return false;
        };
        let there = match place {
            Place::Panel => meridian_applets::layouts(&config::get())
                .values()
                .flatten()
                .any(|placement| placement.kind() == kind),
            Place::Dock => meridian_applets::dock_applets(&config::get())
                .iter()
                .any(|placed| meridian_applets::kind(placed) == kind),
        };
        !(offered.once && there)
    }

    fn has_settings(&self, instance: &str) -> bool {
        self.offered_as(meridian_applets::kind(instance))
            .is_some_and(|offered| {
                !offered.settings.is_empty()
                    || ["window", "show-apps", "apps", "minimized"].contains(&offered.id.as_str())
            })
    }

    fn row(&self, instance: &str, editable: bool, menu: Option<View<Shown>>) -> View<Shown> {
        let kind = meridian_applets::kind(instance);
        let offered = self.offered_as(kind);
        let title = offered
            .as_ref()
            .map_or_else(|| kind.to_owned(), |offered| offered.name.clone());
        let subtitle = offered
            .as_ref()
            .map_or_else(|| tr!("not-found"), |offered| offered.description.clone());
        let mut prefixes: Vec<View<_>> = vec![drag_handle()];
        if let Some(offered) = &offered {
            prefixes.push(applet_icon(&offered.icon));
        }
        let mut more = row_button(
            "view-more-symbolic",
            &tr!("menu"),
            Shown::Open(menu_id(instance)),
        );
        if let Some(menu) = menu {
            more = more
                .popover(Side::Bottom, menu)
                .on_popover_dismissed(Shown::Dismiss);
        }
        let remove = row_button(
            "list-remove-symbolic",
            &tr!("remove"),
            self.told(Message::Remove(instance.to_owned())),
        );
        let row = list_row(title)
            .subtitle(subtitle)
            .prefixes(prefixes)
            .suffix(more)
            .suffix(remove);
        let row = if editable {
            row.shortcut(
                "<Alt>Up",
                self.told(Message::Step(instance.to_owned(), true)),
            )
            .shortcut(
                "<Alt>Down",
                self.told(Message::Step(instance.to_owned(), false)),
            )
        } else {
            row.enabled(false).opacity(DISABLED)
        };
        row.key(instance.to_owned()).into()
    }

    /// The programs approved to run, each with Revoke; none while there
    /// are none.
    pub fn approved_group(&self) -> Option<View<Shown>> {
        let mut approved: Vec<(String, String, String, String)> = program::enabled(&config::get())
            .into_iter()
            .map(|(id, (source, commit))| {
                let found = (self.found.iter())
                    .find(|found| found.manifest.id == id && found.source == source);
                let (name, icon_name) = found.map_or_else(
                    || (id.clone(), "application-x-executable-symbolic".to_owned()),
                    |found| (found.manifest.name.clone(), found.manifest.icon.clone()),
                );
                let from = if source == program::LOCAL_SOURCE {
                    tr!("from-your-applets-folder")
                } else if commit.is_empty() {
                    tr!("from-source", source = &source)
                } else {
                    tr!(
                        "from-source-at-commit",
                        source = &source,
                        commit = sources::Commit::short(&commit)
                    )
                };
                (name, from, icon_name, id)
            })
            .collect();
        if approved.is_empty() {
            return None;
        }
        approved.sort();
        let revoke = tr!("revoke");
        let rows = approved.into_iter().map(|(name, from, icon_name, id)| {
            let button = flat_button(
                None,
                Some(revoke.clone()),
                &revoke,
                self.told(Message::Revoke(id.clone())),
            );
            list_row(name)
                .subtitle(from)
                .prefix(applet_icon(&icon_name))
                .suffix(button)
                .key(id)
        });
        Some(
            section(tr!("approved-applets"))
                .description(tr!("programs-you-allowed-to-run-placing"))
                .contents(Some(card_list(rows)))
                .key("approved")
                .into(),
        )
    }

    /// The groups of applets stacked together.
    pub fn area(groups: Vec<View<Shown>>) -> View<Shown> {
        column(groups)
            .spacing(GROUPS_SPACING)
            .key("applets-area")
            .into()
    }

    /// The display row and whether it has applets of its own, while there
    /// is more than one display.
    pub fn display_group(&self, ui: &Ui) -> Option<View<Shown>> {
        let displays = Self::displays(ui);
        if displays.len() <= 2 {
            return None;
        }
        let labels: Vec<String> = displays.iter().map(|(_, label)| label.clone()).collect();
        let owner = self.owner;
        let mut rows = vec![View::from(
            combo_row(
                tr!("display"),
                &labels,
                self.display.min(labels.len() - 1),
                move |at| Shown::Applets(owner, Message::Display(at)),
            )
            .key("display"),
        )];
        let connector = self.connector(ui);
        if !connector.is_empty() {
            let own = Self::has_own_layout(&config::get(), &connector);
            rows.push(
                switch_row(
                    tr!("applets-of-its-own"),
                    own,
                    self.told(Message::OwnLayout(!own)),
                )
                .subtitle(tr!("otherwise-it-has-those-of-every"))
                .key("own")
                .into(),
            );
        }
        Some(section("").rows(rows).key("applets-display").into())
    }

    /// The button resetting the applets to those out of the box.
    pub fn reset_button(&self) -> View<Shown> {
        flat_button(
            None,
            Some(tr!("reset-to-defaults")),
            "",
            self.told(Message::Reset),
        )
        .key("reset")
    }

    /// The button adding an applet to `lane`, or to the dock.
    pub fn add_button(&self, lane: Option<Lane>) -> View<Shown> {
        flat_button(
            Some("list-add-symbolic"),
            None,
            &tr!("add-applet"),
            self.told(Message::Pick(lane)),
        )
        .key(("add", lane.map(Lane::index)))
    }

    pub fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        match self.open.as_ref()? {
            Open::Picker => Some(self.picker(ui)),
            Open::Settings(instance) => self.settings_dialog(ui, instance),
            Open::Color { instance, key } => {
                let current = applet_value(instance, key)
                    .and_then(|value| value.as_str().and_then(parse_hex));
                let id = color_draft(key);
                let text = ui
                    .draft(&id)
                    .map_or_else(|| current.map(hex).unwrap_or_default(), str::to_owned);
                let (instance, key, owner) = (instance.clone(), key.clone(), self.owner);
                let (edited_id, picked_id, closed_id) = (id.clone(), id.clone(), id);
                Some(color_chooser(
                    tr!("choose-a-color"),
                    current,
                    &text,
                    move |text| Shown::Draft(edited_id.clone(), text),
                    move |color| {
                        Shown::Both(Rc::from([
                            Shown::Undraft(picked_id.clone()),
                            Shown::Applets(
                                owner,
                                Message::Set(
                                    instance.clone(),
                                    key.clone(),
                                    AppletValue::Text(hex(color)),
                                ),
                            ),
                        ]))
                    },
                    Shown::Both(Rc::from([
                        Shown::Undraft(closed_id),
                        self.told(Message::Close),
                    ])),
                ))
            }
            Open::Zones {
                instance,
                key,
                search,
            } => {
                let (instance, key, owner) = (instance.clone(), key.clone(), self.owner);
                Some(zones_dialog(
                    tr!("time-zone"),
                    self.zones.as_deref(),
                    search,
                    move |text| Shown::Applets(owner, Message::Search(text)),
                    move |zone| {
                        Shown::Applets(
                            owner,
                            Message::Set(instance.clone(), key.clone(), AppletValue::Text(zone)),
                        )
                    },
                    self.told(Message::Close),
                ))
            }
        }
    }

    fn picker(&self, ui: &Ui) -> View<Shown> {
        let placed: Vec<String> = self
            .placed(&self.connector(ui))
            .into_iter()
            .map(|(_, instance)| meridian_applets::kind(&instance).to_owned())
            .collect();
        let all = self.offered(self.owner.place());
        let rows = all.iter().map(|offered| {
            let taken = offered.once && placed.contains(&offered.id);
            let elsewhere = offered.source().is_some_and(|source| {
                all.iter()
                    .any(|other| other.id == offered.id && other.source() != Some(source))
            });
            let subtitle = match offered.source() {
                _ if taken => tr!("placed-already"),
                Some(program::LOCAL_SOURCE) if elsewhere => tr!("from-your-applets-folder"),
                Some(source) if elsewhere => tr!("from-source", source = source),
                _ => offered.description.clone(),
            };
            let picked = Message::Picked(offered.id.clone(), offered.source().map(str::to_owned));
            let row = list_row(offered.name.clone())
                .subtitle(subtitle)
                .prefix(applet_icon(&offered.icon))
                .on_press_maybe((!taken).then(|| self.told(picked)));
            let row = if taken { row.opacity(DISABLED) } else { row };
            View::from(row.key((&offered.id, offered.source())))
        });
        // Listed for their authors to see why, and not to be picked.
        let unreadable = self.unreadable.iter().map(|unreadable| {
            let folder = &unreadable.folder;
            let name = folder.file_name().map_or_else(
                || folder.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            let warning = icon("dialog-warning-symbolic", 16.0).foreground(paint::WARNING_TEXT);
            list_row(name)
                .subtitle(unread_because(&unreadable.error))
                .prefix(warning)
                .key(("unreadable", folder.display().to_string()))
                .into()
        });
        let rows: Vec<View<Shown>> = rows.chain(unreadable).collect();
        let content = sections([card_list(rows)])
            .scrolled()
            .max_content_size(ui.dialog_room());
        dialog(tr!("add-applet"), self.told(Message::Close), content)
            .width(DIALOG_WIDTH)
            .into()
    }

    fn settings_dialog(&self, ui: &Ui, instance: &str) -> Option<View<Shown>> {
        let offered = self.offered_as(meridian_applets::kind(instance))?;
        let mut rows = Vec::new();
        match offered.id.as_str() {
            "window" => {
                rows.push(config::switch::<groups::Panel>(
                    |panel| &mut panel.window_icon,
                    "window-icon",
                    tr!("show-the-icon"),
                    "",
                ));
                rows.push(config::choices::<groups::Panel, _>(
                    |panel| &mut panel.window_label,
                    "window-label",
                    tr!("name-it-by"),
                    "",
                    vec![
                        (groups::WindowLabel::Title, tr!("its-title")),
                        (groups::WindowLabel::AppName, tr!("its-app")),
                        (groups::WindowLabel::None, tr!("nothing")),
                    ],
                ));
            }
            "show-apps" => rows.push(launcher_icon_row()),
            "apps" => rows.push(config::switch::<groups::Dock>(
                |dock| &mut dock.show_running_apps,
                "show-running-apps",
                tr!("show-running-apps"),
                tr!("apps-with-windows-open-join-the"),
            )),
            "minimized" => rows.push(config::switch::<groups::Dock>(
                |dock| &mut dock.hide_minimized_apps,
                "hide-minimized-apps",
                tr!("hide-their-apps"),
                tr!("apps-that-cannot-open-another-window"),
            )),
            _ => {}
        }
        let values = applet_settings::values(&config::get(), instance, &offered.settings);
        for (setting, (_, value)) in offered.settings.iter().zip(values) {
            rows.push(self.setting_row(ui, instance, setting, &value));
        }
        let content = sections([card_list(rows)])
            .scrolled()
            .max_content_size(ui.dialog_room());
        Some(
            dialog(offered.name, self.told(Message::Close), content)
                .width(DIALOG_WIDTH)
                .into(),
        )
    }

    fn setting_row(
        &self,
        ui: &Ui,
        instance: &str,
        setting: &Setting,
        value: &AppletValue,
    ) -> View<Shown> {
        let owner = self.owner;
        let (instance, key) = (instance.to_owned(), setting.key.clone());
        let set: Rc<dyn Fn(AppletValue) -> Shown> = {
            let (instance, key) = (instance.clone(), key.clone());
            Rc::new(move |value: AppletValue| {
                Shown::Applets(owner, Message::Set(instance.clone(), key.clone(), value))
            })
        };
        let text = value.as_str().unwrap_or_default().to_owned();
        let row = match &setting.kind {
            SettingKind::Text => text_setting_row(ui, &instance, &key, setting, &text, &set),
            SettingKind::Switch => {
                let on = value.as_bool().unwrap_or(false);
                switch_row(setting.name.clone(), on, set(AppletValue::Switch(!on))).into()
            }
            SettingKind::Number(least, most) => {
                let number = value.as_number().unwrap_or(*least);
                View::from(spin_row(
                    setting.name.clone(),
                    f64::from(number),
                    Steps::new(f64::from(*least), f64::from(*most), 1.0),
                    move |number| set(AppletValue::Number(number.round() as i32)),
                ))
            }
            SettingKind::Choice(choices) => {
                choice_setting_row(setting, choices, &text, Rc::clone(&set))
            }
            SettingKind::Color => self.color_setting_row(&instance, &key, setting, &text),
            SettingKind::File { folder, filters } => {
                self.file_setting_row(setting, *folder, filters, text, set)
            }
            SettingKind::Secret => self.secret_setting_row(&instance, &key, setting, &text),
            SettingKind::TimeZone => {
                self.time_zone_setting_row(&instance, &key, setting, &text, &set)
            }
        };
        row.key(key)
    }

    fn color_setting_row(
        &self,
        instance: &str,
        key: &str,
        setting: &Setting,
        text: &str,
    ) -> View<Shown> {
        let color = parse_hex(text);
        let swatch = empty()
            .min_size(24.0, 24.0)
            .radius(6.0)
            .background(color.map_or([0.0; 4], meridian_toolkit::color_of))
            .border(1.0, Paint::Foreground(0.15))
            .align(Align::Center, Align::Center);
        list_row(setting.name.clone())
            .suffix(swatch)
            .on_press(self.told(Message::Color(instance.to_owned(), key.to_owned())))
            .into()
    }

    fn file_setting_row(
        &self,
        setting: &Setting,
        folder: bool,
        filters: &[String],
        text: String,
        set: Rc<dyn Fn(AppletValue) -> Shown>,
    ) -> View<Shown> {
        let (sender, title) = (self.sender.clone(), setting.name.clone());
        let filters = filters.to_vec();
        let clear = (!text.is_empty()).then(|| {
            row_button(
                "edit-clear-symbolic",
                &tr!("clear"),
                set(AppletValue::Text(String::new())),
            )
        });
        let pressed = Shown::Choose(Rc::new(move || {
            let (sender, title, set) = (sender.clone(), title.clone(), Rc::clone(&set));
            let filters = filters.clone();
            meridian_loop::spawn(async move {
                let patterns: Vec<&str> = filters.iter().map(String::as_str).collect();
                let named = [(title.as_str(), patterns.as_slice())];
                let chosen = files::open(files::Asked {
                    title: &title,
                    folder,
                    multiple: false,
                    filters: if patterns.is_empty() { &[] } else { &named },
                })
                .await;
                match chosen {
                    Ok(paths) => {
                        if let Some(path) = paths.first() {
                            sender.send(set(AppletValue::Text(path.display().to_string())));
                        }
                    }
                    Err(error) => tracing::warn!("no file chosen: {error}"),
                }
            });
        }));
        list_row(setting.name.clone())
            .subtitle(text)
            .suffixes(clear)
            .on_press(pressed)
            .into()
    }

    fn secret_setting_row(
        &self,
        instance: &str,
        key: &str,
        setting: &Setting,
        text: &str,
    ) -> View<Shown> {
        let described = if text.is_empty() {
            tr!("not-set")
        } else {
            tr!("kept-in-the-keyring")
        };
        let clear = (!text.is_empty()).then(|| {
            row_button(
                "edit-clear-symbolic",
                &tr!("clear"),
                self.told(Message::ClearSecret(instance.to_owned(), key.to_owned())),
            )
        });
        let asked = Message::AskSecret(instance.to_owned(), key.to_owned(), setting.name.clone());
        list_row(setting.name.clone())
            .subtitle(described)
            .suffixes(clear)
            .on_press(self.told(asked))
            .into()
    }

    fn time_zone_setting_row(
        &self,
        instance: &str,
        key: &str,
        setting: &Setting,
        text: &str,
        set: &Rc<dyn Fn(AppletValue) -> Shown>,
    ) -> View<Shown> {
        let described = if text.is_empty() {
            tr!("the-local-time")
        } else {
            describe_zone(text)
        };
        let local = (!text.is_empty()).then(|| {
            row_button(
                "edit-undo-symbolic",
                &tr!("the-local-time"),
                set(AppletValue::Text(String::new())),
            )
        });
        list_row(setting.name.clone())
            .subtitle(described)
            .suffixes(local)
            .on_press(self.told(Message::Zones(instance.to_owned(), key.to_owned())))
            .into()
    }
}

fn text_setting_row(
    ui: &Ui,
    instance: &str,
    key: &str,
    setting: &Setting,
    text: &str,
    set: &Rc<dyn Fn(AppletValue) -> Shown>,
) -> View<Shown> {
    let id = format!("applet:{instance}:{key}");
    let shown = ui.draft(&id).map_or_else(|| text.to_owned(), str::to_owned);
    let applied = Shown::Both(Rc::from([
        set(AppletValue::Text(shown.clone())),
        Shown::Undraft(id.clone()),
    ]));
    let edited = id.clone();
    let field = entry(&shown)
        .on_input(move |text| Shown::Draft(edited.clone(), text))
        .on_submit(applied.clone())
        .align(Align::Fill, Align::Center);
    let apply =
        (shown != text).then(|| row_button("object-select-symbolic", &tr!("apply"), applied));
    entry_row(setting.name.clone(), field)
        .suffixes(apply)
        .into()
}

fn choice_setting_row(
    setting: &Setting,
    choices: &[(String, String)],
    text: &str,
    set: Rc<dyn Fn(AppletValue) -> Shown>,
) -> View<Shown> {
    let names: Vec<String> = choices.iter().map(|(_, name)| name.clone()).collect();
    let chosen = choices
        .iter()
        .position(|(choice, _)| choice == text)
        .unwrap_or(0);
    let values: Vec<String> = choices.iter().map(|(choice, _)| choice.clone()).collect();
    combo_row(setting.name.clone(), &names, chosen, move |at| {
        set(AppletValue::Text(values[at].clone()))
    })
    .into()
}

fn menu_id(instance: &str) -> String {
    format!("applet-menu:{instance}")
}

fn step(placed: &mut Vec<(usize, String)>, groups: usize, instance: &str, up: bool) {
    let Some(at) = placed.iter().position(|(_, kept)| kept == instance) else {
        return;
    };
    let group = placed[at].0;
    let beside = if up {
        placed[..at].iter().rposition(|(kept, _)| *kept == group)
    } else {
        placed[at + 1..]
            .iter()
            .position(|(kept, _)| *kept == group)
            .map(|after| at + 1 + after)
    };
    if let Some(beside) = beside {
        placed.swap(at, beside);
        return;
    }
    let next = if up {
        group.checked_sub(1)
    } else {
        Some(group + 1).filter(|next| *next < groups)
    };
    let Some(next) = next else {
        return;
    };
    let (_, moved) = placed.remove(at);
    // Kept in the order of the groups.
    let into = if up {
        placed
            .iter()
            .rposition(|(kept, _)| *kept <= next)
            .map_or(0, |last| last + 1)
    } else {
        placed
            .iter()
            .position(|(kept, _)| *kept >= next)
            .unwrap_or(placed.len())
    };
    placed.insert(into, (next, moved));
}

fn copy_settings(from: &str, to: &str) {
    let kept = applet_settings::kept(&config::get(), from);
    let secrets = kept.values().any(|value| {
        value
            .as_str()
            .is_some_and(|marked| marked.starts_with(applet_settings::SECRET_KEPT))
    });
    let given = to.to_owned();
    config::change::<groups::Panel>(move |panel| {
        for (key, value) in &kept {
            applet_settings::set(panel, &given, key, value);
        }
    });
    if !secrets {
        return;
    }
    let (from, to) = (from.to_owned(), to.to_owned());
    meridian_loop::spawn(async move {
        let copied = async {
            for (key, secret) in meridian_applets::secrets::read(&from).await? {
                let label = tr!("applet-setting-key-of-instance", key = &key, instance = &to);
                meridian_applets::secrets::store(&to, &key, &label, &secret).await?;
            }
            Ok::<(), meridian_applets::secrets::Error>(())
        };
        if let Err(error) = copied.await {
            tracing::warn!("the secrets of {from} were not copied to {to}: {error}");
        }
    });
}

fn applet_icon<M>(name: &str) -> View<M> {
    const SIZE: f32 = 16.0;
    if name.starts_with('/') {
        picture(name).min_size(SIZE, SIZE)
    } else {
        icon(name, SIZE).into()
    }
}

fn unread_because(error: &ManifestError) -> String {
    match error {
        ManifestError::Unreadable { source, .. } => tr!(
            "its-manifest-cannot-be-read-error",
            error = &source.to_string()
        ),
        ManifestError::Missing { key, .. } => {
            tr!("its-manifest-has-no-key", key = key)
        }
        ManifestError::Id { id, .. } => {
            tr!("its-id-id-is-not-an", id = id)
        }
        ManifestError::Outside { exec, .. } => tr!("its-program-program-is-not-in", program = exec),
        ManifestError::Protocol { protocol, .. } => {
            tr!("it-is-written-for-protocol-protocol", protocol = protocol)
        }
    }
}

fn applet_value(instance: &str, key: &str) -> Option<AppletValue> {
    applet_settings::kept(&config::get(), instance).remove(key)
}

fn with_subfolders(folders: Vec<PathBuf>) -> Vec<PathBuf> {
    folders
        .into_iter()
        .flat_map(|folder| {
            let inside: Vec<PathBuf> = std::fs::read_dir(&folder)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect();
            std::iter::once(folder).chain(inside)
        })
        .collect()
}

/// A flat button with an icon, words, or both, `tooltip` saying what it
/// does unless empty.
pub fn flat_button(
    icon_name: Option<&str>,
    text: Option<String>,
    tooltip: &str,
    pressed: Shown,
) -> View<Shown> {
    let mut content: Vec<View<_>> = Vec::new();
    if let Some(name) = icon_name {
        content.push(icon(name, 16.0).align(Align::Center, Align::Center).into());
    }
    if let Some(text) = text {
        content.push(
            label(text)
                .font(meridian_toolkit::Font::HEADING)
                .align(Align::Center, Align::Center)
                .into(),
        );
    }
    let sides = if content.len() == 1 && icon_name.is_some() {
        9.0
    } else {
        10.0
    };
    let button = overlay![row(content).spacing(6.0).margin(Insets {
        left: sides,
        right: sides,
        ..Insets::default()
    })]
    .min_size(34.0, 34.0)
    .radius(8.0)
    .hover_background(Paint::Foreground(0.07))
    .pressed_background(Paint::Foreground(0.16))
    .on_press(pressed)
    .align(Align::Center, Align::Center);
    if tooltip.is_empty() {
        button.into()
    } else {
        button.tooltip(tooltip).into()
    }
}

/// A row choosing the icon of Show Apps: one of a few, the distribution's
/// logo, or an image.
pub fn launcher_icon_row() -> View<Shown> {
    let mut presets = vec![
        ("meridian".to_owned(), "Meridian".to_owned()),
        ("view-app-grid-symbolic".to_owned(), tr!("grid")),
        ("view-grid-symbolic".to_owned(), tr!("squares")),
        ("open-menu-symbolic".to_owned(), tr!("menu")),
    ];
    if let Some(logo) = meridian_desktop::system::os_info("LOGO") {
        let distribution =
            meridian_desktop::system::os_info("NAME").unwrap_or_else(|| tr!("distribution"));
        presets.push((logo, tr!("distribution-logo", distribution = &distribution)));
    }
    let shown = config::get::<groups::Dock>().launcher_icon;
    let chosen = presets.iter().position(|(name, _)| *name == shown);
    let toggles = presets.into_iter().map(|(name, tooltip)| {
        meridian_toolkit::Toggle::custom(
            icon(name.clone(), 16.0),
            config::changing::<groups::Dock>(move |dock| dock.launcher_icon.clone_from(&name)),
        )
        .tooltip(tooltip)
    });
    // The button shows the image chosen, while it is the one in the dock.
    let image = chosen
        .is_none()
        .then(|| meridian_desktop::exec::path_of_uri(&shown))
        .flatten()
        .map_or_else(
            || icon("image-x-generic-symbolic", 16.0).into(),
            |path| meridian_toolkit::picture(path).min_size(16.0, 16.0),
        );
    let choose = Shown::Choose(Rc::new(move || {
        meridian_loop::spawn(async move {
            let chosen = files::open(files::Asked {
                title: &tr!("choose-an-image"),
                folder: false,
                multiple: false,
                filters: &[(
                    &tr!("images"),
                    &[
                        "*.png", "*.jpg", "*.jpeg", "*.svg", "*.webp", "*.gif", "*.bmp",
                    ],
                )],
            })
            .await;
            match chosen {
                Ok(paths) => {
                    if let Some(path) = paths.first() {
                        let uri = meridian_desktop::exec::uri_of_path(path);
                        config::change::<groups::Dock>(|dock| dock.launcher_icon = uri);
                    }
                }
                Err(error) => tracing::warn!("no image chosen: {error}"),
            }
        });
    }));
    let choose = overlay![image.align(Align::Center, Align::Center)]
        .min_size(34.0, 34.0)
        .radius(8.0)
        .hover_background(Paint::Foreground(0.07))
        .pressed_background(Paint::Foreground(0.16))
        .tooltip(tr!("choose-image"))
        .on_press(choose)
        .align(Align::Center, Align::Center)
        .key("choose");
    list_row(tr!("icon"))
        .suffix(toggle_group(toggles, chosen).key("icons"))
        .suffix(choose)
        .key("launcher-icon")
        .into()
}

fn color_draft(key: &str) -> String {
    format!("color:{key}")
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, rc::Rc};

    use meridian_applets::{
        Place,
        program::{Found, Manifest},
    };
    use meridian_toolkit::{App, Body, Context, Page, empty, testing::AppDriver};

    use super::{Applets, Message, Owner, Shown, Ui, step};

    struct ScanHarness {
        applets: Applets,
        ui: Ui,
        captured_looks: Vec<u64>,
        deliver_found: bool,
    }

    impl App for ScanHarness {
        type Message = Shown;

        fn update(&mut self, message: Self::Message) {
            match message {
                Shown::Refresh => self.deliver_found = true,
                Shown::Applets(Owner::Panel, Message::Found(look, ..)) if !self.deliver_found => {
                    self.captured_looks.push(look);
                }
                other => self.applets.update(&self.ui, &other),
            }
        }

        fn body(&self, _cx: &Context) -> Body<Self::Message> {
            Body::page(Page::new(empty()))
        }
    }

    fn found_applet(id: &str) -> Found {
        Found {
            source: "local".to_owned(),
            commit: String::new(),
            manifest: Manifest {
                id: id.to_owned(),
                name: id.to_owned(),
                description: String::new(),
                icon: String::new(),
                exec: PathBuf::from("/tmp/applet"),
                places: vec![Place::Panel],
                shared: false,
                protocol: 1,
                folder: PathBuf::from("/tmp"),
                settings: Vec::new(),
            },
        }
    }

    fn start_two_overlapping_scans() -> (AppDriver<ScanHarness>, u64, u64) {
        let mut app = AppDriver::new(|sender| ScanHarness {
            applets: Applets::new(Owner::Panel, &sender),
            ui: Ui::default(),
            captured_looks: Vec::new(),
            deliver_found: false,
        });
        let pick = Shown::Applets(Owner::Panel, Message::Pick(None));
        app.send(pick.clone());
        app.run_until("first scan id", |driver| {
            driver.with(|harness| harness.captured_looks.len() == 1)
        });
        app.send(pick);
        app.run_until("second scan id", |driver| {
            driver.with(|harness| harness.captured_looks.len() == 2)
        });
        let (first, second) =
            app.with(|harness| (harness.captured_looks[0], harness.captured_looks[1]));
        app.send(Shown::Refresh);
        (app, first, second)
    }

    fn found_message(look: u64, id: &str) -> Shown {
        Shown::Applets(
            Owner::Panel,
            Message::Found(look, Rc::from([found_applet(id)]), Rc::from([])),
        )
    }

    fn found_ids(app: &AppDriver<ScanHarness>) -> Vec<String> {
        app.with(|harness| {
            harness
                .applets
                .found
                .iter()
                .map(|found| found.manifest.id.clone())
                .collect()
        })
    }

    fn placed(groups: &[(usize, &str)]) -> Vec<(usize, String)> {
        groups
            .iter()
            .map(|&(group, instance)| (group, instance.to_owned()))
            .collect()
    }

    #[test]
    fn a_step_goes_past_its_lane_into_the_next() {
        let mut lanes = placed(&[(0, "a"), (0, "b"), (2, "c")]);
        step(&mut lanes, 3, "a", false);
        assert_eq!(lanes, placed(&[(0, "b"), (0, "a"), (2, "c")]));
        step(&mut lanes, 3, "a", false);
        assert_eq!(lanes, placed(&[(0, "b"), (1, "a"), (2, "c")]));
        step(&mut lanes, 3, "a", false);
        assert_eq!(lanes, placed(&[(0, "b"), (2, "a"), (2, "c")]));
        step(&mut lanes, 3, "c", false);
        assert_eq!(lanes, placed(&[(0, "b"), (2, "a"), (2, "c")]));
        step(&mut lanes, 3, "c", true);
        assert_eq!(lanes, placed(&[(0, "b"), (2, "c"), (2, "a")]));
        step(&mut lanes, 3, "b", true);
        assert_eq!(lanes, placed(&[(0, "b"), (2, "c"), (2, "a")]));
        step(&mut lanes, 3, "c", true);
        assert_eq!(lanes, placed(&[(0, "b"), (1, "c"), (2, "a")]));
    }

    #[test]
    fn overlapping_scans_apply_the_later_result_after_the_earlier_arrives() {
        let (mut app, first, second) = start_two_overlapping_scans();
        app.send(found_message(first, "test/stale"));
        assert!(
            found_ids(&app).is_empty(),
            "superseded scan {first} should be ignored while scan {second} is pending"
        );
        app.send(found_message(second, "test/latest"));
        assert_eq!(found_ids(&app), vec!["test/latest"]);
    }

    #[test]
    fn an_earlier_scan_arriving_after_a_later_one_is_ignored() {
        let (mut app, first, second) = start_two_overlapping_scans();
        assert!(
            second > first,
            "second scan id {second} should exceed {first}"
        );
        app.send(found_message(second, "test/latest"));
        assert_eq!(found_ids(&app), vec!["test/latest"]);
        app.send(found_message(first, "test/stale"));
        assert_eq!(found_ids(&app), vec!["test/latest"]);
    }

    struct ColorConfirmHarness {
        applets: Applets,
        ui: Ui,
        undrafted: Vec<String>,
    }

    impl ColorConfirmHarness {
        fn record(&mut self, message: &Shown) {
            match message {
                Shown::Both(messages) => {
                    for inner in messages.iter() {
                        self.record(inner);
                    }
                }
                Shown::Undraft(id) => self.undrafted.push(id.clone()),
                Shown::Applets(_, Message::Set(..)) => {}
                other => self.applets.update(&self.ui, other),
            }
        }
    }

    impl App for ColorConfirmHarness {
        type Message = Shown;

        fn update(&mut self, message: Self::Message) {
            self.record(&message);
        }

        fn body(&self, _cx: &Context) -> Body<Self::Message> {
            Body::page(Page::new(empty())).over(self.applets.dialog(&self.ui))
        }
    }

    #[test]
    fn color_chooser_cancel_and_escape_clear_hex_draft() {
        let mut app = AppDriver::new(|sender| crate::window::Settings::new(sender, None));
        app.send(Shown::Show("panel".to_owned()));
        let open = Shown::Applets(
            Owner::Panel,
            Message::Color("test-applet".to_owned(), "accent".to_owned()),
        );
        app.send(open.clone());
        let initial = app.value_of("#rrggbb").expect("hex entry");
        app.type_into("#rrggbb", "#123456");
        app.press("Close");

        app.send(open.clone());
        assert_eq!(
            app.value_of("#rrggbb").as_deref(),
            Some(initial.as_str()),
            "closing the applet color chooser must clear the hex draft"
        );

        app.type_into("#rrggbb", "#654321");
        app.send(Shown::Escape);
        app.send(open);
        assert_eq!(
            app.value_of("#rrggbb").as_deref(),
            Some(initial.as_str()),
            "escaping the applet color chooser must clear the hex draft"
        );
    }

    #[test]
    fn color_chooser_confirm_clears_hex_draft() {
        let mut app = AppDriver::new(|sender| ColorConfirmHarness {
            applets: Applets::new(Owner::Panel, &sender),
            ui: Ui::default(),
            undrafted: Vec::new(),
        });
        app.send(Shown::Applets(
            Owner::Panel,
            Message::Color("test-applet".to_owned(), "accent".to_owned()),
        ));
        app.press("#3584e4");
        assert!(
            app.with(|harness| harness.undrafted.iter().any(|id| id == "color:accent")),
            "confirming an applet color must clear its hex draft"
        );
    }
}
