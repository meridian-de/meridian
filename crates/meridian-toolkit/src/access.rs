//! What the views are to screen readers and other assistive technologies:
//! each surface's views as an AccessKit tree, built from the retained
//! views while one listens, and what it asks for told to the component as
//! the views would tell it.

use std::{
    cell::{Cell, RefCell},
    fmt,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use accesskit::{
    Action, ActionData, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler,
    Node as Described, NodeId as AccessId, Rect, TextPosition, TextSelection, Toggled, TreeId,
    TreeInfo, TreeUpdate,
};
use meridian_canvas::NodeId;

use crate::{
    input::{Frame, id_of},
    tree::{Node, Shown},
    view::{Key, Keysym},
};

const ROOT: AccessId = AccessId(0);

/// What a view is to assistive technologies, where its kind does not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Role {
    Button,
    Switch,
    CheckBox,
    RadioButton,
    /// Radio buttons together.
    RadioGroup,
    Slider,
    /// A row showing which of a few is chosen, a menu of them opening.
    ComboBox,
    TextInput,
    SearchInput,
    List,
    ListItem,
    /// Views that go together under a name.
    Group,
    Heading,
    Image,
    Dialog,
    AlertDialog,
    Menu,
    MenuItem,
    /// One of a menu's items, marked while on.
    MenuItemCheckBox,
    /// One of a menu's items, the one chosen marked.
    MenuItemRadio,
    Window,
    /// A part of the desktop on a surface of its own, as a bar or a dock.
    Pane,
    Tooltip,
    ProgressIndicator,
    Tab,
    TabList,
    /// What scrolls.
    ScrollView,
    Terminal,
}

impl Role {
    pub(crate) fn kind(self) -> accesskit::Role {
        match self {
            Self::Button => accesskit::Role::Button,
            Self::Switch => accesskit::Role::Switch,
            Self::CheckBox => accesskit::Role::CheckBox,
            Self::RadioButton => accesskit::Role::RadioButton,
            Self::RadioGroup => accesskit::Role::RadioGroup,
            Self::Slider => accesskit::Role::Slider,
            Self::ComboBox => accesskit::Role::ComboBox,
            Self::TextInput => accesskit::Role::TextInput,
            Self::SearchInput => accesskit::Role::SearchInput,
            Self::List => accesskit::Role::List,
            Self::ListItem => accesskit::Role::ListItem,
            Self::Group => accesskit::Role::Group,
            Self::Heading => accesskit::Role::Heading,
            Self::Image => accesskit::Role::Image,
            Self::Dialog => accesskit::Role::Dialog,
            Self::AlertDialog => accesskit::Role::AlertDialog,
            Self::Menu => accesskit::Role::Menu,
            Self::MenuItem => accesskit::Role::MenuItem,
            Self::MenuItemCheckBox => accesskit::Role::MenuItemCheckBox,
            Self::MenuItemRadio => accesskit::Role::MenuItemRadio,
            Self::Window => accesskit::Role::Window,
            Self::Pane => accesskit::Role::Pane,
            Self::Tooltip => accesskit::Role::Tooltip,
            Self::ProgressIndicator => accesskit::Role::ProgressIndicator,
            Self::Tab => accesskit::Role::Tab,
            Self::TabList => accesskit::Role::TabList,
            Self::ScrollView => accesskit::Role::ScrollView,
            Self::Terminal => accesskit::Role::Terminal,
        }
    }
}

/// A line or text run reported lazily by a terminal widget to assistive technologies.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AccessibleTextRun {
    pub text: String,
    pub bounds: [f32; 4],
    pub character_lengths: Vec<u8>,
    pub character_positions: Vec<f32>,
    pub character_widths: Vec<f32>,
}

impl AccessibleTextRun {
    #[must_use]
    pub fn new(
        text: impl Into<String>,
        bounds: [f32; 4],
        character_lengths: Vec<u8>,
        character_positions: Vec<f32>,
        character_widths: Vec<f32>,
    ) -> Self {
        Self {
            text: text.into(),
            bounds,
            character_lengths,
            character_positions,
            character_widths,
        }
    }
}

/// A character offset within a specific [`AccessibleTextRun`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessibleTextPosition {
    pub run_index: usize,
    pub character_index: usize,
}

/// Snapshot of a terminal widget's accessible text runs and selection, built lazily.
#[derive(Debug, Clone, PartialEq, Default)]
#[must_use]
#[non_exhaustive]
pub struct AccessibleTerminal {
    pub name: Option<String>,
    pub runs: Vec<AccessibleTextRun>,
    pub selection: Option<(AccessibleTextPosition, AccessibleTextPosition)>,
}

impl AccessibleTerminal {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            ..Self::default()
        }
    }

    pub fn runs(mut self, runs: impl IntoIterator<Item = AccessibleTextRun>) -> Self {
        self.runs = runs.into_iter().collect();
        self
    }

    pub fn selection(
        mut self,
        anchor: AccessibleTextPosition,
        focus: AccessibleTextPosition,
    ) -> Self {
        self.selection = Some((anchor, focus));
        self
    }
}

#[derive(Default)]
struct AccessHandleInner {
    version: Cell<u64>,
    on_notify: RefCell<Option<Rc<dyn Fn()>>>,
}

/// Handle allowing a custom widget to notify assistive technologies of content
/// changes without rebuilding the component's view tree.
#[derive(Clone, Default)]
pub struct AccessHandle(Rc<AccessHandleInner>);

impl fmt::Debug for AccessHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessHandle")
            .field("version", &self.0.version.get())
            .finish()
    }
}

impl AccessHandle {
    /// Creates an unbound [`AccessHandle`] for signaling out-of-band accessibility updates.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Notifies assistive technologies that the widget's accessible text or state changed.
    pub fn notify_changed(&self) {
        self.0.version.set(self.0.version.get().wrapping_add(1));
        if let Some(notify) = self.0.on_notify.borrow().as_ref() {
            notify();
        }
    }

    pub(crate) fn bind(&self, notify: Rc<dyn Fn()>) {
        *self.0.on_notify.borrow_mut() = Some(notify);
    }
}

pub(crate) struct Access<M> {
    pub(crate) role: Option<Role>,
    pub(crate) name: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) hidden: bool,
    pub(crate) shows: Option<String>,
    pub(crate) toggled: Option<bool>,
    pub(crate) expanded: Option<bool>,
    pub(crate) selected: Option<bool>,
    pub(crate) value: Option<Value<M>>,
    pub(crate) measured: Option<(f64, f64, f64)>,
    pub(crate) terminal: Option<(AccessHandle, Rc<dyn Fn() -> AccessibleTerminal>)>,
}

impl<M> Default for Access<M> {
    fn default() -> Self {
        Self {
            role: None,
            name: None,
            description: None,
            hidden: false,
            shows: None,
            toggled: None,
            expanded: None,
            selected: None,
            value: None,
            measured: None,
            terminal: None,
        }
    }
}

pub(crate) struct Value<M> {
    pub(crate) now: f64,
    pub(crate) lower: f64,
    pub(crate) upper: f64,
    pub(crate) step: f64,
    pub(crate) set: Rc<dyn Fn(f64) -> M>,
}

impl<M> Value<M> {
    pub(crate) fn set(&self, value: f64) -> M {
        (self.set)(value.clamp(self.lower.min(self.upper), self.upper.max(self.lower)))
    }

