//! Client-side system tray (`org.kde.StatusNotifierItem` +
//! `com.canonical.dbusmenu`) for Meridian toolkit apps.
//!
//! Exports a status icon at `/StatusNotifierItem` and a declarative menu at
//! `/MenuBar`, registers with `org.kde.StatusNotifierWatcher`, automatically
//! re-registers if the watcher restarts, and surfaces clicks, scrolls, and
//! menu item activations through [`Tray::events`].
//!
//! ```
//! use meridian_toolkit::tray::{TrayMenuItem, TraySpec, TrayStatus};
//!
//! let spec = TraySpec::new("org.example.Sync", "Sync")
//!     .status(TrayStatus::Active)
//!     .icon_name("emblem-synchronizing-symbolic")
//!     .menu([
//!         TrayMenuItem::item("open", "Open"),
//!         TrayMenuItem::separator(),
//!         TrayMenuItem::item("quit", "Quit"),
//!     ]);
//! assert_eq!(spec.menu.len(), 3);
//! ```

use std::{
    any::Any,
    cell::RefCell,
    collections::HashMap,
    hash::{Hash, Hasher},
    rc::{Rc, Weak},
    time::Duration,
};

use futures_util::StreamExt;
use meridian_loop::bus::{self, Outbox, Return};
use zbus::{
    MessageStream,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

use crate::{sender::Sender, subscription::Subscription};

const WATCHER_BUS: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";

const ITEM_PATH: &str = "/StatusNotifierItem";
const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";

const MENU_PATH: &str = "/MenuBar";
const MENU_IFACE: &str = "com.canonical.dbusmenu";

/// Timeout for D-Bus calls to `StatusNotifierWatcher`.
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// Maximum menu items encoded into a single `GetLayout` response (matches the
/// shell's tray menu bound).
const MAX_MENU_ITEMS: usize = 500;

/// Maximum submenu nesting depth encoded into `GetLayout`.
const MAX_MENU_DEPTH: usize = 8;

/// Maximum queued tray events kept before a subscriber attaches.
const MAX_QUEUED_EVENTS: usize = 64;

/// Cap on retained action-key to numeric-id entries so dynamically generated
/// menu keys cannot grow the ID table without bound.
const MAX_KNOWN_IDS: usize = MAX_MENU_ITEMS * 4;

const ROOT_INTROSPECTION: &str =
    r#"<node><node name="StatusNotifierItem"/><node name="MenuBar"/></node>"#;

const ITEM_INTROSPECTION: &str = r#"<node>
  <interface name="org.kde.StatusNotifierItem">
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="WindowId" type="u" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconThemePath" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionIconName" type="s" access="read"/>
    <property name="AttentionIconPixmap" type="a(iiay)" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <method name="ContextMenu">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="Activate">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="SecondaryActivate">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="Scroll">
      <arg name="delta" type="i" direction="in"/>
      <arg name="orientation" type="s" direction="in"/>
    </method>
    <method name="ProvideXdgActivationToken">
      <arg name="token" type="s" direction="in"/>
    </method>
    <signal name="NewTitle"/>
    <signal name="NewIcon"/>
    <signal name="NewAttentionIcon"/>
    <signal name="NewToolTip"/>
    <signal name="NewStatus"><arg type="s"/></signal>
  </interface>
</node>"#;

const MENU_INTROSPECTION: &str = r#"<node>
  <interface name="com.canonical.dbusmenu">
    <property name="Version" type="u" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
    <method name="GetLayout">
      <arg name="parentId" type="i" direction="in"/>
      <arg name="recursionDepth" type="i" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="revision" type="u" direction="out"/>
      <arg name="layout" type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="GetGroupProperties">
      <arg name="ids" type="ai" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="properties" type="a(ia{sv})" direction="out"/>
    </method>
    <method name="GetProperty">
      <arg name="id" type="i" direction="in"/>
      <arg name="name" type="s" direction="in"/>
      <arg name="value" type="v" direction="out"/>
    </method>
    <method name="Event">
      <arg name="id" type="i" direction="in"/>
      <arg name="eventId" type="s" direction="in"/>
      <arg name="data" type="v" direction="in"/>
      <arg name="timestamp" type="u" direction="in"/>
    </method>
    <method name="AboutToShow">
      <arg name="id" type="i" direction="in"/>
      <arg name="needUpdate" type="b" direction="out"/>
    </method>
    <signal name="LayoutUpdated">
      <arg name="revision" type="u"/>
      <arg name="parent" type="i"/>
    </signal>
  </interface>
</node>"#;

/// Visibility and attention state of a tray icon.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrayStatus {
    /// Icon is hidden behind the overflow chevron until the user reveals it.
    Passive,
    /// Icon is visible in the bar.
    #[default]
    Active,
    /// Icon requests user attention (for example unread messages).
    NeedsAttention,
}

impl TrayStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Passive => "Passive",
            Self::Active => "Active",
            Self::NeedsAttention => "NeedsAttention",
        }
    }
}

/// Functional category reported on `org.kde.StatusNotifierItem.Category`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrayCategory {
    #[default]
    ApplicationStatus,
    Communications,
    SystemServices,
    Hardware,
}

impl TrayCategory {
    fn as_str(self) -> &'static str {
        match self {
            Self::ApplicationStatus => "ApplicationStatus",
            Self::Communications => "Communications",
            Self::SystemServices => "SystemServices",
            Self::Hardware => "Hardware",
        }
    }
}

type WirePixmap = (i32, i32, Vec<u8>);
type WireToolTip = (String, Vec<WirePixmap>, String, String);
type WireMenuNode = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

/// Icon image in `StatusNotifierItem` ARGB32 network byte order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayPixmap {
    pub width: i32,
    pub height: i32,
    /// Four bytes per pixel in big-endian ARGB (`[A, R, G, B]`).
    pub argb32: Vec<u8>,
}

