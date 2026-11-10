//! The applets on the panel and in the dock: the panel's layout of every
//! display, or of one with a layout of its own, in its three lanes, and the
//! dock's in one; applets added, taken off and dragged from place to place.

use std::{collections::HashMap, path::PathBuf, rc::Rc, time::Duration};

use gio::prelude::*;
use glib::Variant;
use meridian_applets::{
    EVERY_DISPLAY, Lane, Place, Placement,
    program::{self, Found, ManifestError, Unreadable},
    settings::{self as applet_settings, Kind as SettingKind, Setting},
    sources,
};
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, Answer, Drag, DragPhase, MenuItem, Paint, Placed, Secret, Sender, Side, Sides, Spring,
    Steps, Timer, View, action_row, boxed_list, color_chooser, column, combo_row, dialog, empty,
    entry, entry_row, hex, icon, label, menu, overlay, parse_hex, picture, preferences_group,
    preferences_page, row, spin_row,
    style::{DISABLED, Style},
    switch_row, toggle_group,
};

use crate::{
    chooser,
    date_time::{describe_zone, time_zones, zones_dialog},
    rows::{Choice, choices, row_button, switch, write},
    window::{Asked, Message as Shown, Reply, Ui},
};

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
    Watch(Rc<[gio::FileMonitor]>),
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
    Set(String, String, Variant),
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
    Dragged(Drag),
    Row(String, Placed),
    Group(usize, Placed),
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

struct Dragging {
    instance: String,
    group: usize,
    at: usize,
    taken: f32,
    middle: f32,
    x: f32,
    place: Placed,
    groups: Vec<(f32, f32, f32, f32, Vec<f32>)>,
}

pub struct Applets {
    owner: Owner,
    sender: Sender<Shown>,
    panel: Option<gio::Settings>,
    dock: Option<gio::Settings>,
    found: Rc<[Found]>,
    unreadable: Rc<[Unreadable]>,
    looks: u64,
    settled: u64,
    settling: Option<Timer>,
    monitors: Rc<[gio::FileMonitor]>,
    shown: bool,
    open: Option<Open>,
    lane: Option<Lane>,
    zones: Option<Rc<[String]>>,
    display: usize,
    rows: HashMap<String, Placed>,
    groups: Vec<Placed>,
    dragging: Option<Dragging>,
}

impl Applets {
    pub fn new(
        owner: Owner,
        sender: &Sender<Shown>,
        panel: Option<gio::Settings>,
        dock: Option<gio::Settings>,
    ) -> Self {
        Self {
            owner,
            sender: sender.clone(),
            panel,
            dock,
            found: Rc::from([]),
            unreadable: Rc::from([]),
            looks: 0,
            settled: 0,
            settling: None,
            monitors: Rc::from([]),
            shown: false,
            open: None,
            lane: None,
            zones: None,
            display: 0,
            rows: HashMap::new(),
            groups: Vec::new(),
            dragging: None,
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
            self.monitors = Rc::from([]);
        }
    }

    fn told(&self, message: Message) -> Shown {
        Shown::Applets(self.owner, message)
    }

    fn look(&self) {
        let Some(panel) = self.panel.clone() else {
            return;
        };
        let (sender, owner, look) = (self.sender.clone(), self.owner, self.looks + 1);
        glib::spawn_future_local(async move {
            let (found, unreadable) = program::found(&panel).await;
            let found = Message::Found(look, found.into(), unreadable.into());
            sender.send(Shown::Applets(owner, found));
        });
    }

    fn watch(&self) {
        let Some(panel) = &self.panel else {
            return;
        };
        let roots: Vec<PathBuf> = std::iter::once(program::local_folder())
            .chain(
                sources::sources(panel)
                    .into_iter()
                    .filter(|source| source.kind == sources::Kind::Folder)
                    .map(|source| source.folder()),
            )
            .collect();
        let (sender, owner) = (self.sender.clone(), self.owner);
        glib::spawn_future_local(async move {
            let Ok(folders) = gio::spawn_blocking(move || with_subfolders(roots)).await else {
                return;
            };
            let monitors: Rc<[gio::FileMonitor]> = folders
                .iter()
                .filter_map(|folder| {
                    let monitor = gio::File::for_path(folder)
                        .monitor_directory(
                            gio::FileMonitorFlags::WATCH_MOVES,
                            gio::Cancellable::NONE,
                        )
                        .ok()?;
                    let sender = sender.clone();
                    monitor.connect_changed(move |_, _, _, _| {
                        sender.send(Shown::Applets(owner, Message::Changed));
                    });
                    Some(monitor)
                })
                .collect();
            sender.send(Shown::Applets(owner, Message::Watch(monitors)));
        });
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
        let enabled_from = (self.panel.as_ref())
            .and_then(|panel| program::enabled(panel).remove(kind))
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
        std::iter::once((EVERY_DISPLAY.to_owned(), gettext("All Displays")))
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

    fn has_own_layout(panel: &gio::Settings, connector: &str) -> bool {
        meridian_applets::layouts(panel).contains_key(connector)
    }

    fn layout(panel: &gio::Settings, connector: &str) -> (String, Vec<Placement>) {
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
            Owner::Panel => self.panel.as_ref().map_or_else(Vec::new, |panel| {
                Self::layout(panel, connector)
                    .1
                    .into_iter()
                    .map(|placement| (placement.lane.index(), placement.instance))
                    .collect()
            }),
            Owner::Dock => self.dock.as_ref().map_or_else(Vec::new, |dock| {
                meridian_applets::dock_layout(dock)
                    .into_iter()
                    .map(|placement| (placement.lane.index(), placement.instance))
                    .collect()
            }),
        }
    }