    pub(crate) fn stepped(&self, steps: f64) -> M {
        self.set(self.now + steps * self.step)
    }

    pub(crate) fn keyed(&self, key: Keysym) -> Option<M> {
        let page = ((self.upper - self.lower).abs() / 10.0).max(self.step);
        Some(match key {
            Keysym::Right | Keysym::Up | Keysym::KP_Right | Keysym::KP_Up => self.stepped(1.0),
            Keysym::Left | Keysym::Down | Keysym::KP_Left | Keysym::KP_Down => self.stepped(-1.0),
            Keysym::Page_Up | Keysym::KP_Page_Up => self.set(self.now + page),
            Keysym::Page_Down | Keysym::KP_Page_Down => self.set(self.now - page),
            Keysym::Home | Keysym::KP_Home => self.set(self.lower),
            Keysym::End | Keysym::KP_End => self.set(self.upper),
            _ => return None,
        })
    }
}

/// The node a view is in the tree as: what it is drawn as, or for one
/// only holding others, the first drawn in it marked with how far down
/// that is, so that it is another node than any it holds; on a popup,
/// whose canvas numbers its nodes afresh, marked with the popup's `space`.
fn access_id<M>(node: &Node<M>, space: u32) -> Option<AccessId> {
    let (levels, id) = drawn_within(node)?;
    Some(AccessId(
        id_in(space, id).0 | u64::from(levels & 0xff) << 32,
    ))
}

pub(crate) fn popup_space(space: u32, anchor: Option<NodeId>) -> u32 {
    let anchor = anchor.map_or(0, |anchor| anchor.0.get());
    (space.wrapping_mul(0x9e37_79b9) ^ anchor) % 0xff_ffff + 1
}

fn drawn_within<M>(node: &Node<M>) -> Option<(u32, NodeId)> {
    if let Some(id) = id_of(node).or_else(|| node.sent.content.first().map(|(id, _)| *id)) {
        return Some((0, id));
    }
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .find_map(drawn_within)
        .map(|(levels, id)| (levels + 1, id))
}

fn role_of<M>(node: &Node<M>) -> Option<accesskit::Role> {
    if let Some(access) = node.handlers.get().and_then(|h| h.access.as_ref()) {
        if let Some(role) = access.role {
            return Some(role.kind());
        }
        if access.terminal.is_some() {
            return Some(accesskit::Role::Terminal);
        }
    }
    match &node.shown {
        Shown::Label(_) => return Some(accesskit::Role::Label),
        Shown::Entry(field) if field.secret => return Some(accesskit::Role::PasswordInput),
        Shown::Entry(_) => return Some(accesskit::Role::TextInput),
        _ => {}
    }
    // Pressed around others, as a card closing when pressed beside what is
    // on it, expose it as a container instead of a button.
    if node.handlers.pressable() {
        return Some(if node.children.iter().any(pressable_in) {
            accesskit::Role::Group
        } else {
            accesskit::Role::Button
        });
    }
    match node.shown {
        Shown::Icon(_) | Shown::Picture(_) if name_of(node).is_some() => {
            Some(accesskit::Role::Image)
        }
        Shown::Spinner => Some(accesskit::Role::ProgressIndicator),
        Shown::Levels(_) if name_of(node).is_some() => Some(accesskit::Role::Meter),
        _ => None,
    }
}

fn pressable_in<M>(node: &Node<M>) -> bool {
    node.handlers.pressable()
        || matches!(node.shown, Shown::Entry(_))
        || node.children.iter().any(pressable_in)
}

fn name_of<M>(node: &Node<M>) -> Option<&str> {
    let handlers = node.handlers.get()?;
    handlers
        .access
        .as_ref()
        .and_then(|access| access.name.as_deref())
        .or(handlers.tooltip.as_deref())
}

pub(crate) fn focus_of(
    focused: Option<NodeId>,
    popups: impl IntoIterator<Item = (NodeId, Option<NodeId>)>,
) -> Option<AccessId> {
    let mut space = 0;
    let mut focus = focused.map(|id| id_in(space, id));
    for (anchor, focused) in popups {
        space = popup_space(space, Some(anchor));
        if let Some(id) = focused {
            focus = Some(id_in(space, id));
        }
    }
    focus
}

fn id_in(space: u32, id: NodeId) -> AccessId {
    AccessId(u64::from(space) << 40 | u64::from(id.0.get()))
}

pub(crate) type Origins = Vec<(u32, (f32, f32))>;

fn skipped<M>(node: &Node<M>) -> bool {
    node.leaving.is_some()
        || node
            .handlers
            .get()
            .and_then(|h| h.access.as_deref())
            .is_some_and(|access| access.hidden)
}

fn modal_framed<M>(
    node: &Node<M>,
    parent: Frame,
    insensitive: bool,
) -> Option<(&Node<M>, Frame, bool)> {
    if !node.holds.modal || skipped(node) {
        return None;
    }
    let frame = parent.of(node);
    let inner_insensitive = insensitive || node.handlers.insensitive();
    node.children
        .iter()
        .enumerate()
        .filter(|(_, child)| node.shown.shows(child))
        .filter_map(|(idx, child)| {
            modal_framed(child, frame.within_child(node, idx), inner_insensitive)
        })
        .next_back()
        .or_else(|| node.handlers.modal().then_some((node, parent, insensitive)))
}

pub(crate) fn tree<M>(
    root: &Node<M>,
    (role, name): (Role, &str),
    focus: Option<AccessId>,
    origins: &[(u32, (f32, f32))],
) -> TreeUpdate {
    let mut nodes = Vec::new();
    let mut children = Vec::new();
    let (scope, frame, insensitive) =
        modal_framed(root, Frame::SURFACE, false).unwrap_or((root, Frame::SURFACE, false));
    let surface = Within {
        frame,
        insensitive,
        origins,
        ..Within::SURFACE
    };
    walk(scope, surface, &mut None, &mut nodes, &mut children);
    let mut own = Described::new(role.kind());
    if !name.is_empty() {
        own.set_label(name);
    }
    own.set_children(children);
    let focus = focus
        .filter(|id| nodes.iter().any(|(listed, _)| listed == id))
        .unwrap_or(ROOT);
    nodes.push((ROOT, own));
    TreeUpdate {
        nodes,
        tree: Some(TreeInfo {
            root: ROOT,
            toolkit_name: Some("Meridian".to_owned()),
            toolkit_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        }),
        tree_id: TreeId::ROOT,
        focus,
    }
}

#[derive(Clone, Copy)]
struct Within<'a> {
    frame: Frame,
    space: u32,
    insensitive: bool,
    row: Option<&'a str>,
    origins: &'a [(u32, (f32, f32))],
}

impl Within<'_> {
    const SURFACE: Self = Self {
        frame: Frame::SURFACE,
        space: 0,
        insensitive: false,
        row: None,
        origins: &[],
    };

    fn popup(self, anchor: Option<NodeId>) -> Self {
        let space = popup_space(self.space, anchor);
        let (x, y) = self
            .origins
            .iter()
            .find(|(listed, _)| *listed == space)
            .map_or((0.0, 0.0), |(_, origin)| *origin);
        Self {
            frame: Frame {
                x,
                y,
                scale: 1.0,
                top: None,
            },
            space,
            origins: self.origins,
            ..Self::SURFACE
        }
    }
}

#[derive(Clone, Copy)]
struct Toggle {
    role: Role,
    on: bool,
}