impl TrayPixmap {
    /// Builds a [`TrayPixmap`] from straight RGBA8 pixels (`[R, G, B, A]`).
    #[must_use]
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Self> {
        let w = i32::try_from(width).ok()?;
        let h = i32::try_from(height).ok()?;
        let expected = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        if expected == 0 || rgba.len() < expected {
            return None;
        }
        let mut argb32 = Vec::with_capacity(expected);
        for pixel in rgba[..expected].as_chunks::<4>().0 {
            argb32.extend_from_slice(&[pixel[3], pixel[0], pixel[1], pixel[2]]);
        }
        Some(Self {
            width: w,
            height: h,
            argb32,
        })
    }

    fn as_wire(&self) -> WirePixmap {
        (self.width, self.height, self.argb32.clone())
    }
}

/// Tooltip shown when hovering the tray icon.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[must_use]
pub struct TrayToolTip {
    pub icon_name: String,
    pub icon_pixmap: Vec<TrayPixmap>,
    pub title: String,
    pub description: String,
}

impl TrayToolTip {
    /// Creates a tooltip headed by `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    /// Sets secondary body text shown under the tooltip title.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Sets the themed icon name shown in the tooltip.
    pub fn icon_name(mut self, name: impl Into<String>) -> Self {
        self.icon_name = name.into();
        self
    }

    /// Sets explicit ARGB32 pixmap icons shown in the tooltip.
    pub fn icon_pixmap(mut self, pixmaps: Vec<TrayPixmap>) -> Self {
        self.icon_pixmap = pixmaps;
        self
    }

    fn as_wire(&self) -> WireToolTip {
        (
            self.icon_name.clone(),
            self.icon_pixmap.iter().map(TrayPixmap::as_wire).collect(),
            self.title.clone(),
            self.description.clone(),
        )
    }
}

/// Check or radio state on a [`TrayMenuItem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayToggle {
    Checkmark(bool),
    Radio(bool),
}

/// Declarative item in a system tray's `com.canonical.dbusmenu`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct TrayMenuItem {
    kind: MenuItemKind,
    enabled: bool,
    visible: bool,
    icon_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MenuItemKind {
    Action {
        id: String,
        label: String,
        toggle: Option<TrayToggle>,
    },
    Submenu {
        label: String,
        children: Vec<TrayMenuItem>,
    },
    Separator,
}

impl TrayMenuItem {
    /// A clickable menu item delivering [`TrayEvent::MenuItem`] with `id`.
    pub fn item(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            kind: MenuItemKind::Action {
                id: id.into(),
                label: label.into(),
                toggle: None,
            },
            enabled: true,
            visible: true,
            icon_name: None,
        }
    }

    /// A checkable menu item delivering [`TrayEvent::MenuItem`] with `id`.
    pub fn check(id: impl Into<String>, label: impl Into<String>, checked: bool) -> Self {
        Self {
            kind: MenuItemKind::Action {
                id: id.into(),
                label: label.into(),
                toggle: Some(TrayToggle::Checkmark(checked)),
            },
            enabled: true,
            visible: true,
            icon_name: None,
        }
    }

    /// A radio menu item delivering [`TrayEvent::MenuItem`] with `id`.
    pub fn radio(id: impl Into<String>, label: impl Into<String>, selected: bool) -> Self {
        Self {
            kind: MenuItemKind::Action {
                id: id.into(),
                label: label.into(),
                toggle: Some(TrayToggle::Radio(selected)),
            },
            enabled: true,
            visible: true,
            icon_name: None,
        }
    }

    /// A submenu holding nested items.
    pub fn submenu(
        label: impl Into<String>,
        children: impl IntoIterator<Item = TrayMenuItem>,
    ) -> Self {
        Self {
            kind: MenuItemKind::Submenu {
                label: label.into(),
                children: children.into_iter().collect(),
            },
            enabled: true,
            visible: true,
            icon_name: None,
        }
    }

    /// A horizontal separator line between menu sections.
    pub fn separator() -> Self {
        Self {
            kind: MenuItemKind::Separator,
            enabled: true,
            visible: true,
            icon_name: None,
        }
    }

    /// Enables or disables interaction on this menu item.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Shows or hides this menu item without removing it from the layout.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Sets the themed icon name displayed beside this menu item.
    pub fn icon_name(mut self, name: impl Into<String>) -> Self {
        self.icon_name = Some(name.into());
        self
    }
}

/// Complete state of a system tray icon and its menu.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct TraySpec {
    pub id: String,
    pub title: String,
    pub category: TrayCategory,
    pub status: TrayStatus,
    pub icon_name: String,
    pub icon_theme_path: String,
    pub icon_pixmap: Vec<TrayPixmap>,
    pub attention_icon_name: String,
    pub attention_icon_pixmap: Vec<TrayPixmap>,
    pub tooltip: TrayToolTip,
    pub item_is_menu: bool,
    pub menu: Vec<TrayMenuItem>,
}