    fn keep(&self, connector: &str, placed: Vec<(usize, String)>) {
        match self.owner {
            Owner::Panel => {
                if let Some(panel) = &self.panel {
                    let (kept, _) = Self::layout(panel, connector);
                    let placements = placed
                        .into_iter()
                        .map(|(group, instance)| Placement::new(Lane::ALL[group], &instance))
                        .collect();
                    meridian_applets::set_layout(panel, &kept, placements);
                }
            }
            Owner::Dock => {
                if let Some(dock) = &self.dock {
                    let placements: Vec<Placement> = placed
                        .into_iter()
                        .map(|(group, instance)| Placement::new(Lane::ALL[group], &instance))
                        .collect();
                    write(
                        dock,
                        meridian_applets::DOCK_APPLETS,
                        &meridian_applets::dock_layout_to(&placements),
                    );
                }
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
        let (Some(panel), connector) = (&self.panel, self.connector(ui)) else {
            return;
        };
        if connector.is_empty() || own == Self::has_own_layout(panel, &connector) {
            return;
        }
        let mut layouts = meridian_applets::layouts(panel);
        if own {
            let every = layouts.get(EVERY_DISPLAY).cloned().unwrap_or_default();
            layouts.insert(connector, every);
        } else {
            layouts.remove(&connector);
        }
        write(
            panel,
            meridian_applets::LAYOUTS,
            &meridian_applets::layouts_to(&layouts),
        );
        self.disable_unplaced();
    }

    fn reset(&self, ui: &Ui) {
        match self.owner {
            Owner::Panel => {
                if let Some(panel) = &self.panel {
                    let (kept, _) = Self::layout(panel, &self.connector(ui));
                    let others = meridian_applets::layouts(panel)
                        .keys()
                        .any(|display| *display != EVERY_DISPLAY);
                    // With no display laid out on its own, the panel goes
                    // back to following this device's layout.
                    if kept == EVERY_DISPLAY && !others {
                        panel.reset(meridian_applets::LAYOUTS);
                    } else {
                        meridian_applets::set_layout(
                            panel,
                            &kept,
                            meridian_applets::default_layout(Some(panel)),
                        );
                    }
                }
            }
            Owner::Dock => {
                if let Some(dock) = &self.dock {
                    dock.reset(meridian_applets::DOCK_APPLETS);
                }
            }
        }
    }

    fn forget_unplaced(&self, instance: &str) {
        if let Some(panel) = &self.panel
            && !meridian_applets::placed_anywhere(panel, self.dock.as_ref(), |placed| {
                placed == instance
            })
        {
            applet_settings::forget(panel, instance);
        }
    }

    /// Moves `instance` from the panel to the end of the dock, or from
    /// the dock to the end of the panel every display without a layout of
    /// its own shows. Placed nowhere else, it goes on as it is; otherwise
    /// it goes over as another instance, its settings and secrets copied.
    fn move_over(&self, ui: &Ui, instance: &str) {
        let (Some(panel), Some(dock)) = (self.panel.clone(), self.dock.clone()) else {
            return;
        };
        self.change(ui, |placed| placed.retain(|(_, kept)| kept != instance));
        let kind = meridian_applets::kind(instance);
        let mut anywhere = meridian_applets::instances_anywhere(&panel, Some(&dock));
        let moved = if anywhere.iter().any(|placed| placed == instance) {
            let named = meridian_applets::new_instance(kind, anywhere.iter().map(String::as_str));
            anywhere.push(named.clone());
            copy_settings(&panel, instance, &named);
            named
        } else {
            instance.to_owned()
        };
        match self.owner {
            Owner::Panel => {
                let mut placements = meridian_applets::dock_layout(&dock);
                placements.push(Placement::new(Lane::Center, &moved));
                write(
                    &dock,
                    meridian_applets::DOCK_APPLETS,
                    &meridian_applets::dock_layout_to(&placements),
                );
            }
            Owner::Dock => {
                let mut placements = meridian_applets::layout(&panel, EVERY_DISPLAY);
                placements.push(Placement::new(Lane::End, &moved));
                meridian_applets::set_layout(&panel, EVERY_DISPLAY, placements);
            }
        }
    }

    fn disable_unplaced(&self) {
        if let Some(panel) = &self.panel {
            program::disable_unplaced(panel, self.dock.as_ref());
        }
    }

    fn found_as_enabled(&self, id: &str) -> Option<Found> {
        let (source, _) = program::enabled(self.panel.as_ref()?).remove(id)?;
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
                gettext("It is kept in your keyring, and only the applet is told it."),
                vec![
                    Reply::close(gettext("Cancel")),
                    Reply::with_text(gettext("Save"), Answer::Suggested, move |secret| {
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
        let Some(panel) = self.panel.clone() else {
            return;
        };
        let (sender, instance, key) = (self.sender.clone(), instance.to_owned(), key.to_owned());
        let label = gettext_f(
            "Applet setting “{key}” of {instance}",
            &[("key", &key), ("instance", &instance)],
        );
        glib::spawn_future_local(async move {
            let (kept, mark) = match &secret {
                Some(secret) => (
                    meridian_applets::secrets::store(&instance, &key, &label, secret.as_str())
                        .await,
                    applet_settings::secret_kept(),
                ),
                None => (
                    meridian_applets::secrets::delete(&instance, Some(&key)).await,
                    "".to_variant(),
                ),
            };
            match kept {
                Ok(()) => applet_settings::set(&panel, &instance, &key, &mark),
                Err(error) => sender.send(Shown::Ask(Rc::new(Asked::failure(
                    gettext("The Keyring Could Not Keep It"),
                    error.message(),
                )))),
            }
        });
    }

    fn place(&self, ui: &Ui, kind: &str) {
        let lane = self.lane.map_or(0, Lane::index);
        let anywhere = self.panel.as_ref().map_or_else(Vec::new, |panel| {
            meridian_applets::instances_anywhere(panel, self.dock.as_ref())
        });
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

    fn slot(dragging: &Dragging) -> Option<(usize, usize)> {
        let y = dragging.middle;
        let (first, last) = (dragging.groups.first()?, dragging.groups.last()?);
        let (left, right) = (first.2, first.2 + first.3);
        if y < first.0 || y > last.1 || dragging.x < left || dragging.x > right {
            return None;
        }
        let away = |(top, bottom): (f32, f32)| (top - y).max(y - bottom).max(0.0);
        let (group, (_, _, _, _, middles)) = dragging
            .groups
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| away((a.0, a.1)).total_cmp(&away((b.0, b.1))))?;
        let at = middles
            .iter()
            .position(|middle| *middle > y)
            .unwrap_or(middles.len());
        Some((group, at))
    }

    fn begin_drag(&mut self, ui: &Ui, drag: &Drag) {
        let (x, y) = (drag.x - drag.dx, drag.y - drag.dy);
        let Some(instance) = self
            .rows
            .iter()
            .find(|(_, row)| {
                (row.x..row.x + row.width).contains(&x) && (row.y..row.y + row.height).contains(&y)
            })
            .map(|(instance, _)| instance.clone())
        else {
            return;
        };
        let instance = instance.as_str();
        let connector = self.connector(ui);
        let placed = self.placed(&connector);
        let (Some(&place), Some(at)) = (
            self.rows.get(instance),
            placed.iter().position(|(_, kept)| kept == instance),
        ) else {
            return;
        };
        let group = placed[at].0;
        let at_in_group = placed[..at]
            .iter()
            .filter(|(kept, _)| *kept == group)
            .count();
        let height = place.height;
        let groups = self
            .groups
            .iter()
            .enumerate()
            .map(|(index, spot)| {
                let shift = |y: f32| match index.cmp(&group) {
                    std::cmp::Ordering::Less | std::cmp::Ordering::Equal => y,
                    std::cmp::Ordering::Greater => y - height,
                };
                let bottom = if index >= group {
                    spot.y + spot.height - height
                } else {
                    spot.y + spot.height
                };
                let middles = placed
                    .iter()
                    .filter(|(kept, other)| *kept == index && other != instance)
                    .filter_map(|(_, other)| self.rows.get(other))
                    .map(|row| {
                        let middle = row.y + row.height / 2.0;
                        if index == group && middle > place.y {
                            middle - height
                        } else {
                            shift(middle)
                        }
                    })
                    .collect();
                (shift(spot.y), bottom, spot.x, spot.width, middles)
            })
            .collect();
        let middle = place.y + place.height / 2.0;
        self.dragging = Some(Dragging {
            instance: instance.to_owned(),
            group,
            at: at_in_group,
            taken: middle,
            middle: middle + drag.dy,
            x: drag.x,
            place,
            groups,
        });
    }

    fn drop_dragged(&mut self, ui: &Ui) {
        let Some(dragging) = self.dragging.take() else {
            return;
        };
        let Some((group, at)) = Self::slot(&dragging) else {
            return;
        };
        let instance = dragging.instance;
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

    #[expect(clippy::too_many_lines, reason = "a case for each message")]
    pub fn update(&mut self, ui: &Ui, message: &Shown) {
        let message = match message {
            Shown::Applets(owner, message) if *owner == self.owner => message,
            Shown::Escape if self.open.is_some() => &Message::Close,
            _ => return,
        };
        match message {
            Message::Found(look, found, unreadable) => {
                if *look > self.looks {
                    self.looks = *look;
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
            Message::Watch(monitors) if self.shown => self.monitors = Rc::clone(monitors),
            Message::Watch(_) => {}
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
                self.forget_unplaced(instance);
                self.disable_unplaced();
            }
            Message::Step(instance, up) => {
                let groups = Lane::ALL.len();
                self.change(ui, |placed| step(placed, groups, instance, *up));
            }
            Message::ToLane(instance, lane) => self.change(ui, |placed| {
                if let Some(at) = placed.iter().position(|(_, kept)| kept == instance) {
                    let (_, moved) = placed.remove(at);
                    let end = placed
                        .iter()
                        .rposition(|(group, _)| group <= lane)
                        .map_or(0, |last| last + 1);
                    placed.insert(end, (*lane, moved));
                }
            }),
            Message::MoveOver(instance) => self.move_over(ui, instance),
            Message::Revoke(id) => {
                let name = self
                    .found_as_enabled(id)
                    .map_or_else(|| id.clone(), |found| found.manifest.name);
                self.sender.send(Shown::Ask(Rc::new(Asked::new(
                    gettext_f("Revoke “{applet}”?", &[("applet", &name)]),
                    gettext(
                        "It stops running and is taken off the panel and the dock, its settings \
                         forgotten. Adding it again asks again whether it may run.",
                    ),
                    vec![
                        Reply::close(gettext("Cancel")),
                        Reply::new(
                            gettext("Revoke"),
                            Answer::Destructive,
                            self.told(Message::RevokeNow(id.clone())),
                        ),
                    ],
                ))));
            }
            Message::RevokeNow(id) => {
                if let Some(panel) = &self.panel {
                    program::set_enabled(panel, id, None);
                    meridian_applets::folders::delete(id);
                    for instance in
                        meridian_applets::take_off_everywhere(panel, self.dock.as_ref(), id)
                    {
                        applet_settings::forget(panel, &instance);
                    }
                }
            }
            Message::Reset => self.sender.send(Shown::Ask(Rc::new(Asked::new(
                gettext("Reset the Applets?"),
                gettext("The default applets go back in their places; those added are taken off."),
                vec![
                    Reply::close(gettext("Cancel")),
                    Reply::new(
                        gettext("Reset"),
                        Answer::Destructive,
                        self.told(Message::ResetNow),
                    ),
                ],
            )))),
            Message::ResetNow => {
                self.reset(ui);
                self.disable_unplaced();
            }
            Message::Settings(instance) => self.open = Some(Open::Settings(instance.clone())),
            Message::AskSecret(instance, key, name) => self.ask_secret(instance, key, name),
            Message::KeepSecret(instance, key, secret) => {
                self.keep_secret(instance, key, Some(secret.clone()));
            }
            Message::ClearSecret(instance, key) => self.keep_secret(instance, key, None),
            Message::Set(instance, key, value) => {
                if let Some(panel) = &self.panel {
                    applet_settings::set(panel, instance, key, value);
                }
                if let Some(Open::Color { instance, .. } | Open::Zones { instance, .. }) =
                    &self.open
                {
                    self.open = Some(Open::Settings(instance.clone()));
                }
            }
            Message::Color(instance, key) => {
                self.open = Some(Open::Color {
                    instance: instance.clone(),
                    key: key.clone(),
                });
            }
            Message::Zones(instance, key) => {
                self.open = Some(Open::Zones {
                    instance: instance.clone(),
                    key: key.clone(),
                    search: String::new(),
                });
                if self.zones.is_none() {
                    let (sender, owner) = (self.sender.clone(), self.owner);
                    glib::spawn_future_local(async move {
                        if let Some(zones) = time_zones().await {
                            sender.send(Shown::Applets(owner, Message::Listed(zones)));
                        }
                    });
                }
            }
            Message::Listed(zones) => self.zones = Some(Rc::clone(zones)),
            Message::Search(text) => {
                if let Some(Open::Zones { search, .. }) = &mut self.open {
                    search.clone_from(text);
                }
            }
            Message::Close => {
                self.open = match self.open.take() {
                    Some(Open::Color { instance, .. } | Open::Zones { instance, .. }) => {
                        Some(Open::Settings(instance))
                    }
                    _ => None,
                };
            }
            Message::Display(at) => self.display = *at,
            Message::OwnLayout(own) => self.keep_own_layout(ui, *own),
            Message::Dragged(drag) => match drag.phase {
                DragPhase::Began => self.begin_drag(ui, drag),
                DragPhase::Moved => {
                    if let Some(dragging) = &mut self.dragging {
                        dragging.middle = dragging.taken + drag.dy;
                        dragging.x = drag.x;
                    }
                }
                DragPhase::Ended => self.drop_dragged(ui),
                DragPhase::Refused => self.dragging = None,
            },
            Message::Row(instance, placed) => {
                self.rows.insert(instance.clone(), *placed);
            }
            Message::Group(group, placed) => {
                if self.groups.len() <= *group {
                    self.groups.resize(*group + 1, *placed);
                }
                self.groups[*group] = *placed;
            }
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
        let approved =
            (self.panel.as_ref()).and_then(|panel| program::enabled(panel).remove(&offered.id));
        let to_enable = offered.program.as_ref().filter(|found| {
            self.panel.is_some()
                && approved.as_ref().is_none_or(|approved| {
                    *approved != (found.source.clone(), found.commit.clone())
                })
        });
        let Some(found) = to_enable else {
            self.place(ui, kind);
            return;
        };
        let location = self.panel.as_ref().and_then(|panel| {
            sources::sources(panel)
                .into_iter()
                .find(|source| source.name == found.source)
                .map(|source| source.location)
        });
        let body = match location {
            Some(location) if !found.commit.is_empty() => gettext_f(
                "It is a program from {repository}, at commit {commit}, and stays at that commit \
                 until the source is updated. It runs as you, and can reach what you can: enable \
                 only an applet you trust.",
                &[
                    ("repository", &location),
                    ("commit", sources::Commit::short(&found.commit)),
                ],
            ),
            _ => gettext_f(
                "It is a program in {folder}. It runs as you, and can reach what you can: enable \
                 only an applet you trust.",
                &[("folder", &found.manifest.folder.display().to_string())],
            ),
        };
        let body = if approved.is_some_and(|(from, _)| from != found.source) {
            format!(
                "{body}\n\n{}",
                gettext(
                    "It runs from another source now. Enabling it from this one moves it there in \
                     every place it is."
                )
            )
        } else {
            body
        };
        self.sender.send(Shown::Ask(Rc::new(Asked::new(
            gettext_f("Run “{applet}”?", &[("applet", &found.manifest.name)]),
            body,
            vec![
                Reply::close(gettext("Cancel")),
                Reply::new(
                    gettext("Enable"),
                    Answer::Suggested,
                    self.told(Message::Enable(kind.to_owned(), found.source.clone())),
                ),
            ],
        ))));
    }

    fn enable(&self, kind: &str, source: &str) {
        let (Some(panel), Some(found)) = (
            self.panel.clone(),
            self.found
                .iter()
                .find(|found| found.manifest.id == kind && found.source == source)
                .cloned(),
        ) else {
            return;
        };
        let (sender, owner, kind) = (self.sender.clone(), self.owner, kind.to_owned());
        glib::spawn_future_local(async move {
            if !found.commit.is_empty()
                && let Err(error) = sources::check_out(
                    &sources::clone_folder(&found.source),
                    &found.commit,
                    &sources::checkout_folder(&found.source, &found.commit),
                )
                .await
            {
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    gettext("Could Not Enable the Applet"),
                    error.to_string(),
                ))));
                return;
            }
            program::set_enabled(&panel, &kind, Some((&found.source, &found.commit)));
            sender.send(Shown::Applets(owner, Message::Place(kind)));
        });
    }

    /// The rows of the applets in each group, the one dragged lifted out
    /// and room opened where it would go.
    pub fn groups(&self, ui: &Ui, style: &Style) -> Vec<Vec<View<Shown>>> {
        let connector = self.connector(ui);
        let editable = self.owner == Owner::Dock
            || connector.is_empty()
            || self
                .panel
                .as_ref()
                .is_some_and(|panel| Self::has_own_layout(panel, &connector));
        let mut groups: Vec<Vec<View<Shown>>> = (0..Lane::ALL.len()).map(|_| Vec::new()).collect();
        let dragging = self.dragging.as_ref();
        let slot =
            dragging.map(|dragging| Self::slot(dragging).unwrap_or((dragging.group, dragging.at)));
        for (group, instance) in self.placed(&connector) {
            if dragging.is_some_and(|dragging| dragging.instance == instance) {
                continue;
            }
            if let Some(rows) = groups.get_mut(group) {
                let menu = ui
                    .is_open(&menu_id(&instance))
                    .then(|| self.row_menu(ui, style, &instance));
                rows.push(self.row(style, &instance, editable, menu));
            }
        }
        if let (Some(dragging), Some((group, at))) = (dragging, slot)
            && let Some(rows) = groups.get_mut(group)
        {
            let room = empty()
                .least(0.0, dragging.place.height)
                .key(("room", dragging.instance.clone()));
            rows.insert(at.min(rows.len()), room);
        }
        groups
    }

    /// The row dragged, where it is on the window.
    pub fn lifted(&self, style: &Style) -> Option<View<Shown>> {
        let dragging = self.dragging.as_ref()?;
        let row = self.row(style, &dragging.instance, true, None);
        Some(
            boxed_list(style, false, None, [row])
                .least(dragging.place.width, dragging.place.height)
                .align(Align::Start, Align::Start)
                .drawn_at(
                    dragging.place.x,
                    dragging.place.y + dragging.middle - dragging.taken,
                )
                .key("lifted"),
        )
    }

    fn row_menu(&self, ui: &Ui, style: &Style, instance: &str) -> View<Shown> {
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
        let mut sections = vec![vec![
            item(gettext("Move Up"), Message::Step(instance.to_owned(), true)).sensitive(!first),
            item(
                gettext("Move Down"),
                Message::Step(instance.to_owned(), false),
            )
            .sensitive(!last),
        ]];
        let lanes = [
            gettext("Move to Start"),
            gettext("Move to Centre"),
            gettext("Move to End"),
        ];
        sections.push(
            lanes
                .into_iter()
                .enumerate()
                .map(|(index, label)| {
                    item(label, Message::ToLane(instance.to_owned(), index))
                        .sensitive(lane != Some(index))
                })
                .collect(),
        );
        let (other, label) = match self.owner {
            Owner::Panel => (Place::Dock, gettext("Move to Dock")),
            Owner::Dock => (Place::Panel, gettext("Move to Panel")),
        };
        if self.fits_in(other, instance) {
            sections.push(vec![item(label, Message::MoveOver(instance.to_owned()))]);
        }
        menu(style, sections)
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
            Place::Panel => self.panel.as_ref().is_some_and(|panel| {
                meridian_applets::layouts(panel)
                    .values()
                    .flatten()
                    .any(|placement| placement.kind() == kind)
            }),
            Place::Dock => self.dock.as_ref().is_some_and(|dock| {
                meridian_applets::dock_applets(dock)
                    .iter()
                    .any(|placed| meridian_applets::kind(placed) == kind)
            }),
        };
        !(offered.once && there)
    }

    fn row(
        &self,
        style: &Style,
        instance: &str,
        editable: bool,
        menu: Option<View<Shown>>,
    ) -> View<Shown> {
        let kind = meridian_applets::kind(instance);
        let offered = self.offered_as(kind);
        let title = offered
            .as_ref()
            .map_or_else(|| kind.to_owned(), |offered| offered.name.clone());
        let subtitle = offered.as_ref().map_or_else(
            || gettext("Not found"),
            |offered| offered.description.clone(),
        );
        let mut prefixes = vec![
            icon("list-drag-handle-symbolic", 16.0)
                .opacity(0.55)
                .drag_handle(),
        ];
        if let Some(offered) = &offered {
            prefixes.push(applet_icon(&offered.icon));
        }
        let mut more = row_button(
            "view-more-symbolic",
            &gettext("Move"),
            Shown::Open(menu_id(instance)),
        );
        if let Some(menu) = menu {
            more = more
                .popover(Side::Bottom, menu)
                .on_popover_dismissed(Shown::Dismiss);
        }
        let mut suffixes = vec![more];
        if offered.is_some_and(|offered| {
            !offered.settings.is_empty()
                || ["window", "show-apps", "apps", "minimized"].contains(&offered.id.as_str())
        }) {
            suffixes.push(row_button(
                "emblem-system-symbolic",
                &gettext("Applet Settings"),
                self.told(Message::Settings(instance.to_owned())),
            ));
        }
        suffixes.push(row_button(
            "list-remove-symbolic",
            &gettext("Remove"),
            self.told(Message::Remove(instance.to_owned())),
        ));
        let row = action_row(style, title, subtitle, prefixes, suffixes, None);
        let (owner, placed) = (self.owner, instance.to_owned());
        let row = if editable {
            row.on_placed(move |spot| Shown::Applets(owner, Message::Row(placed.clone(), spot)))
                .animate(Spring::SWIFT)
        } else {
            row.sensitive(false).opacity(DISABLED)
        };
        row.key(instance.to_owned())
    }

    /// The programs approved to run, each with Revoke; none while there
    /// are none.
    pub fn approved_group(&self, style: &Style) -> Option<View<Shown>> {
        let panel = self.panel.as_ref()?;
        let mut approved: Vec<(String, String, String, String)> = program::enabled(panel)
            .into_iter()
            .map(|(id, (source, commit))| {
                let found = (self.found.iter())
                    .find(|found| found.manifest.id == id && found.source == source);
                let (name, icon_name) = found.map_or_else(
                    || (id.clone(), "application-x-executable-symbolic".to_owned()),
                    |found| (found.manifest.name.clone(), found.manifest.icon.clone()),
                );
                let from = if source == program::LOCAL_SOURCE {
                    gettext("From your applets folder")
                } else if commit.is_empty() {
                    gettext_f("From “{source}”", &[("source", &source)])
                } else {
                    gettext_f(
                        "From “{source}” at {commit}",
                        &[
                            ("source", &source),
                            ("commit", sources::Commit::short(&commit)),
                        ],
                    )
                };
                (name, from, icon_name, id)
            })
            .collect();
        if approved.is_empty() {
            return None;
        }
        approved.sort();
        let revoke = gettext("Revoke");
        let rows = approved.into_iter().map(|(name, from, icon_name, id)| {
            let button = flat_button(
                None,
                Some(revoke.clone()),
                &revoke,
                self.told(Message::Revoke(id.clone())),
            );
            action_row(style, name, from, [applet_icon(&icon_name)], [button], None).key(id)
        });
        Some(
            preferences_group(
                gettext("Approved Applets"),
                gettext(
                    "Programs you allowed to run; placing one again after it is revoked asks again",
                ),
                None,
                Some(boxed_list(style, false, None, rows)),
            )
            .key("approved"),
        )
    }

    pub fn placed_group(&self, group: usize, content: View<Shown>) -> View<Shown> {
        let owner = self.owner;
        content.on_placed(move |spot| Shown::Applets(owner, Message::Group(group, spot)))
    }

    /// The groups of applets, as one area their rows are dragged about in
    /// by their handles; a finger anywhere else scrolls the page.
    pub fn area(&self, groups: Vec<View<Shown>>) -> View<Shown> {
        let owner = self.owner;
        column(groups)
            .spacing(GROUPS_SPACING)
            .on_drag_by_handle(move |drag| Shown::Applets(owner, Message::Dragged(drag)))
            .key("applets-area")
    }

    /// The display row and whether it has applets of its own, while there
    /// is more than one display.
    pub fn display_group(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let panel = self.panel.as_ref()?;
        let displays = Self::displays(ui);
        if displays.len() <= 2 {
            return None;
        }
        let labels: Vec<String> = displays.iter().map(|(_, label)| label.clone()).collect();
        let owner = self.owner;
        let mut rows = vec![
            combo_row(
                style,
                gettext("Display"),
                "",
                &labels,
                self.display.min(labels.len() - 1),
                ui.is_open("applets-display"),
                Shown::Open("applets-display".to_owned()),
                move |at| {
                    Shown::Both(Rc::from([
                        Shown::Dismiss,
                        Shown::Applets(owner, Message::Display(at)),
                    ]))
                },
                Shown::Dismiss,
            )
            .key("display"),
        ];
        let connector = self.connector(ui);
        if !connector.is_empty() {
            let own = Self::has_own_layout(panel, &connector);
            rows.push(
                switch_row(
                    style,
                    gettext("Applets of Its Own"),
                    gettext("Otherwise it has those of every display"),
                    own,
                    self.told(Message::OwnLayout(!own)),
                )
                .key("own"),
            );
        }
        Some(
            preferences_group("", "", None, [boxed_list(style, false, None, rows)])
                .key("applets-display"),
        )
    }

    /// The button resetting the applets to those out of the box.
    pub fn reset_button(&self) -> View<Shown> {
        flat_button(
            None,
            Some(gettext("Reset to Defaults")),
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
            &gettext("Add Applet"),
            self.told(Message::Pick(lane)),
        )
        .key(("add", lane.map(Lane::index)))
    }

    pub fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        match self.open.as_ref()? {
            Open::Picker => Some(self.picker(ui, style)),
            Open::Settings(instance) => self.settings_dialog(ui, style, instance),
            Open::Color { instance, key } => {
                let panel = self.panel.as_ref()?;
                let current = applet_value(panel, instance, key)
                    .and_then(|value| value.str().and_then(parse_hex));
                let id = format!("color:{key}");
                let text = ui
                    .draft(&id)
                    .map_or_else(|| current.map(hex).unwrap_or_default(), str::to_owned);
                let (instance, key, owner) = (instance.clone(), key.clone(), self.owner);
                Some(color_chooser(
                    style,
                    gettext("Choose a Color"),
                    current,
                    &text,
                    move |text| Shown::Draft(id.clone(), text),
                    move |color| {
                        Shown::Applets(
                            owner,
                            Message::Set(instance.clone(), key.clone(), hex(color).to_variant()),
                        )
                    },
                    self.told(Message::Close),
                ))
            }
            Open::Zones {
                instance,
                key,
                search,
            } => {
                let (instance, key, owner) = (instance.clone(), key.clone(), self.owner);
                Some(zones_dialog(
                    style,
                    gettext("Time Zone"),
                    self.zones.as_deref(),
                    search,
                    move |text| Shown::Applets(owner, Message::Search(text)),
                    move |zone| {
                        Shown::Applets(
                            owner,
                            Message::Set(instance.clone(), key.clone(), zone.to_variant()),
                        )
                    },
                    self.told(Message::Close),
                ))
            }
        }
    }

    fn picker(&self, ui: &Ui, style: &Style) -> View<Shown> {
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
                _ if taken => gettext("Placed already"),
                Some(program::LOCAL_SOURCE) if elsewhere => gettext("From your applets folder"),
                Some(source) if elsewhere => gettext_f("From “{source}”", &[("source", source)]),
                _ => offered.description.clone(),
            };
            let picked = Message::Picked(offered.id.clone(), offered.source().map(str::to_owned));
            let row = action_row(
                style,
                offered.name.clone(),
                subtitle,
                [applet_icon(&offered.icon)],
                [],
                (!taken).then(|| self.told(picked)),
            );
            if taken { row.opacity(DISABLED) } else { row }.key((&offered.id, offered.source()))
        });
        // Listed for their authors to see why, and not to be picked.
        let unreadable = self.unreadable.iter().map(|unreadable| {
            let folder = &unreadable.folder;
            let name = folder.file_name().map_or_else(
                || folder.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            let warning = icon("dialog-warning-symbolic", 16.0).foreground(style.warning.color);
            action_row(
                style,
                name,
                unread_because(&unreadable.error),
                [warning],
                [],
                None,
            )
            .key(("unreadable", folder.display().to_string()))
        });
        let rows: Vec<View<Shown>> = rows.chain(unreadable).collect();
        let content =
            preferences_page([boxed_list(style, false, None, rows)]).grows_to(ui.dialog_room());
        dialog(
            style,
            gettext("Add Applet"),
            DIALOG_WIDTH,
            self.told(Message::Close),
            content,
        )
    }