impl Toggle {
    fn drawn<M>(node: &Node<M>) -> Option<Self> {
        let handlers = node.handlers.get()?;
        let access = handlers.access.as_deref()?;
        let role = access.role?;
        let drawn = matches!(role, Role::Switch | Role::CheckBox | Role::RadioButton)
            && handlers.press.is_none()
            && handlers.run.as_deref().is_none_or(|r| r.press.is_none());
        drawn.then_some(Self {
            role,
            on: access.toggled?,
        })
    }
}

fn walk<M>(
    node: &Node<M>,
    within: Within<'_>,
    toggle: &mut Option<Toggle>,
    nodes: &mut Vec<(AccessId, Described)>,
    listed: &mut Vec<AccessId>,
) {
    if node.leaving.is_some() {
        return;
    }
    let handlers = node.handlers.get();
    let access = handlers.and_then(|h| h.access.as_deref());
    if access.is_some_and(|access| access.hidden) {
        return;
    }
    if let Some(drawn) = Toggle::drawn(node) {
        *toggle = Some(drawn);
        return;
    }
    let frame = within.frame.of(node);
    let insensitive = within.insensitive || node.handlers.insensitive();
    let group = access
        .filter(|access| access.role == Some(Role::Group))
        .and_then(|access| access.name.as_deref());
    let mut children = Vec::new();
    let mut inner_toggle = None;
    for (idx, child) in node
        .children
        .iter()
        .enumerate()
        .filter(|(_, child)| node.shown.shows(child))
    {
        let inner = Within {
            frame: frame.within_child(node, idx),
            insensitive,
            row: group.or(within.row),
            ..within
        };
        walk(child, inner, &mut inner_toggle, nodes, &mut children);
    }
    if let Some(popover) = &node.popover {
        let popup = within.popup(id_of(node));
        walk(&popover.root, popup, &mut None, nodes, &mut children);
    }
    let said = access.is_some_and(|access| access.role.is_some());
    let flipped = inner_toggle.filter(|_| node.handlers.pressable() && !said);
    let role = flipped
        .map(|toggle| toggle.role.kind())
        .or_else(|| role_of(node));
    let (Some(role), Some(id)) = (role, access_id(node, within.space)) else {
        *toggle = toggle.or(inner_toggle);
        listed.append(&mut children);
        return;
    };
    let mut described = Described::new(role);
    describe(node, &mut described, insensitive);
    apply_fallback_labels(node, role, access, within.row, flipped, &mut described);
    let scale = f64::from(frame.scale);
    described.set_bounds(Rect {
        x0: f64::from(frame.x),
        y0: f64::from(frame.y),
        x1: f64::from(frame.x) + f64::from(node.place.width) * scale,
        y1: f64::from(frame.y) + f64::from(node.place.height) * scale,
    });
    if let Some((_, build)) = access.and_then(|access| access.terminal.as_ref()) {
        append_terminal_runs(build(), id, frame, &mut described, nodes, &mut children);
    }
    described.set_children(children);
    nodes.push((id, described));
    listed.push(id);
}

fn apply_fallback_labels<M>(
    node: &Node<M>,
    role: accesskit::Role,
    access: Option<&Access<M>>,
    row_name: Option<&str>,
    flipped: Option<Toggle>,
    described: &mut Described,
) {
    // Named by its own words, not those of the popover it opens.
    if role == accesskit::Role::Button && described.label().is_none() {
        let mut words = String::new();
        text_in(node, &mut words);
        if !words.is_empty() {
            described.set_label(words);
        }
    }
    // A slider or a field in a row is called by the row's title.
    let set = access.is_some_and(|access| access.value.is_some())
        || matches!(node.shown, Shown::Entry(_));
    if let Some(row) = row_name.filter(|_| set && described.label().is_none()) {
        described.set_label(row);
    }
    // A field called nothing else is called what it asks for.
    if let Shown::Entry(field) = &node.shown
        && described.label().is_none()
        && !field.placeholder.is_empty()
    {
        described.set_label(field.placeholder.as_str());
    }
    if let Some(flipped) = flipped {
        described.set_toggled(if flipped.on {
            Toggled::True
        } else {
            Toggled::False
        });
        if described.label().is_none_or(str::is_empty) {
            let mut words = String::new();
            text_in(node, &mut words);
            described.set_label(words);
        }
    }
}

fn append_terminal_runs(
    terminal: AccessibleTerminal,
    id: AccessId,
    frame: Frame,
    described: &mut Described,
    nodes: &mut Vec<(AccessId, Described)>,
    children: &mut Vec<AccessId>,
) {
    if let Some(name) = terminal.name {
        described.set_label(name);
    }
    let scale = f64::from(frame.scale);
    let run_count = terminal.runs.len().min(0x1_0000);
    let run_id = |index: usize| {
        AccessId((1_u64 << 63) | ((id.0 & 0x7fff_ffff_ffff) << 16) | (index as u64 & 0xffff))
    };
    let scale_f32 = scale as f32;
    for (index, run) in terminal.runs.into_iter().take(run_count).enumerate() {
        let child_id = run_id(index);
        let mut run_node = Described::new(accesskit::Role::TextRun);
        run_node.set_value(run.text);
        let [rx, ry, rw, rh] = run.bounds;
        run_node.set_bounds(Rect {
            x0: f64::from(frame.x) + f64::from(rx) * scale,
            y0: f64::from(frame.y) + f64::from(ry) * scale,
            x1: f64::from(frame.x) + f64::from(rx + rw) * scale,
            y1: f64::from(frame.y) + f64::from(ry + rh) * scale,
        });
        run_node.set_character_lengths(run.character_lengths);
        run_node.set_character_positions(
            run.character_positions
                .into_iter()
                .map(|p| p * scale_f32)
                .collect::<Vec<_>>(),
        );
        run_node.set_character_widths(
            run.character_widths
                .into_iter()
                .map(|w| w * scale_f32)
                .collect::<Vec<_>>(),
        );
        nodes.push((child_id, run_node));
        children.push(child_id);
    }
    if let Some((anchor, focus)) = terminal.selection
        && anchor.run_index < run_count
        && focus.run_index < run_count
    {
        described.set_text_selection(TextSelection {
            anchor: TextPosition {
                node: run_id(anchor.run_index),
                character_index: anchor.character_index,
            },
            focus: TextPosition {
                node: run_id(focus.run_index),
                character_index: focus.character_index,
            },
        });
    }
}

pub(crate) fn bind_handles<M>(node: &Node<M>, on_access: &Rc<dyn Fn()>, on_widget: &Rc<dyn Fn()>) {
    if let Some(handlers) = node.handlers.get() {
        if let Some((handle, _)) = handlers.access.as_deref().and_then(|a| a.terminal.as_ref()) {
            handle.bind(Rc::clone(on_access));
        }
        if let Some(cursor) = &handlers.dynamic_cursor {
            cursor.bind(Rc::clone(on_widget));
        }
        if let Some(ime) = handlers.direct.as_deref().and_then(|d| d.ime.as_ref()) {
            ime.handle.bind(Rc::clone(on_widget));
        }
    }
    if let Shown::Levels(spec) = &node.shown {
        spec.handle.bind(Rc::clone(on_widget));
    }
    for child in &node.children {
        bind_handles(child, on_access, on_widget);
    }
    if let Some(popover) = &node.popover {
        bind_handles(&popover.root, on_access, on_widget);
    }
}