impl TraySpec {
    /// Creates a tray specification with stable `id` and display `title`.
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        let title = title.into();
        Self {
            id: id.into(),
            tooltip: TrayToolTip::new(title.clone()),
            title,
            category: TrayCategory::ApplicationStatus,
            status: TrayStatus::Active,
            icon_name: String::new(),
            icon_theme_path: String::new(),
            icon_pixmap: Vec::new(),
            attention_icon_name: String::new(),
            attention_icon_pixmap: Vec::new(),
            item_is_menu: false,
            menu: Vec::new(),
        }
    }

    /// Sets the `StatusNotifierItem` functional category.
    pub fn category(mut self, category: TrayCategory) -> Self {
        self.category = category;
        self
    }

    /// Sets whether the tray icon is passive, active, or requesting attention.
    pub fn status(mut self, status: TrayStatus) -> Self {
        self.status = status;
        self
    }

    /// Sets the themed icon name shown in the tray.
    pub fn icon_name(mut self, name: impl Into<String>) -> Self {
        self.icon_name = name.into();
        self
    }

    /// Sets an extra icon theme directory searched for custom tray icon names.
    pub fn icon_theme_path(mut self, path: impl Into<String>) -> Self {
        self.icon_theme_path = path.into();
        self
    }

    /// Sets explicit ARGB32 icon pixmaps used when no themed icon name is set.
    pub fn icon_pixmap(mut self, pixmaps: Vec<TrayPixmap>) -> Self {
        self.icon_pixmap = pixmaps;
        self
    }

    /// Sets the themed icon name shown while status is [`TrayStatus::NeedsAttention`].
    pub fn attention_icon_name(mut self, name: impl Into<String>) -> Self {
        self.attention_icon_name = name.into();
        self
    }

    /// Sets explicit ARGB32 pixmaps shown while status is [`TrayStatus::NeedsAttention`].
    pub fn attention_icon_pixmap(mut self, pixmaps: Vec<TrayPixmap>) -> Self {
        self.attention_icon_pixmap = pixmaps;
        self
    }

    /// Sets the hover tooltip displayed by the tray host.
    pub fn tooltip(mut self, tooltip: TrayToolTip) -> Self {
        self.tooltip = tooltip;
        self
    }

    /// Tells the tray host that primary clicks open the menu directly.
    pub fn item_is_menu(mut self, is_menu: bool) -> Self {
        self.item_is_menu = is_menu;
        self
    }

    /// Sets the declarative `dbusmenu` items exposed by this tray icon.
    pub fn menu(mut self, items: impl IntoIterator<Item = TrayMenuItem>) -> Self {
        self.menu = items.into_iter().collect();
        self
    }
}

/// Interaction delivered from the desktop tray host.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    /// Primary click on the tray icon.
    Activate {
        /// Optional `xdg_activation_v1` token for raising the app window via
        /// [`Sender::activate`].
        activation_token: Option<String>,
    },
    /// Secondary (middle) click on the tray icon.
    SecondaryActivate { activation_token: Option<String> },
    /// Mouse wheel or touchpad scroll over the tray icon.
    Scroll { delta: i32, orientation: String },
    /// A menu item identified by its [`TrayMenuItem::item`] string `id` was clicked.
    MenuItem {
        id: String,
        activation_token: Option<String>,
    },
}

struct CompiledNode {
    id: i32,
    props: HashMap<String, OwnedValue>,
    children: Vec<CompiledNode>,
}

struct IdPool {
    next_id: i32,
    action_ids: HashMap<String, i32>,
}

impl IdPool {
    fn new() -> Self {
        Self {
            next_id: 1,
            action_ids: HashMap::new(),
        }
    }

    fn alloc(&mut self) -> i32 {
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        id
    }

    fn id_for_action(&mut self, key: &str) -> i32 {
        if let Some(&id) = self.action_ids.get(key) {
            return id;
        }
        let id = self.alloc();
        self.action_ids.insert(key.to_owned(), id);
        id
    }

    fn prune(&mut self, active: &HashMap<i32, String>) {
        if self.action_ids.len() > MAX_KNOWN_IDS {
            self.action_ids.retain(|_, id| active.contains_key(id));
        }
    }
}

struct CompiledMenu {
    revision: u32,
    root: CompiledNode,
    actions: HashMap<i32, String>,
}

impl CompiledMenu {
    fn compile(revision: u32, items: &[TrayMenuItem], ids: &mut IdPool) -> Self {
        let mut actions = HashMap::new();
        let mut remaining = MAX_MENU_ITEMS;
        let children = compile_items(items, ids, &mut actions, &mut remaining, 0, true);
        ids.prune(&actions);
        let mut root_props = HashMap::new();
        if let Ok(val) = OwnedValue::try_from(Value::from("submenu")) {
            root_props.insert("children-display".to_owned(), val);
        }
        Self {
            revision,
            root: CompiledNode {
                id: 0,
                props: root_props,
                children,
            },
            actions,
        }
    }

    fn find(&self, id: i32) -> Option<&CompiledNode> {
        find_node(&self.root, id)
    }

    fn layout_of(&self, parent_id: i32, depth: i32, filter: &[String]) -> (u32, WireMenuNode) {
        let node = self.find(parent_id).unwrap_or(&self.root);
        let max_depth = if depth < 0 {
            MAX_MENU_DEPTH
        } else {
            usize::try_from(depth).unwrap_or(0).min(MAX_MENU_DEPTH)
        };
        (self.revision, encode_node(node, max_depth, filter))
    }

    fn group_properties(
        &self,
        ids: &[i32],
        filter: &[String],
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let mut out = Vec::new();
        for &id in ids.iter().take(MAX_MENU_ITEMS) {
            if let Some(node) = self.find(id) {
                out.push((id, filter_props(&node.props, filter)));
            }
        }
        out
    }

    fn property(&self, id: i32, name: &str) -> Option<OwnedValue> {
        self.find(id)?.props.get(name)?.try_clone().ok()
    }
}

fn find_node(node: &CompiledNode, id: i32) -> Option<&CompiledNode> {
    if node.id == id {
        return Some(node);
    }
    node.children.iter().find_map(|child| find_node(child, id))
}