    fn settings_dialog(&self, ui: &Ui, style: &Style, instance: &str) -> Option<View<Shown>> {
        let panel = self.panel.as_ref()?;
        let offered = self.offered_as(meridian_applets::kind(instance))?;
        let mut rows = Vec::new();
        match offered.id.as_str() {
            "window" => {
                rows.push(switch(
                    style,
                    panel,
                    "window-icon",
                    gettext("Show the Icon"),
                    "",
                ));
                rows.push(choices(
                    ui,
                    style,
                    panel,
                    "window-label",
                    gettext("Name It By"),
                    "",
                    vec![
                        Choice::new("title", gettext("Its Title")),
                        Choice::new("app-name", gettext("Its App")),
                        Choice::new("none", gettext("Nothing")),
                    ],
                    None,
                ));
            }
            "show-apps" => {
                if let Some(dock) = &self.dock {
                    rows.push(launcher_icon_row(style, dock));
                }
            }
            "apps" => {
                if let Some(dock) = &self.dock {
                    rows.push(switch(
                        style,
                        dock,
                        "show-running-apps",
                        gettext("Show Running Apps"),
                        gettext("Apps with windows open join the pinned ones"),
                    ));
                }
            }
            "minimized" => {
                if let Some(dock) = &self.dock {
                    rows.push(switch(
                        style,
                        dock,
                        "hide-minimized-apps",
                        gettext("Hide Their Apps"),
                        gettext(
                            "Apps that cannot open another window go while all their windows \
                             are minimized",
                        ),
                    ));
                }
            }
            _ => {}
        }
        let values = applet_settings::values(panel, instance, &offered.settings);
        for (setting, (_, value)) in offered.settings.iter().zip(values) {
            rows.push(self.setting_row(ui, style, instance, setting, &value));
        }
        let content =
            preferences_page([boxed_list(style, false, None, rows)]).grows_to(ui.dialog_room());
        Some(dialog(
            style,
            offered.name,
            DIALOG_WIDTH,
            self.told(Message::Close),
            content,
        ))
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn setting_row(
        &self,
        ui: &Ui,
        style: &Style,
        instance: &str,
        setting: &Setting,
        value: &Variant,
    ) -> View<Shown> {
        let owner = self.owner;
        let (instance, key) = (instance.to_owned(), setting.key.clone());
        let set = {
            let (instance, key) = (instance.clone(), key.clone());
            move |value: Variant| {
                Shown::Applets(owner, Message::Set(instance.clone(), key.clone(), value))
            }
        };
        let id = format!("applet:{instance}:{key}");
        let text = value.str().unwrap_or_default().to_owned();
        let row = match &setting.kind {
            SettingKind::Text => {
                let shown = ui.draft(&id).map_or_else(|| text.clone(), str::to_owned);
                let applied = Shown::Both(Rc::from([
                    set(shown.to_variant()),
                    Shown::Undraft(id.clone()),
                ]));
                let edited = id.clone();
                let field = entry(&shown)
                    .on_input(move |text| Shown::Draft(edited.clone(), text))
                    .on_submit(applied.clone())
                    .align(Align::Fill, Align::Center);
                let apply = (shown != text)
                    .then(|| row_button("object-select-symbolic", &gettext("Apply"), applied));
                entry_row(
                    style,
                    setting.name.clone(),
                    ui.draft(&id).is_some(),
                    shown.is_empty(),
                    field,
                    apply,
                )
            }
            SettingKind::Switch => {
                let on = value.get::<bool>().unwrap_or(false);
                switch_row(style, setting.name.clone(), "", on, set((!on).to_variant()))
            }
            SettingKind::Number(least, most) => {
                let number = value.get::<i32>().unwrap_or(*least);
                let shown = ui
                    .draft(&id)
                    .map_or_else(|| number.to_string(), str::to_owned);
                let edited = id.clone();
                spin_row(
                    style,
                    setting.name.clone(),
                    "",
                    &shown,
                    f64::from(number),
                    Steps::new(f64::from(*least), f64::from(*most), 1.0),
                    move |text| Shown::Draft(edited.clone(), text),
                    move |number| {
                        #[expect(clippy::cast_possible_truncation, reason = "within its steps")]
                        let number = number.round() as i32;
                        Shown::Both(Rc::from([
                            set(number.to_variant()),
                            Shown::Undraft(id.clone()),
                        ]))
                    },
                )
            }
            SettingKind::Choice(choices) => {
                let names: Vec<String> = choices.iter().map(|(_, name)| name.clone()).collect();
                let chosen = choices
                    .iter()
                    .position(|(choice, _)| *choice == text)
                    .unwrap_or(0);
                let values: Vec<String> =
                    choices.iter().map(|(choice, _)| choice.clone()).collect();
                combo_row(
                    style,
                    setting.name.clone(),
                    "",
                    &names,
                    chosen,
                    ui.is_open(&id),
                    Shown::Open(id.clone()),
                    move |at| Shown::Both(Rc::from([Shown::Dismiss, set(values[at].to_variant())])),
                    Shown::Dismiss,
                )
            }
            SettingKind::Color => {
                let color = parse_hex(&text);
                let swatch = empty()
                    .least(24.0, 24.0)
                    .radius(6.0)
                    .fill(color.map_or([0.0; 4], meridian_toolkit::color_of))
                    .border(1.0, Paint::Current(0.15))
                    .align(Align::Center, Align::Center);
                action_row(
                    style,
                    setting.name.clone(),
                    "",
                    [],
                    [swatch],
                    Some(self.told(Message::Color(instance.clone(), key.clone()))),
                )
            }
            SettingKind::File { folder, filters } => {
                let (sender, title) = (self.sender.clone(), setting.name.clone());
                let (folder, filters) = (*folder, filters.clone());
                let clear = (!text.is_empty()).then(|| {
                    row_button(
                        "edit-clear-symbolic",
                        &gettext("Clear"),
                        set("".to_variant()),
                    )
                });
                let pressed = Shown::Choose(Rc::new(move || {
                    let (sender, title, set) = (sender.clone(), title.clone(), set.clone());
                    let filters = filters.clone();
                    glib::spawn_future_local(async move {
                        let patterns: Vec<&str> = filters.iter().map(String::as_str).collect();
                        let named = [(title.as_str(), patterns.as_slice())];
                        let chosen = chooser::choose(chooser::Asked {
                            title: &title,
                            folder,
                            multiple: false,
                            filters: if patterns.is_empty() { &[] } else { &named },
                        })
                        .await;
                        match chosen {
                            Ok(paths) => {
                                if let Some(path) = paths.first() {
                                    sender.send(set(path.display().to_string().to_variant()));
                                }
                            }
                            Err(error) => tracing::warn!("no file chosen: {error}"),
                        }
                    });
                }));
                action_row(style, setting.name.clone(), text, [], clear, Some(pressed))
            }
            SettingKind::Secret => {
                let described = if text.is_empty() {
                    gettext("Not Set")
                } else {
                    gettext("Kept in the Keyring")
                };
                let clear = (!text.is_empty()).then(|| {
                    row_button(
                        "edit-clear-symbolic",
                        &gettext("Clear"),
                        self.told(Message::ClearSecret(instance.clone(), key.clone())),
                    )
                });
                let asked = Message::AskSecret(instance.clone(), key.clone(), setting.name.clone());
                action_row(
                    style,
                    setting.name.clone(),
                    described,
                    [],
                    clear,
                    Some(self.told(asked)),
                )
            }
            SettingKind::TimeZone => {
                let described = if text.is_empty() {
                    gettext("The Local Time")
                } else {
                    describe_zone(&text)
                };
                let local = (!text.is_empty()).then(|| {
                    row_button(
                        "edit-undo-symbolic",
                        &gettext("The Local Time"),
                        set("".to_variant()),
                    )
                });
                action_row(
                    style,
                    setting.name.clone(),
                    described,
                    [],
                    local,
                    Some(self.told(Message::Zones(instance.clone(), key.clone()))),
                )
            }
        };
        row.key(key)
    }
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

fn copy_settings(panel: &gio::Settings, from: &str, to: &str) {
    let kept = applet_settings::kept(panel, from);
    let secrets = kept.values().any(|value| {
        value
            .str()
            .is_some_and(|marked| marked.starts_with(applet_settings::SECRET_KEPT))
    });
    for (key, value) in &kept {
        applet_settings::set(panel, to, key, value);
    }
    if !secrets {
        return;
    }
    let (from, to) = (from.to_owned(), to.to_owned());
    glib::spawn_future_local(async move {
        let copied = async {
            for (key, secret) in meridian_applets::secrets::read(&from).await? {
                let label = gettext_f(
                    "Applet setting “{key}” of {instance}",
                    &[("key", &key), ("instance", &to)],
                );
                meridian_applets::secrets::store(&to, &key, &label, &secret).await?;
            }
            Ok::<(), glib::Error>(())
        };
        if let Err(error) = copied.await {
            tracing::warn!("the secrets of {from} were not copied to {to}: {error}");
        }
    });
}

fn applet_icon<M>(name: &str) -> View<M> {
    const SIZE: f32 = 16.0;
    if name.starts_with('/') {
        picture(name).least(SIZE, SIZE)
    } else {
        icon(name, SIZE)
    }
}

fn unread_because(error: &ManifestError) -> String {
    match error {
        ManifestError::Unreadable { source, .. } => gettext_f(
            "Its manifest cannot be read: {error}",
            &[("error", source.message())],
        ),
        ManifestError::Missing { key, .. } => {
            gettext_f("Its manifest has no {key}", &[("key", key)])
        }
        ManifestError::Id { id, .. } => {
            gettext_f("Its id “{id}” is not an author and a name", &[("id", id)])
        }
        ManifestError::Outside { exec, .. } => gettext_f(
            "Its program “{program}” is not in its folder",
            &[("program", exec)],
        ),
        ManifestError::Protocol { protocol, .. } => gettext_f(
            "It is written for protocol {protocol}, newer than this version speaks",
            &[("protocol", protocol)],
        ),
    }
}

fn applet_value(panel: &gio::Settings, instance: &str, key: &str) -> Option<Variant> {
    applet_settings::kept(panel, instance).remove(key)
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
    let mut content = Vec::new();
    if let Some(name) = icon_name {
        content.push(icon(name, 16.0).align(Align::Center, Align::Center));
    }
    if let Some(text) = text {
        content.push(
            label(text)
                .font(meridian_toolkit::HEADING_FONT)
                .align(Align::Center, Align::Center),
        );
    }
    let sides = if content.len() == 1 && icon_name.is_some() {
        9.0
    } else {
        10.0
    };
    let button = overlay([row(content).spacing(6.0).margin(Sides {
        left: sides,
        right: sides,
        ..Sides::default()
    })])
    .least(34.0, 34.0)
    .radius(8.0)
    .hovered_fill(Paint::Current(0.07))
    .pressed_fill(Paint::Current(0.16))
    .on_press(pressed)
    .align(Align::Center, Align::Center);
    if tooltip.is_empty() {
        button
    } else {
        button.tooltip(tooltip)
    }
}

/// A row choosing the icon of Show Apps in `dock`: one of a few, the
/// distribution's logo, or an image.
pub fn launcher_icon_row(style: &Style, dock: &gio::Settings) -> View<Shown> {
    let mut presets = vec![
        ("view-app-grid-symbolic".to_owned(), gettext("Grid")),
        ("view-grid-symbolic".to_owned(), gettext("Squares")),
        ("open-menu-symbolic".to_owned(), gettext("Menu")),
    ];
    if let Some(logo) = glib::os_info("LOGO") {
        let distribution =
            glib::os_info("NAME").map_or_else(|| gettext("Distribution"), Into::into);
        presets.push((
            logo.into(),
            gettext_f("{distribution} Logo", &[("distribution", &distribution)]),
        ));
    }
    let shown = dock.string("launcher-icon");
    let chosen = presets.iter().position(|(name, _)| *name == shown);
    let toggles = presets.into_iter().map(|(name, tooltip)| {
        (
            icon(name.clone(), 16.0),
            tooltip,
            Shown::Write(dock.clone(), "launcher-icon", name.to_variant()),
        )
    });
    // The button shows the image chosen, while it is the one in the dock.
    let image = if chosen.is_none() && glib::Uri::is_valid(&shown, glib::UriFlags::NONE).is_ok() {
        gio::File::for_uri(&shown)
            .path()
            .map(|path| meridian_toolkit::picture(path).least(16.0, 16.0))
    } else {
        None
    }
    .unwrap_or_else(|| icon("image-x-generic-symbolic", 16.0));
    let kept = dock.clone();
    let choose = Shown::Choose(Rc::new(move || {
        let kept = kept.clone();
        glib::spawn_future_local(async move {
            let chosen = chooser::choose(chooser::Asked {
                title: &gettext("Choose an Image"),
                folder: false,
                multiple: false,
                filters: &[(
                    &gettext("Images"),
                    &[
                        "*.png", "*.jpg", "*.jpeg", "*.svg", "*.webp", "*.gif", "*.bmp",
                    ],
                )],
            })
            .await;
            match chosen {
                Ok(paths) => {
                    if let Some(path) = paths.first() {
                        write(
                            &kept,
                            "launcher-icon",
                            &gio::File::for_path(path).uri().to_variant(),
                        );
                    }
                }
                Err(error) => tracing::warn!("no image chosen: {error}"),
            }
        });
    }));
    let choose = overlay([image.align(Align::Center, Align::Center)])
        .least(34.0, 34.0)
        .radius(8.0)
        .hovered_fill(Paint::Current(0.07))
        .pressed_fill(Paint::Current(0.16))
        .tooltip(gettext("Choose Image…"))
        .on_press(choose)
        .align(Align::Center, Align::Center)
        .key("choose");
    action_row(
        style,
        gettext("Icon"),
        "",
        [],
        [toggle_group(style, toggles, chosen).key("icons"), choose],
        None,
    )
    .key("launcher-icon")
}

#[cfg(test)]
mod tests {
    use super::step;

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
}