fn describe<M>(node: &Node<M>, described: &mut Described, insensitive: bool) {
    if let Some(name) = name_of(node) {
        described.set_label(name);
    }
    match &node.shown {
        Shown::Label(text) => described.set_value(text.label.text.as_str()),
        Shown::Entry(field) => {
            // A password is never read out.
            if !field.secret {
                described.set_value(field.text.as_str());
            }
            if !field.placeholder.is_empty() {
                described.set_placeholder(field.placeholder.as_str());
            }
            if !field.read_only
                && node.handlers.get().is_some_and(|h| h.input.is_some())
                && !insensitive
            {
                described.add_action(Action::SetValue);
            }
        }
        _ => {}
    }
    let access = node.handlers.get().and_then(|h| h.access.as_deref());
    if let Some(description) = access.and_then(|access| access.description.as_deref()) {
        described.set_description(description);
    }
    if let Some(shows) = access.and_then(|access| access.shows.as_deref()) {
        described.set_value(shows);
    }
    if let Some(on) = access.and_then(|access| access.toggled) {
        described.set_toggled(if on { Toggled::True } else { Toggled::False });
    }
    if let Some(selected) = access.and_then(|access| access.selected) {
        described.set_selected(selected);
    }
    if node.handlers.modal() {
        described.set_modal();
    }
    if insensitive {
        described.set_disabled();
        return;
    }
    if node.handlers.pressable() {
        described.add_action(Action::Click);
    }
    if let Some(expanded) = expanded_state(node) {
        described.set_expanded(expanded);
        described.add_action(if expanded {
            Action::Collapse
        } else {
            Action::Expand
        });
    }
    if let Some((now, lower, upper)) = access.and_then(|access| access.measured) {
        described.set_numeric_value(now);
        described.set_min_numeric_value(lower);
        described.set_max_numeric_value(upper);
    }
    if let Some(value) = access.and_then(|access| access.value.as_ref()) {
        described.set_numeric_value(value.now);
        described.set_min_numeric_value(value.lower);
        described.set_max_numeric_value(value.upper);
        described.set_numeric_value_step(value.step);
        for action in [Action::SetValue, Action::Increment, Action::Decrement] {
            described.add_action(action);
        }
    }
    if node.focusable() {
        described.add_action(Action::Focus);
    }
}

fn text_in<M>(node: &Node<M>, words: &mut String) {
    if let Shown::Label(text) = &node.shown {
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(&text.label.text);
    }
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        text_in(child, words);
    }
}

pub(crate) enum Asked<M> {
    Told(Vec<M>),
    Ran,
    PickedRan(NodeId),
    Focus(NodeId),
    Open(NodeId, Option<M>),
    Switch(NodeId, Key),
    ToggleReveal(NodeId),
    ToggleExpand(NodeId),
    Picked(M, NodeId),
}

fn toggle_action<M>(node: &Node<M>, handlers: &crate::view::Handlers<M>) -> Option<Asked<M>> {
    let id = id_of(node)?;
    if let Some(page) = handlers.switch_page {
        return Some(Asked::Switch(id, page));
    }
    if handlers.toggle_reveal {
        return Some(Asked::ToggleReveal(id));
    }
    handlers.toggle_expand.then_some(Asked::ToggleExpand(id))
}

enum PressOutcome<M> {
    Told(M),
    Ran,
}

fn press_outcome<M>(
    pressed: Option<M>,
    run: Option<&std::rc::Rc<dyn Fn()>>,
) -> Option<PressOutcome<M>> {
    if let Some(pressed) = pressed {
        return Some(PressOutcome::Told(pressed));
    }
    let run = run?;
    run();
    Some(PressOutcome::Ran)
}

fn act_click<M: Clone>(
    scope: &Node<M>,
    node: &Node<M>,
    anchor: Option<NodeId>,
) -> Option<Asked<M>> {
    let handlers = node.handlers.get()?;
    if let Some(asked) = toggle_action(node, handlers) {
        return Some(asked);
    }
    let pressed = handlers.press.clone();
    let run = handlers.run.as_deref().and_then(|r| r.press.as_ref());
    if handlers.opens_popover {
        if let Some(run) = run {
            run();
        }
        return id_of(node).map(|id| Asked::Open(id, pressed));
    }
    let outcome = press_outcome(pressed, run)?;
    if let Some(anchor) = anchor {
        return Some(match outcome {
            PressOutcome::Told(msg) => Asked::Picked(msg, anchor),
            PressOutcome::Ran => Asked::PickedRan(anchor),
        });
    }
    let mut messages = match outcome {
        PressOutcome::Told(msg) => vec![msg],
        PressOutcome::Ran => Vec::new(),
    };
    if !handlers.keeps_popover {
        crate::input::picked_within(scope, node, &mut messages);
    }
    Some(if messages.is_empty() {
        Asked::Ran
    } else {
        Asked::Told(messages)
    })
}

fn expanded_state<M>(node: &Node<M>) -> Option<bool> {
    if node.handlers.opens_popover() {
        Some(node.popover_open_within())
    } else if node.handlers.get().is_some_and(|h| h.toggle_expand) {
        node.expander_open()
    } else {
        node.handlers
            .get()
            .and_then(|h| h.access.as_deref())
            .and_then(|access| access.expanded)
    }
}

fn act_expand_collapse<M: Clone>(
    scope: &Node<M>,
    node: &Node<M>,
    anchor: Option<NodeId>,
    want_expanded: bool,
) -> Option<Asked<M>> {
    let expanded = expanded_state(node)?;
    if expanded == want_expanded {
        return None;
    }
    if !want_expanded && node.handlers.opens_popover() {
        return node.popover_anchor_within().map(Asked::PickedRan);
    }
    act_click(scope, node, anchor)
}

pub(crate) fn act<M: Clone>(root: &Node<M>, request: &ActionRequest) -> Option<Asked<M>> {
    let (scope, insensitive) = modal_framed(root, Frame::SURFACE, false)
        .map_or((root, false), |(node, _, ins)| (node, ins));
    if insensitive {
        return None;
    }
    let (node, space, anchor, insensitive) = find(scope, 0, request.target_node, None, false)?;
    if insensitive {
        return None;
    }
    let handlers = node.handlers.get();
    let value = handlers
        .and_then(|h| h.access.as_ref())
        .and_then(|access| access.value.as_ref());
    match (request.action, &request.data) {
        (Action::Click, _) => act_click(scope, node, anchor),
        (Action::Expand, _) => act_expand_collapse(scope, node, anchor, true),
        (Action::Collapse, _) => act_expand_collapse(scope, node, anchor, false),
        // The focus on a popup is its own.
        (Action::Focus, _) => id_of(node).filter(|_| space == 0).map(Asked::Focus),
        (Action::SetValue, Some(ActionData::Value(text))) => {
            if matches!(&node.shown, Shown::Entry(field) if field.read_only) {
                return None;
            }
            handlers
                .and_then(|h| h.input.as_ref())
                .map(|edited| Asked::Told(vec![edited(text)]))
        }
        (Action::SetValue, Some(ActionData::NumericValue(number))) => {
            value.map(|value| Asked::Told(vec![value.set(*number)]))
        }
        (Action::Increment, _) => value.map(|value| Asked::Told(vec![value.stepped(1.0)])),
        (Action::Decrement, _) => value.map(|value| Asked::Told(vec![value.stepped(-1.0)])),
        _ => None,
    }
}