fn compile_items(
    items: &[TrayMenuItem],
    ids: &mut IdPool,
    actions: &mut HashMap<i32, String>,
    remaining: &mut usize,
    depth: usize,
    parent_interactive: bool,
) -> Vec<CompiledNode> {
    if depth >= MAX_MENU_DEPTH || *remaining == 0 {
        return Vec::new();
    }
    let mut nodes = Vec::new();
    for item in items {
        if *remaining == 0 {
            break;
        }
        *remaining -= 1;
        let interactive = parent_interactive && item.enabled && item.visible;
        let mut props = HashMap::new();
        insert_prop(&mut props, "visible", item.visible);
        insert_prop(&mut props, "enabled", item.enabled);
        if let Some(icon) = &item.icon_name {
            insert_prop(&mut props, "icon-name", icon.as_str());
        }
        let (id, children) = match &item.kind {
            MenuItemKind::Separator => {
                insert_prop(&mut props, "type", "separator");
                (ids.alloc(), Vec::new())
            }
            MenuItemKind::Action {
                id: key,
                label,
                toggle,
            } => {
                let id = ids.id_for_action(key);
                insert_prop(&mut props, "label", escape_mnemonic(label));
                if let Some(toggle) = toggle {
                    let (kind, state) = match *toggle {
                        TrayToggle::Checkmark(on) => ("checkmark", i32::from(on)),
                        TrayToggle::Radio(on) => ("radio", i32::from(on)),
                    };
                    insert_prop(&mut props, "toggle-type", kind);
                    insert_prop(&mut props, "toggle-state", state);
                }
                if interactive {
                    actions.insert(id, key.clone());
                }
                (id, Vec::new())
            }
            MenuItemKind::Submenu { label, children } => {
                let id = ids.alloc();
                insert_prop(&mut props, "label", escape_mnemonic(label));
                insert_prop(&mut props, "children-display", "submenu");
                let built =
                    compile_items(children, ids, actions, remaining, depth + 1, interactive);
                (id, built)
            }
        };
        nodes.push(CompiledNode {
            id,
            props,
            children,
        });
    }
    nodes
}

fn insert_prop<'a>(
    props: &mut HashMap<String, OwnedValue>,
    key: &str,
    value: impl Into<Value<'a>>,
) {
    if let Ok(owned) = OwnedValue::try_from(value.into()) {
        props.insert(key.to_owned(), owned);
    }
}

fn escape_mnemonic(label: &str) -> String {
    label.replace('_', "__")
}

fn filter_props(
    props: &HashMap<String, OwnedValue>,
    filter: &[String],
) -> HashMap<String, OwnedValue> {
    props
        .iter()
        .filter(|(k, _)| filter.is_empty() || filter.iter().any(|wanted| wanted == *k))
        .filter_map(|(k, v)| Some((k.clone(), v.try_clone().ok()?)))
        .collect()
}

fn encode_node(node: &CompiledNode, depth_left: usize, filter: &[String]) -> WireMenuNode {
    let props = filter_props(&node.props, filter);
    let children = if depth_left == 0 {
        Vec::new()
    } else {
        node.children
            .iter()
            .filter_map(|child| {
                let encoded = encode_node(child, depth_left - 1, filter);
                OwnedValue::try_from(Value::from(encoded)).ok()
            })
            .collect()
    };
    (node.id, props, children)
}

struct State {
    spec: TraySpec,
    ids: IdPool,
    menu: CompiledMenu,
    outbox: Option<Outbox>,
    activation_token: Option<String>,
    events_tx: async_channel::Sender<TrayEvent>,
    events_rx: async_channel::Receiver<TrayEvent>,
}

impl State {
    fn take_token(&mut self) -> Option<String> {
        self.activation_token.take()
    }

    fn emit_event(&self, event: TrayEvent) {
        let _ = self.events_tx.try_send(event);
    }
}

struct Inner {
    state: RefCell<State>,
    task: RefCell<Option<meridian_loop::Task>>,
}

/// Client-side system tray icon and menu registered with
/// `org.kde.StatusNotifierWatcher`. Dropping the last clone unregisters the
/// icon from the desktop bar.
#[derive(Clone)]
pub struct Tray(Rc<Inner>);

impl PartialEq for Tray {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Tray {}

impl Hash for Tray {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Rc::as_ptr(&self.0).hash(state);
    }
}

impl std::fmt::Debug for Tray {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tray").finish_non_exhaustive()
    }
}