#[cfg(any(test, feature = "testing"))]
pub(crate) fn view_of<M>(root: &Node<M>, id: AccessId) -> Option<&Node<M>> {
    let scope = modal_framed(root, Frame::SURFACE, false).map_or(root, |(node, ..)| node);
    find(scope, 0, id, None, false).map(|(node, ..)| node)
}

fn find<M>(
    node: &Node<M>,
    space: u32,
    id: AccessId,
    anchor: Option<NodeId>,
    insensitive: bool,
) -> Option<(&Node<M>, u32, Option<NodeId>, bool)> {
    if skipped(node) {
        return None;
    }
    let insensitive = insensitive || node.handlers.insensitive();
    if access_id(node, space) == Some(id) {
        return Some((node, space, anchor, insensitive));
    }
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .find_map(|child| find(child, space, id, anchor, insensitive))
        .or_else(|| {
            let popover = node.popover.as_ref()?;
            let at = id_of(node);
            let next_anchor = if popover.options.submenu {
                anchor.or(at)
            } else {
                at.or(anchor)
            };
            find(
                &popover.root,
                popup_space(space, at),
                id,
                next_anchor,
                insensitive,
            )
        })
}

#[derive(Debug)]
pub(crate) enum Request {
    Tree,
    Act(ActionRequest),
}

pub(crate) struct Window {
    adapter: accesskit_unix::Adapter,
    active: Arc<AtomicBool>,
}

impl Window {
    pub(crate) fn new(key: Key, asked: &async_channel::Sender<(Key, Request)>) -> Self {
        let active = Arc::new(AtomicBool::new(false));
        let adapter = accesskit_unix::Adapter::new(
            Asking {
                key,
                asked: asked.clone(),
                active: Arc::clone(&active),
            },
            Asking {
                key,
                asked: asked.clone(),
                active: Arc::clone(&active),
            },
            Unasked(Arc::clone(&active)),
        );
        Self { adapter, active }
    }

    pub(crate) fn active(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.active)
    }

    pub(crate) fn update(&mut self, build: impl FnOnce() -> TreeUpdate) {
        self.adapter.update_if_active(build);
    }

    pub(crate) fn focused(&mut self, on: bool) {
        self.adapter.update_window_focus_state(on);
    }
}

struct Asking {
    key: Key,
    asked: async_channel::Sender<(Key, Request)>,
    active: Arc<AtomicBool>,
}

impl ActivationHandler for Asking {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.active.store(true, Ordering::Release);
        // The tree is the loop's to build; it goes to the adapter as the
        // surface is drawn next.
        let _ = self.asked.try_send((self.key, Request::Tree));
        None
    }
}

impl ActionHandler for Asking {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.asked.try_send((self.key, Request::Act(request)));
    }
}

struct Unasked(Arc<AtomicBool>);

impl DeactivationHandler for Unasked {
    fn deactivate_accessibility(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use accesskit::{
        Action, ActionData, ActionRequest, Node as Described, Role as Kind, Toggled, TreeId,
    };
    use meridian_canvas::NodeId;
    use meridian_style::{Choices, Style};

    use super::{Asked, Role, Within, act, popup_space, tree};
    use crate::{
        WidgetAccess, WidgetInput, WidgetLayout,
        controls::{check, progress, slider},
        dialog::{Answer, alert, form_dialog, scrim},
        draw::drawn,
        entry::Secret,
        menu::{MenuItem, menu},
        rows::{Steps, combo_row, list_row, search_entry, spin_row, switch_row},
        tree::Node,
        view::{Keysym, Side, View, entry, label, password_entry},
    };

    #[derive(Clone, Debug, PartialEq)]
    enum Told {
        Flipped,
        Opened,
        Picked(usize),
        Slid(f32),
        Closed,
    }

    fn style() -> Style {
        Style::new(Choices::default())
    }

    fn described(view: impl Into<View<Told>>) -> (Node<Told>, Vec<Described>) {
        let view = view.into();
        let node = drawn(view, 600.0, 400.0);
        let update = tree(&node, (Role::Window, "Settings"), None, &[]);
        let nodes = update.nodes.into_iter().map(|(_, node)| node).collect();
        (node, nodes)
    }

    fn with(nodes: &[Described], kind: Kind) -> Vec<&Described> {
        nodes.iter().filter(|node| node.role() == kind).collect()
    }

    fn asked(
        root: &Node<Told>,
        kind: Kind,
        action: Action,
        data: Option<ActionData>,
    ) -> Option<Told> {
        let update = tree(root, (Role::Window, ""), None, &[]);
        let (target, _) = update.nodes.iter().find(|(_, node)| node.role() == kind)?;
        let request = ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node: *target,
            data,
        };
        match act(root, &request)? {
            Asked::Told(told) => told.into_iter().next(),
            Asked::Picked(told, _) => Some(told),
            Asked::Open(_, told) => told,
            Asked::Focus(_)
            | Asked::Ran
            | Asked::PickedRan(_)
            | Asked::Switch(_, _)
            | Asked::ToggleReveal(_)
            | Asked::ToggleExpand(_) => None,
        }
    }

    #[test]
    fn a_switch_row_is_a_switch_named_by_its_title_that_flips_when_clicked() {
        let row =
            View::from(switch_row("Wi-Fi", true, Told::Flipped).subtitle("Connect to networks"))
                .styled_in(&style());
        let (root, nodes) = described(row);
        let switches = with(&nodes, Kind::Switch);
        assert_eq!(switches.len(), 1);
        assert_eq!(switches[0].label(), Some("Wi-Fi"));
        assert_eq!(switches[0].description(), Some("Connect to networks"));
        assert_eq!(switches[0].toggled(), Some(Toggled::True));
        assert!(switches[0].supports_action(Action::Click));
        assert_eq!(
            asked(&root, Kind::Switch, Action::Click, None),
            Some(Told::Flipped)
        );
    }

    #[test]
    fn a_check_drawn_in_a_row_pressed_makes_the_row_a_check_box() {
        let row = View::from(
            list_row("Bold")
                .suffix(check(false))
                .on_press(Told::Flipped),
        )
        .styled_in(&style());
        let (_, nodes) = described(row);
        let boxes = with(&nodes, Kind::CheckBox);
        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0].label(), Some("Bold"));
        assert_eq!(boxes[0].toggled(), Some(Toggled::False));
        assert_eq!(with(&nodes, Kind::Button), [] as [&Described; 0]);
    }

    #[test]
    fn a_progress_bar_tells_how_far_along_it_is_and_nothing_sets_it() {
        let style = style();
        let (_, nodes) = described(progress(style.accent.background, 0.25));
        let bars = with(&nodes, Kind::ProgressIndicator);
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].numeric_value(), Some(25.0));
        assert_eq!(bars[0].max_numeric_value(), Some(100.0));
        assert!(!bars[0].supports_action(Action::SetValue));
    }

    #[test]
    fn a_slider_tells_its_value_and_is_set_and_stepped() {
        let (root, nodes) =
            described(slider(0.5, |value, _| Told::Slid(value)).styled_in(&style()));
        let sliders = with(&nodes, Kind::Slider);
        assert_eq!(sliders.len(), 1);
        assert_eq!(sliders[0].numeric_value(), Some(50.0));
        assert_eq!(
            asked(&root, Kind::Slider, Action::Increment, None),
            Some(Told::Slid(0.55))
        );
        assert_eq!(
            asked(
                &root,
                Kind::Slider,
                Action::SetValue,
                Some(ActionData::NumericValue(140.0))
            ),
            Some(Told::Slid(1.0))
        );
        let value = root_value(&root);
        assert_eq!(value.keyed(Keysym::End), Some(Told::Slid(1.0)));
        assert_eq!(value.keyed(Keysym::Page_Down), Some(Told::Slid(0.4)));
        assert_eq!(value.keyed(Keysym::a), None);
    }

    fn root_value(node: &Node<Told>) -> &super::Value<Told> {
        node.handlers
            .get()
            .and_then(|h| h.access.as_ref())
            .and_then(|access| access.value.as_ref())
            .or_else(|| node.children.iter().map(root_value).next())
            .expect("an adjustable view")
    }

    #[test]
    fn a_combo_row_is_collapsed_and_expanding_it_opens_its_menu() {
        let choices = ["Left".to_owned(), "Right".to_owned()];
        let row = View::from(combo_row("Hand", &choices, 1, Told::Picked).on_open(Told::Opened))
            .styled_in(&style());
        let (mut root, nodes) = described(row);
        let combos = with(&nodes, Kind::ComboBox);
        assert_eq!(combos.len(), 1);
        assert_eq!(combos[0].label(), Some("Hand"));
        assert_eq!(combos[0].value(), Some("Right"));
        assert_eq!(combos[0].is_expanded(), Some(false));
        assert!(combos[0].supports_action(Action::Expand));
        assert!(with(&nodes, Kind::Menu).is_empty(), "the menu is closed");
        let update = tree(&root, (Role::Window, ""), None, &[]);
        let (target, _) = update
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Kind::ComboBox)
            .expect("the combo row");
        let request = ActionRequest {
            action: Action::Expand,
            target_tree: TreeId::ROOT,
            target_node: *target,
            data: None,
        };
        let Some(Asked::Open(row, told)) = act(&root, &request) else {
            panic!("expanding it opens its menu");
        };
        assert_eq!(told, Some(Told::Opened));
        assert!(root.open_popover(row, false));
        assert!(root.popover_open_within());
        let update = tree(&root, (Role::Window, ""), None, &[]);
        let expanded = update
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Kind::ComboBox)
            .and_then(|(_, node)| node.is_expanded());
        assert_eq!(expanded, Some(true));
    }

    #[test]
    fn a_menu_is_told_with_its_items() {
        let menu = menu([[
            MenuItem::new("Rename", Told::Opened),
            MenuItem::new("Forget", Told::Closed),
        ]])
        .styled_in(&style());
        let (root, nodes) = described(menu);
        assert_eq!(with(&nodes, Kind::Menu).len(), 1);
        let items = with(&nodes, Kind::MenuItem);
        let labels: Vec<_> = items
            .iter()
            .flat_map(|item| item.children())
            .filter_map(|child| label_text(&root, *child))
            .collect();
        assert_eq!(labels, ["Rename", "Forget"]);
    }

    #[test]
    fn a_button_is_named_by_its_words_and_one_pressed_around_others_holds_them() {
        let clock = crate::overlay![label("12:00")]
            .on_press(Told::Opened)
            .popover(Side::Bottom, label("Wednesday"));
        let light = crate::overlay![label("Night Light")].on_press(Told::Flipped);
        let card = crate::overlay![light].on_press(Told::Closed);
        let (_, nodes) = described(crate::overlay![clock, card]);
        let names: Vec<_> = with(&nodes, Kind::Button)
            .iter()
            .map(|button| button.label())
            .collect();
        assert_eq!(names, [Some("12:00"), Some("Night Light")]);
        assert_eq!(with(&nodes, Kind::Group).len(), 1);
    }

    #[test]
    fn what_a_popover_shows_is_framed_where_its_popup_is_on_the_surface() {
        let anchor = NodeId(NonZeroU32::new(7).unwrap());
        let space = popup_space(0, Some(anchor));
        let origins = [(space, (100.0, 50.0))];
        let surface = Within {
            origins: &origins,
            ..Within::SURFACE
        };
        let popup = surface.popup(Some(anchor));
        assert_eq!(
            (popup.frame.x, popup.frame.y, popup.space),
            (100.0, 50.0, space)
        );
        let unplaced = surface.popup(Some(NodeId(NonZeroU32::new(8).unwrap())));
        assert_eq!((unplaced.frame.x, unplaced.frame.y), (0.0, 0.0));
    }

    #[test]
    fn a_field_called_nothing_else_is_called_by_its_placeholder() {
        let (_, nodes) = described(entry::<Told>("").placeholder("Search"));
        assert_eq!(with(&nodes, Kind::TextInput)[0].label(), Some("Search"));
    }

    #[test]
    fn a_search_field_given_no_placeholder_is_called_search() {
        let (_, nodes) = described(search_entry::<Told>("", "", |_| Told::Closed));
        assert_eq!(with(&nodes, Kind::SearchInput)[0].label(), Some("Search"));
    }

    #[test]
    fn a_spin_row_holds_its_field_and_buttons_under_its_title() {
        let row = spin_row("Columns", 4.0, Steps::new(1.0, 8.0, 1.0), |_| Told::Closed);
        let (_, nodes) = described(View::from(row).styled_in(&style()));
        let groups = with(&nodes, Kind::Group);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].label(), Some("Columns"));
        let held = groups[0].children();
        let buttons: Vec<_> = nodes
            .iter()
            .filter(|node| node.role() == Kind::Button)
            .collect();
        assert_eq!(buttons.len(), 2);
        assert_eq!(
            held.len(),
            4,
            "its title, the field and both buttons: {held:?}"
        );
    }

    #[test]
    fn a_form_dialog_that_cannot_be_answered_yet_tells_of_its_button() {
        let dialog: View<Told> = form_dialog("Add Account", label("Full Name"))
            .width(420.0)
            .cancel("Cancel", Told::Closed)
            .confirm("Add", None)
            .into();
        let (_, nodes) = described(dialog.styled_in(&style()));
        let add = with(&nodes, Kind::Button)
            .into_iter()
            .find(|button| button.label() == Some("Add"))
            .expect("the Add button told");
        assert!(add.is_disabled());
    }

    fn label_text(root: &Node<Told>, id: accesskit::NodeId) -> Option<String> {
        tree(root, (Role::Window, ""), None, &[])
            .nodes
            .into_iter()
            .find(|(listed, _)| *listed == id)
            .and_then(|(_, node)| node.value().map(str::to_owned))
    }

    #[test]
    fn a_password_is_never_told_and_a_shade_is_left_out() {
        let secret = Secret::from("hunter2");
        let field = password_entry::<Told>(&secret).accessible_name("Password");
        let dialog = View::from(alert("Join").content(field).answer(
            "Cancel",
            Answer::Plain,
            Told::Closed,
        ))
        .styled_in(&style());
        let (_, nodes) = described(crate::overlay![
            scrim(Some(Told::Closed)).styled_in(&style()),
            dialog,
        ]);
        let passwords = with(&nodes, Kind::PasswordInput);
        assert_eq!(passwords.len(), 1);
        assert_eq!(passwords[0].label(), Some("Password"));
        assert_eq!(passwords[0].value(), None);
        assert_eq!(with(&nodes, Kind::AlertDialog)[0].label(), Some("Join"));
        let buttons = with(&nodes, Kind::Button);
        assert_eq!(buttons.len(), 1, "only the answer, not the shade");
    }

    #[test]
    fn modal_dialog_hides_and_blocks_underlying_views_in_accessibility_tree() {
        use crate::button;

        let background = View::from(crate::column![
            button("Desktop").on_press(Told::Opened),
            button("Home").on_press(Told::Flipped),
        ]);
        let (bg_root, _) = described(background.styled_in(&style()));
        let bg_tree = tree(&bg_root, (Role::Window, ""), None, &[]);
        let bg_desktop_id = bg_tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Kind::Button && n.label() == Some("Desktop"))
            .map(|(id, _)| *id)
            .expect("background Desktop button");

        let dialog = View::from(
            alert("Preferences")
                .content(button("Desktop").on_press(Told::Closed))
                .answer("Done", Answer::Plain, Told::Closed),
        )
        .styled_in(&style());
        let with_modal = crate::overlay![
            View::from(crate::column![
                button("Desktop").on_press(Told::Opened),
                button("Home").on_press(Told::Flipped),
            ])
            .styled_in(&style()),
            scrim(Some(Told::Closed)).styled_in(&style()),
            dialog,
        ];
        let (modal_root, modal_nodes) = described(with_modal);
        let buttons = with(&modal_nodes, Kind::Button);
        let names: Vec<_> = buttons.iter().filter_map(|b| b.label()).collect();
        assert_eq!(
            names,
            ["Desktop", "Done"],
            "background sidebar and duplicate views must be excluded behind a modal dialog"
        );
        let modal_dialog = with(&modal_nodes, Kind::AlertDialog);
        assert_eq!(modal_dialog.len(), 1);
        assert!(
            modal_dialog[0]
                .bounds()
                .is_some_and(|b| b.x0 > 0.0 || b.y0 > 0.0),
            "modal dialog must preserve surface-relative bounds when scoped"
        );
        let stale_request = ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: bg_desktop_id,
            data: None,
        };
        assert!(
            act(&modal_root, &stale_request).is_none(),
            "stale action targeting a background node behind an active modal must be ignored"
        );
    }

    #[test]
    fn clicking_a_view_fires_ancestor_picked_handlers() {
        use crate::button;

        let mut keep: View<Told> = button("Keep").on_press(Told::Flipped).into();
        keep.handlers_mut().keeps_popover = true;
        let panel: View<Told> = crate::column![button("Pick").on_press(Told::Opened), keep,]
            .on_pick_within(Told::Closed)
            .modal()
            .into();
        let (root, _) = described(panel.styled_in(&style()));
        let update = tree(&root, (Role::Window, ""), None, &[]);
        let target_of = |name: &str| {
            update
                .nodes
                .iter()
                .find(|(_, node)| node.role() == Kind::Button && node.label() == Some(name))
                .map(|(id, _)| *id)
                .expect(name)
        };
        let click = |target| ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: target,
            data: None,
        };
        let Some(Asked::Told(picked)) = act(&root, &click(target_of("Pick"))) else {
            panic!("clicking Pick should deliver its message and ancestor picked");
        };
        assert_eq!(picked, vec![Told::Opened, Told::Closed]);
        let Some(Asked::Told(kept)) = act(&root, &click(target_of("Keep"))) else {
            panic!("clicking Keep should deliver only its own message");
        };
        assert_eq!(kept, vec![Told::Flipped]);
    }

    #[test]
    fn accessible_terminal_is_lazy_and_builds_text_runs_and_selection() {
        use std::{cell::Cell, rc::Rc};

        let builds = Rc::new(Cell::new(0_usize));
        let builds_cb = Rc::clone(&builds);
        let handle = super::AccessHandle::new();
        let notified = Rc::new(Cell::new(0_usize));
        let notified_cb = Rc::clone(&notified);
        let view: View<Told> = crate::view::empty()
            .min_size(200.0, 100.0)
            .accessible_terminal(handle.clone(), move || {
                builds_cb.set(builds_cb.get() + 1);
                super::AccessibleTerminal {
                    name: Some("Shell".to_owned()),
                    runs: vec![
                        super::AccessibleTextRun {
                            text: "$ ls".to_owned(),
                            bounds: [0.0, 0.0, 40.0, 16.0],
                            character_lengths: vec![1, 1, 1, 1],
                            character_positions: vec![0.0, 10.0, 20.0, 30.0],
                            character_widths: vec![10.0; 4],
                        },
                        super::AccessibleTextRun {
                            text: "ok".to_owned(),
                            bounds: [0.0, 16.0, 20.0, 16.0],
                            character_lengths: vec![1, 1],
                            character_positions: vec![0.0, 10.0],
                            character_widths: vec![10.0; 2],
                        },
                    ],
                    selection: Some((
                        super::AccessibleTextPosition {
                            run_index: 0,
                            character_index: 2,
                        },
                        super::AccessibleTextPosition {
                            run_index: 1,
                            character_index: 1,
                        },
                    )),
                }
            });
        let root = drawn(view.styled_in(&style()), 200.0, 100.0);
        assert_eq!(builds.get(), 0, "terminal builder must not run during draw");

        let notify: Rc<dyn Fn()> = Rc::new(move || notified_cb.set(notified_cb.get() + 1));
        let noop: Rc<dyn Fn()> = Rc::new(|| {});
        super::bind_handles(&root, &notify, &noop);
        handle.notify_changed();
        assert_eq!(notified.get(), 1);

        let update = tree(&root, (Role::Window, ""), None, &[]);
        assert_eq!(builds.get(), 1);
        let terminal = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Kind::Terminal)
            .map(|(_, n)| n)
            .expect("terminal node");
        assert_eq!(terminal.label(), Some("Shell"));
        assert!(terminal.text_selection().is_some());
        assert_eq!(terminal.children().len(), 2);
        let runs: Vec<_> = update
            .nodes
            .iter()
            .filter(|(_, n)| n.role() == Kind::TextRun)
            .map(|(_, n)| n)
            .collect();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].value(), Some("$ ls"));
        assert_eq!(runs[1].value(), Some("ok"));

        // Verify character positions and widths scale with frame.scale alongside bounds.
        let mut scaled_nodes = Vec::new();
        let mut scaled_listed = Vec::new();
        let mut scaled_toggle = None;
        let scaled_frame = crate::input::Frame {
            x: 0.0,
            y: 0.0,
            scale: 2.0,
            top: None,
        };
        let within = Within {
            frame: scaled_frame,
            ..Within::SURFACE
        };
        super::walk(
            &root,
            within,
            &mut scaled_toggle,
            &mut scaled_nodes,
            &mut scaled_listed,
        );
        let scaled_run = scaled_nodes
            .iter()
            .find_map(|(_, n)| {
                (n.role() == Kind::TextRun && n.value() == Some("$ ls")).then_some(n)
            })
            .expect("scaled run");
        assert_eq!(
            scaled_run.character_positions(),
            Some(&[0.0, 20.0, 40.0, 60.0][..])
        );
        assert_eq!(scaled_run.character_widths(), Some(&[20.0; 4][..]));
    }

    fn pressable_access_id(node: &Node<Told>) -> Option<accesskit::NodeId> {
        if node.handlers.pressable() {
            return super::access_id(node, 0);
        }
        node.children.iter().find_map(pressable_access_id)
    }

    #[test]
    fn disabled_leaving_and_hidden_ancestors_block_access_actions() {
        use crate::button;

        let click = |target| ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: target,
            data: None,
        };

        let disabled: View<Told> = crate::column![button("Go").on_press(Told::Opened)]
            .enabled(false)
            .into();
        let (disabled_root, disabled_nodes) = described(disabled.styled_in(&style()));
        let buttons = with(&disabled_nodes, Kind::Button);
        assert_eq!(buttons.len(), 1);
        assert!(buttons[0].is_disabled());
        assert!(!buttons[0].supports_action(Action::Click));
        assert_eq!(
            asked(&disabled_root, Kind::Button, Action::Click, None),
            None
        );

        let active: View<Told> = crate::column![button("Go").on_press(Told::Opened)].into();
        let (mut leaving_root, _) = described(active.styled_in(&style()));
        let leaving_target = pressable_access_id(&leaving_root).expect("active button id");
        assert!(act(&leaving_root, &click(leaving_target)).is_some());
        leaving_root.leaving = Some(1);
        assert!(act(&leaving_root, &click(leaving_target)).is_none());
        assert!(super::view_of(&leaving_root, leaving_target).is_none());

        let hidden: View<Told> = crate::column![button("Go").on_press(Told::Opened)]
            .hidden_from_access()
            .into();
        let (hidden_root, hidden_nodes) = described(hidden.styled_in(&style()));
        assert_eq!(with(&hidden_nodes, Kind::Button), [] as [&Described; 0]);
        let hidden_target = pressable_access_id(&hidden_root).expect("hidden button id");
        assert!(act(&hidden_root, &click(hidden_target)).is_none());
        assert!(super::view_of(&hidden_root, hidden_target).is_none());
    }

    #[test]
    fn read_only_entry_omits_and_rejects_set_value() {
        let locked = entry::<Told>("fixed")
            .read_only()
            .on_input(|_| Told::Opened);
        let (locked_root, locked_nodes) = described(locked);
        let inputs = with(&locked_nodes, Kind::TextInput);
        assert_eq!(inputs.len(), 1);
        assert!(!inputs[0].supports_action(Action::SetValue));
        assert!(inputs[0].supports_action(Action::Focus));
        assert_eq!(
            asked(
                &locked_root,
                Kind::TextInput,
                Action::SetValue,
                Some(ActionData::Value("changed".into())),
            ),
            None
        );

        let multiline = entry::<Told>("lines")
            .multiline()
            .read_only()
            .on_input(|_| Told::Opened);
        let (multiline_root, multiline_nodes) = described(multiline);
        let areas = with(&multiline_nodes, Kind::TextInput);
        assert_eq!(areas.len(), 1);
        assert!(!areas[0].supports_action(Action::SetValue));
        assert_eq!(
            asked(
                &multiline_root,
                Kind::TextInput,
                Action::SetValue,
                Some(ActionData::Value("changed".into())),
            ),
            None
        );

        let editable = entry::<Told>("edit").on_input(|_| Told::Opened);
        let (editable_root, editable_nodes) = described(editable);
        let inputs = with(&editable_nodes, Kind::TextInput);
        assert_eq!(inputs.len(), 1);
        assert!(inputs[0].supports_action(Action::SetValue));
        assert_eq!(
            asked(
                &editable_root,
                Kind::TextInput,
                Action::SetValue,
                Some(ActionData::Value("changed".into())),
            ),
            Some(Told::Opened)
        );
    }

    #[test]
    fn popover_collapse_closes_open_popover_and_expand_is_idempotent() {
        let choices = vec!["Left".to_owned(), "Right".to_owned()];
        let row = View::from(combo_row("Hand", &choices, 1, Told::Picked).on_open(Told::Opened))
            .styled_in(&style());
        let (mut root, _) = described(row);
        let target_of = |root: &Node<Told>| {
            let update = tree(root, (Role::Window, ""), None, &[]);
            update
                .nodes
                .into_iter()
                .find(|(_, node)| node.role() == Kind::ComboBox)
                .expect("combo box node")
        };
        let req = |target, action| ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node: target,
            data: None,
        };

        let (target, _) = target_of(&root);
        assert!(
            act(&root, &req(target, Action::Collapse)).is_none(),
            "collapsing a closed popover must be a no-op"
        );

        let Some(Asked::Open(row_id, told)) = act(&root, &req(target, Action::Expand)) else {
            panic!("expanding a closed popover must open it");
        };
        assert_eq!(told, Some(Told::Opened));
        assert!(root.open_popover(row_id, false));
        assert!(root.popover_open_within());

        let (target, node) = target_of(&root);
        assert_eq!(node.is_expanded(), Some(true));
        assert!(
            act(&root, &req(target, Action::Expand)).is_none(),
            "expanding an already open popover must not re-fire on_open"
        );

        let Some(Asked::PickedRan(anchor)) = act(&root, &req(target, Action::Collapse)) else {
            panic!("collapsing an open popover must close it without re-firing on_open");
        };
        let mut dismissed = Vec::new();
        assert!(root.close_popover_at(anchor, &mut dismissed));
        assert!(!root.popover_open_within());
        assert_eq!(target_of(&root).1.is_expanded(), Some(false));
    }

    #[test]
    fn expander_row_expand_and_collapse_are_idempotent() {
        use crate::rows::expander_row;

        let req = |target, action| ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node: target,
            data: None,
        };
        let header_of = |root: &Node<Told>| {
            let update = tree(root, (Role::Window, ""), None, &[]);
            update
                .nodes
                .into_iter()
                .find(|(_, node)| node.label() == Some("Proxy"))
                .expect("expander header")
        };

        let uncontrolled =
            View::from(expander_row("Proxy", [list_row("Host")])).styled_in(&style());
        let (mut root, _) = described(uncontrolled);
        let (target, node) = header_of(&root);
        assert_eq!(node.is_expanded(), Some(false));
        assert!(act(&root, &req(target, Action::Collapse)).is_none());

        let Some(Asked::ToggleExpand(id)) = act(&root, &req(target, Action::Expand)) else {
            panic!("expanding a collapsed expander row must toggle it");
        };
        assert!(root.toggle_expand(id));
        let (target, node) = header_of(&root);
        assert_eq!(node.is_expanded(), Some(true));
        assert!(act(&root, &req(target, Action::Expand)).is_none());

        let Some(Asked::ToggleExpand(id)) = act(&root, &req(target, Action::Collapse)) else {
            panic!("collapsing an expanded expander row must toggle it");
        };
        assert!(root.toggle_expand(id));
        assert_eq!(header_of(&root).1.is_expanded(), Some(false));

        let open_ctrl =
            View::from(expander_row("Proxy", [list_row("Host")]).on_expand(true, Told::Flipped))
                .styled_in(&style());
        let (open_root, _) = described(open_ctrl);
        let (open_target, _) = header_of(&open_root);
        assert!(act(&open_root, &req(open_target, Action::Expand)).is_none());
        assert!(matches!(
            act(&open_root, &req(open_target, Action::Collapse)),
            Some(Asked::Told(ref msgs)) if msgs == &[Told::Flipped]
        ));

        let closed_ctrl =
            View::from(expander_row("Proxy", [list_row("Host")]).on_expand(false, Told::Flipped))
                .styled_in(&style());
        let (closed_root, _) = described(closed_ctrl);
        let (closed_target, _) = header_of(&closed_root);
        assert!(act(&closed_root, &req(closed_target, Action::Collapse)).is_none());
        assert!(matches!(
            act(&closed_root, &req(closed_target, Action::Expand)),
            Some(Asked::Told(ref msgs)) if msgs == &[Told::Flipped]
        ));
    }
}