impl Tray {
    /// Creates a system tray icon with `spec` and registers it on the session
    /// D-Bus when a session bus is available.
    pub fn new(spec: TraySpec) -> Self {
        let (events_tx, events_rx) = async_channel::bounded(MAX_QUEUED_EVENTS);
        let mut ids = IdPool::new();
        let menu = CompiledMenu::compile(1, &spec.menu, &mut ids);
        let inner = Rc::new(Inner {
            state: RefCell::new(State {
                spec,
                ids,
                menu,
                outbox: None,
                activation_token: None,
                events_tx,
                events_rx,
            }),
            task: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        let task = meridian_loop::Task::start(async move {
            if let Err(error) = serve(weak).await {
                tracing::debug!("tray icon not served on session bus: {error}");
            }
        });
        *inner.task.borrow_mut() = Some(task);
        Self(inner)
    }

    /// Updates the tray icon's properties and menu, emitting the corresponding
    /// `StatusNotifierItem` and `dbusmenu` D-Bus signals for changed fields.
    pub fn update(&self, spec: TraySpec) {
        let mut state = self.0.state.borrow_mut();
        let prev = std::mem::replace(&mut state.spec, spec);
        let next = &state.spec;
        let title_changed = prev.title != next.title;
        let icon_changed = prev.icon_name != next.icon_name
            || prev.icon_theme_path != next.icon_theme_path
            || prev.icon_pixmap != next.icon_pixmap;
        let attention_changed = prev.attention_icon_name != next.attention_icon_name
            || prev.attention_icon_pixmap != next.attention_icon_pixmap;
        let tooltip_changed = prev.tooltip != next.tooltip;
        let status_changed = prev.status != next.status
            || prev.menu.is_empty() != next.menu.is_empty()
            || prev.item_is_menu != next.item_is_menu;
        let menu_changed = prev.menu != next.menu;
        let new_status = next.status.as_str().to_owned();
        if menu_changed {
            let next_rev = state.menu.revision.wrapping_add(1).max(1);
            let menu_items = state.spec.menu.clone();
            state.menu = CompiledMenu::compile(next_rev, &menu_items, &mut state.ids);
        }
        let rev = state.menu.revision;
        let outbox = state.outbox.clone();
        drop(state);

        let Some(outbox) = outbox else {
            return;
        };
        if title_changed {
            outbox.signal(ITEM_PATH, ITEM_IFACE, "NewTitle", &());
        }
        if icon_changed {
            outbox.signal(ITEM_PATH, ITEM_IFACE, "NewIcon", &());
        }
        if attention_changed {
            outbox.signal(ITEM_PATH, ITEM_IFACE, "NewAttentionIcon", &());
        }
        if tooltip_changed {
            outbox.signal(ITEM_PATH, ITEM_IFACE, "NewToolTip", &());
        }
        if status_changed {
            outbox.signal(ITEM_PATH, ITEM_IFACE, "NewStatus", &(new_status,));
        }
        if menu_changed {
            outbox.signal(MENU_PATH, MENU_IFACE, "LayoutUpdated", &(rev, 0_i32));
        }
    }

    /// Returns a clone of the current [`TraySpec`].
    pub fn spec(&self) -> TraySpec {
        self.0.state.borrow().spec.clone()
    }

    /// Subscribes to clicks, scrolls, and menu item activations on this tray icon.
    pub fn events(&self) -> Subscription<TrayEvent> {
        Subscription::new(self.clone(), watch_events)
    }
}

fn watch_events(tray: Tray, sender: Sender<TrayEvent>) -> Box<dyn Any> {
    let rx = tray.0.state.borrow().events_rx.clone();
    Box::new(meridian_loop::Task::start(async move {
        let _keep = tray;
        while let Ok(event) = rx.recv().await {
            sender.send(event);
        }
    }))
}

async fn serve(weak: Weak<Inner>) -> zbus::Result<()> {
    let connection = zbus::connection::Builder::session()?
        .method_timeout(CALL_TIMEOUT)
        .build()
        .await?;
    let mut calls = MessageStream::from(&connection);
    let (outbox, sending) = Outbox::sending(&connection);
    meridian_loop::spawn(sending);
    if let Some(inner) = weak.upgrade() {
        inner.state.borrow_mut().outbox = Some(outbox.clone());
    } else {
        return Ok(());
    }

    let watcher_conn = connection.clone();
    let _watcher = meridian_loop::Task::start(async move {
        if let Ok(owners) = bus::owners(&watcher_conn, WATCHER_BUS).await {
            let mut owners = std::pin::pin!(owners);
            while let Some(owner) = owners.next().await {
                if owner.is_some() {
                    let _ = watcher_conn
                        .call_method(
                            Some(WATCHER_BUS),
                            WATCHER_PATH,
                            Some(WATCHER_IFACE),
                            "RegisterStatusNotifierItem",
                            &(ITEM_PATH,),
                        )
                        .await;
                }
            }
        }
    });

    while let Some(call) = calls.next().await {
        let Ok(call) = call else {
            continue;
        };
        if call.message_type() != zbus::message::Type::MethodCall {
            continue;
        }
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        let answer = dispatch_call(&call, &mut inner.state.borrow_mut());
        outbox.reply(&call, answer);
    }
    Ok(())
}

fn dispatch_call(call: &zbus::Message, state: &mut State) -> Result<Return, bus::Refusal> {
    let header = call.header();
    let path = header.path().map_or("", |p| p.as_str());
    let interface = header.interface().map_or("", |i| i.as_str());
    let member = header.member().map_or("", |m| m.as_str());
    match path {
        "/" => match interface {
            bus::PEER => bus::peer(member),
            bus::INTROSPECTABLE if member == "Introspect" => {
                Ok(Return::with((ROOT_INTROSPECTION,)))
            }
            _ => Err((
                bus::error::UNKNOWN_OBJECT,
                format!("no tray object at {path}"),
            )),
        },
        ITEM_PATH => item_answer(call, state),
        MENU_PATH => menu_answer(call, state),
        _ => Err((
            bus::error::UNKNOWN_OBJECT,
            format!("no tray object at {path}"),
        )),
    }
}

fn item_property(spec: &TraySpec, name: &str) -> Option<OwnedValue> {
    let val = match name {
        "Category" => Value::from(spec.category.as_str()).try_into().ok()?,
        "Id" => Value::from(spec.id.as_str()).try_into().ok()?,
        "Title" => Value::from(spec.title.as_str()).try_into().ok()?,
        "Status" => Value::from(spec.status.as_str()).try_into().ok()?,
        "WindowId" => Value::from(0_u32).try_into().ok()?,
        "IconName" => Value::from(spec.icon_name.as_str()).try_into().ok()?,
        "IconThemePath" => Value::from(spec.icon_theme_path.as_str()).try_into().ok()?,
        "IconPixmap" => {
            let pixmaps: Vec<(i32, i32, Vec<u8>)> =
                spec.icon_pixmap.iter().map(TrayPixmap::as_wire).collect();
            Value::from(pixmaps).try_into().ok()?
        }
        "AttentionIconName" => Value::from(spec.attention_icon_name.as_str())
            .try_into()
            .ok()?,
        "AttentionIconPixmap" => {
            let pixmaps: Vec<(i32, i32, Vec<u8>)> = spec
                .attention_icon_pixmap
                .iter()
                .map(TrayPixmap::as_wire)
                .collect();
            Value::from(pixmaps).try_into().ok()?
        }
        "ToolTip" => Value::from(spec.tooltip.as_wire()).try_into().ok()?,
        "Menu" => {
            let path = if spec.menu.is_empty() { "/" } else { MENU_PATH };
            let obj = OwnedObjectPath::try_from(path).ok()?;
            Value::from(obj).try_into().ok()?
        }
        "ItemIsMenu" => Value::from(spec.item_is_menu).try_into().ok()?,
        _ => return None,
    };
    Some(val)
}

const ITEM_PROPERTY_NAMES: &[&str] = &[
    "Category",
    "Id",
    "Title",
    "Status",
    "WindowId",
    "IconName",
    "IconThemePath",
    "IconPixmap",
    "AttentionIconName",
    "AttentionIconPixmap",
    "ToolTip",
    "Menu",
    "ItemIsMenu",
];

fn item_answer(call: &zbus::Message, state: &mut State) -> Result<Return, bus::Refusal> {
    let header = call.header();
    let member = header.member().map_or("", |m| m.as_str());
    let interface = header.interface().map_or("", |i| i.as_str());
    if interface == bus::PROPERTIES {
        return match member {
            "Get" => {
                let (iface, name) = bus::args::<(String, String)>(call)?;
                if !iface.is_empty() && iface != ITEM_IFACE {
                    return Err((
                        bus::error::UNKNOWN_INTERFACE,
                        format!("no interface {iface}"),
                    ));
                }
                item_property(&state.spec, &name)
                    .map(|val| Return::with((val,)))
                    .ok_or((bus::error::UNKNOWN_PROPERTY, format!("no property {name}")))
            }
            "GetAll" => {
                let (iface,) = bus::args::<(String,)>(call)?;
                if !iface.is_empty() && iface != ITEM_IFACE {
                    return Err((
                        bus::error::UNKNOWN_INTERFACE,
                        format!("no interface {iface}"),
                    ));
                }
                let mut map: HashMap<String, OwnedValue> = HashMap::new();
                for &name in ITEM_PROPERTY_NAMES {
                    if let Some(val) = item_property(&state.spec, name) {
                        map.insert(name.to_owned(), val);
                    }
                }
                Ok(Return::with((map,)))
            }
            _ => Err((
                bus::error::ACCESS_DENIED,
                "tray properties are read only".to_owned(),
            )),
        };
    }
    if let Some(answer) = bus::standard(call, ITEM_PATH, ITEM_INTROSPECTION) {
        return answer;
    }
    match member {
        "ProvideXdgActivationToken" => {
            let (token,) = bus::args::<(String,)>(call)?;
            state.activation_token = (!token.is_empty()).then_some(token);
            Ok(Return::empty())
        }
        "Activate" => {
            let _ = bus::args::<(i32, i32)>(call)?;
            let activation_token = state.take_token();
            state.emit_event(TrayEvent::Activate { activation_token });
            Ok(Return::empty())
        }
        "SecondaryActivate" => {
            let _ = bus::args::<(i32, i32)>(call)?;
            let activation_token = state.take_token();
            state.emit_event(TrayEvent::SecondaryActivate { activation_token });
            Ok(Return::empty())
        }
        "ContextMenu" => {
            let _ = bus::args::<(i32, i32)>(call)?;
            Ok(Return::empty())
        }
        "Scroll" => {
            let (delta, orientation) = bus::args::<(i32, String)>(call)?;
            state.emit_event(TrayEvent::Scroll { delta, orientation });
            Ok(Return::empty())
        }
        other => Err((bus::error::UNKNOWN_METHOD, format!("no method {other}"))),
    }
}

fn menu_property(spec: &TraySpec, name: &str) -> Option<OwnedValue> {
    let val = match name {
        "Version" => Value::from(3_u32).try_into().ok()?,
        "Status" => Value::from("normal").try_into().ok()?,
        "TextDirection" => Value::from("ltr").try_into().ok()?,
        "IconThemePath" => {
            let paths: Vec<String> = if spec.icon_theme_path.is_empty() {
                Vec::new()
            } else {
                vec![spec.icon_theme_path.clone()]
            };
            Value::from(paths).try_into().ok()?
        }
        _ => return None,
    };
    Some(val)
}

fn menu_answer(call: &zbus::Message, state: &mut State) -> Result<Return, bus::Refusal> {
    let header = call.header();
    let member = header.member().map_or("", |m| m.as_str());
    let interface = header.interface().map_or("", |i| i.as_str());
    if interface == bus::PROPERTIES {
        return match member {
            "Get" => {
                let (iface, name) = bus::args::<(String, String)>(call)?;
                if !iface.is_empty() && iface != MENU_IFACE {
                    return Err((
                        bus::error::UNKNOWN_INTERFACE,
                        format!("no interface {iface}"),
                    ));
                }
                menu_property(&state.spec, &name)
                    .map(|val| Return::with((val,)))
                    .ok_or((bus::error::UNKNOWN_PROPERTY, format!("no property {name}")))
            }
            "GetAll" => {
                let (iface,) = bus::args::<(String,)>(call)?;
                if !iface.is_empty() && iface != MENU_IFACE {
                    return Err((
                        bus::error::UNKNOWN_INTERFACE,
                        format!("no interface {iface}"),
                    ));
                }
                let mut map: HashMap<String, OwnedValue> = HashMap::new();
                for name in ["Version", "Status", "TextDirection", "IconThemePath"] {
                    if let Some(val) = menu_property(&state.spec, name) {
                        map.insert(name.to_owned(), val);
                    }
                }
                Ok(Return::with((map,)))
            }
            _ => Err((
                bus::error::ACCESS_DENIED,
                "menu properties are read only".to_owned(),
            )),
        };
    }
    if let Some(answer) = bus::standard(call, MENU_PATH, MENU_INTROSPECTION) {
        return answer;
    }
    match member {
        "AboutToShow" => {
            let _ = bus::args::<(i32,)>(call)?;
            Ok(Return::with((false,)))
        }
        "GetLayout" => {
            let (parent_id, depth, props) = bus::args::<(i32, i32, Vec<String>)>(call)?;
            let layout = state.menu.layout_of(parent_id, depth, &props);
            Ok(Return::with(layout))
        }
        "GetGroupProperties" => {
            let (ids, props) = bus::args::<(Vec<i32>, Vec<String>)>(call)?;
            let group = state.menu.group_properties(&ids, &props);
            Ok(Return::with((group,)))
        }
        "GetProperty" => {
            let (id, name) = bus::args::<(i32, String)>(call)?;
            state
                .menu
                .property(id, &name)
                .map(|val| Return::with((val,)))
                .ok_or((
                    bus::error::UNKNOWN_PROPERTY,
                    format!("no menu property {name} on {id}"),
                ))
        }
        "Event" => {
            let (id, event_id, _data, _timestamp) =
                bus::args::<(i32, String, OwnedValue, u32)>(call)?;
            if event_id == "clicked"
                && let Some(action) = state.menu.actions.get(&id).cloned()
            {
                let activation_token = state.take_token();
                state.emit_event(TrayEvent::MenuItem {
                    id: action,
                    activation_token,
                });
            }
            Ok(Return::empty())
        }
        other => Err((bus::error::UNKNOWN_METHOD, format!("no method {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> State {
        let spec = TraySpec::new("org.example.Tray", "Example")
            .category(TrayCategory::Communications)
            .status(TrayStatus::NeedsAttention)
            .icon_name("mail-unread-symbolic")
            .attention_icon_name("mail-mark-important-symbolic")
            .tooltip(TrayToolTip::new("Example").description("2 unread"))
            .menu([
                TrayMenuItem::item("show", "Show_Window"),
                TrayMenuItem::check("mute", "Mute", true),
                TrayMenuItem::separator(),
                TrayMenuItem::submenu("Status", [TrayMenuItem::radio("away", "Away", false)]),
                TrayMenuItem::item("quit", "Quit"),
            ]);
        let (events_tx, events_rx) = async_channel::bounded(MAX_QUEUED_EVENTS);
        let mut ids = IdPool::new();
        let menu = CompiledMenu::compile(1, &spec.menu, &mut ids);
        State {
            spec,
            ids,
            menu,
            outbox: None,
            activation_token: None,
            events_tx,
            events_rx,
        }
    }

    #[test]
    fn tray_pixmap_converts_rgba_to_network_argb32() {
        let pix = TrayPixmap::from_rgba(2, 1, &[0x11, 0x22, 0x33, 0xFF, 0x44, 0x55, 0x66, 0x80])
            .expect("valid rgba");
        assert_eq!((pix.width, pix.height), (2, 1));
        assert_eq!(
            pix.argb32,
            vec![0xFF, 0x11, 0x22, 0x33, 0x80, 0x44, 0x55, 0x66]
        );
        assert!(TrayPixmap::from_rgba(2, 2, &[0; 4]).is_none());
    }

    #[test]
    fn dbusmenu_encodes_items_checks_submenus_separators_and_escapes_underscores() {
        let state = test_state();
        let (rev, (root_id, _, children)) = state.menu.layout_of(0, -1, &[]);
        assert_eq!(rev, 1);
        assert_eq!(root_id, 0);
        assert_eq!(children.len(), 5);

        let decode = |v: &OwnedValue| -> (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>) {
            v.try_clone().unwrap().try_into().unwrap()
        };
        let (show_id, show_props, _) = decode(&children[0]);
        assert_eq!(
            String::try_from(show_props["label"].try_clone().unwrap()).unwrap(),
            "Show__Window"
        );
        assert_eq!(
            state.menu.actions.get(&show_id).map(String::as_str),
            Some("show")
        );

        let (_, mute_props, _) = decode(&children[1]);
        assert_eq!(
            String::try_from(mute_props["toggle-type"].try_clone().unwrap()).unwrap(),
            "checkmark"
        );
        assert_eq!(
            i32::try_from(mute_props["toggle-state"].try_clone().unwrap()).unwrap(),
            1
        );

        let (_, sep_props, _) = decode(&children[2]);
        assert_eq!(
            String::try_from(sep_props["type"].try_clone().unwrap()).unwrap(),
            "separator"
        );

        let (_, sub_props, sub_children) = decode(&children[3]);
        assert_eq!(
            String::try_from(sub_props["children-display"].try_clone().unwrap()).unwrap(),
            "submenu"
        );
        assert_eq!(sub_children.len(), 1);
        let (away_id, away_props, _) = decode(&sub_children[0]);
        assert_eq!(
            String::try_from(away_props["toggle-type"].try_clone().unwrap()).unwrap(),
            "radio"
        );
        assert_eq!(
            i32::try_from(away_props["toggle-state"].try_clone().unwrap()).unwrap(),
            0
        );
        assert_eq!(
            state.menu.actions.get(&away_id).map(String::as_str),
            Some("away")
        );
    }

    #[test]
    fn sni_and_dbusmenu_calls_forward_activation_tokens_and_events() {
        fn make_call<T: serde::Serialize + zbus::zvariant::DynamicType>(
            path: &str,
            iface: &str,
            member: &str,
            body: &T,
        ) -> zbus::Message {
            zbus::Message::method_call(path, member)
                .unwrap()
                .interface(iface)
                .unwrap()
                .build(body)
                .unwrap()
        }

        let mut state = test_state();

        // Token stashed before Activate is delivered once and cleared.
        let tok = make_call(
            ITEM_PATH,
            ITEM_IFACE,
            "ProvideXdgActivationToken",
            &("tok-123",),
        );
        dispatch_call(&tok, &mut state).unwrap();
        let act = make_call(ITEM_PATH, ITEM_IFACE, "Activate", &(0_i32, 0_i32));
        dispatch_call(&act, &mut state).unwrap();
        assert_eq!(
            state.events_rx.try_recv().unwrap(),
            TrayEvent::Activate {
                activation_token: Some("tok-123".to_owned())
            }
        );

        // Next call without a new token delivers None.
        let sec = make_call(ITEM_PATH, ITEM_IFACE, "SecondaryActivate", &(0_i32, 0_i32));
        dispatch_call(&sec, &mut state).unwrap();
        assert_eq!(
            state.events_rx.try_recv().unwrap(),
            TrayEvent::SecondaryActivate {
                activation_token: None
            }
        );

        // Scroll event.
        let scroll = make_call(ITEM_PATH, ITEM_IFACE, "Scroll", &(120_i32, "vertical"));
        dispatch_call(&scroll, &mut state).unwrap();
        assert_eq!(
            state.events_rx.try_recv().unwrap(),
            TrayEvent::Scroll {
                delta: 120,
                orientation: "vertical".to_owned()
            }
        );

        // Menu click resolves numeric id back to string key and consumes token.
        let quit_id = state
            .menu
            .actions
            .iter()
            .find_map(|(&num, key)| (key == "quit").then_some(num))
            .expect("quit id");
        let tok2 = make_call(
            ITEM_PATH,
            ITEM_IFACE,
            "ProvideXdgActivationToken",
            &("tok-menu",),
        );
        dispatch_call(&tok2, &mut state).unwrap();
        let click = make_call(
            MENU_PATH,
            MENU_IFACE,
            "Event",
            &(quit_id, "clicked", Value::from(0_i32), 0_u32),
        );
        dispatch_call(&click, &mut state).unwrap();
        assert_eq!(
            state.events_rx.try_recv().unwrap(),
            TrayEvent::MenuItem {
                id: "quit".to_owned(),
                activation_token: Some("tok-menu".to_owned())
            }
        );
    }

    #[test]
    fn item_properties_expose_menu_path_only_when_menu_non_empty() {
        let mut spec = TraySpec::new("org.example.Empty", "Empty");
        let empty_menu = item_property(&spec, "Menu").unwrap();
        assert_eq!(OwnedObjectPath::try_from(empty_menu).unwrap().as_str(), "/");
        spec = spec.menu([TrayMenuItem::item("quit", "Quit")]);
        let filled_menu = item_property(&spec, "Menu").unwrap();
        assert_eq!(
            OwnedObjectPath::try_from(filled_menu).unwrap().as_str(),
            MENU_PATH
        );
    }

    #[test]
    fn disabled_or_hidden_items_do_not_fire_and_ids_stay_stable_across_updates() {
        let mut ids = IdPool::new();
        let initial = [
            TrayMenuItem::item("mute", "Mute"),
            TrayMenuItem::item("disabled", "Disabled").enabled(false),
            TrayMenuItem::item("hidden", "Hidden").visible(false),
            TrayMenuItem::submenu("Sub", [TrayMenuItem::item("nested", "Nested")]).enabled(false),
            TrayMenuItem::item("quit", "Quit"),
        ];
        let first = CompiledMenu::compile(1, &initial, &mut ids);
        let mute_id = *ids.action_ids.get("mute").expect("mute id");
        let disabled_id = *ids.action_ids.get("disabled").expect("disabled id");
        let hidden_id = *ids.action_ids.get("hidden").expect("hidden id");
        let nested_id = *ids.action_ids.get("nested").expect("nested id");
        let quit_id = *ids.action_ids.get("quit").expect("quit id");
        assert_eq!(
            first.actions.get(&mute_id).map(String::as_str),
            Some("mute")
        );
        assert!(!first.actions.contains_key(&disabled_id));
        assert!(!first.actions.contains_key(&hidden_id));
        assert!(!first.actions.contains_key(&nested_id));
        assert_eq!(
            first.actions.get(&quit_id).map(String::as_str),
            Some("quit")
        );

        // Recompiling after prepending a new item and removing "mute" preserves
        // "quit"'s numeric ID and never reuses "mute"'s old ID for another action.
        let updated = [
            TrayMenuItem::item("new_top", "New Top"),
            TrayMenuItem::item("quit", "Quit"),
        ];
        let second = CompiledMenu::compile(2, &updated, &mut ids);
        assert_eq!(
            second.actions.get(&quit_id).map(String::as_str),
            Some("quit")
        );
        assert!(!second.actions.contains_key(&mute_id));
    }

    #[test]
    fn root_introspection_and_property_interface_validation() {
        let mut state = test_state();
        let introspect = zbus::Message::method_call("/", "Introspect")
            .unwrap()
            .interface(bus::INTROSPECTABLE)
            .unwrap()
            .build(&())
            .unwrap();
        assert!(dispatch_call(&introspect, &mut state).is_ok());

        let ping = zbus::Message::method_call("/", "Ping")
            .unwrap()
            .interface(bus::PEER)
            .unwrap()
            .build(&())
            .unwrap();
        assert!(dispatch_call(&ping, &mut state).is_ok());

        let wrong_iface = zbus::Message::method_call(ITEM_PATH, "Get")
            .unwrap()
            .interface(bus::PROPERTIES)
            .unwrap()
            .build(&("org.example.Wrong", "Title"))
            .unwrap();
        assert_eq!(
            dispatch_call(&wrong_iface, &mut state)
                .err()
                .map(|(e, _)| e),
            Some(bus::error::UNKNOWN_INTERFACE)
        );

        let wrong_all = zbus::Message::method_call(MENU_PATH, "GetAll")
            .unwrap()
            .interface(bus::PROPERTIES)
            .unwrap()
            .build(&("org.example.Wrong",))
            .unwrap();
        assert_eq!(
            dispatch_call(&wrong_all, &mut state).err().map(|(e, _)| e),
            Some(bus::error::UNKNOWN_INTERFACE)
        );
    }
}
