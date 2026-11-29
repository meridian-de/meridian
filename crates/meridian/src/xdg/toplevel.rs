//! `xdg_toplevel`: an app's window, what it asks of Meridian and the
//! configures it is told its size and states by.

use std::sync::{Arc, Mutex};

use wayland_protocols::xdg::{
    decoration::zv1::server::zxdg_toplevel_decoration_v1::{self, Mode, ZxdgToplevelDecorationV1},
    dialog::v1::server::xdg_dialog_v1::XdgDialogV1,
    shell::server::xdg_toplevel::{self, ResizeEdge, XdgToplevel},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, Resource, WEnum, Weak, backend::ClientId,
    protocol::wl_surface::WlSurface,
};

use super::surface::{Acked, Configures, Shared, committed, is_role_object, xdg_of};
use crate::{
    compositor::client_scale_of,
    dispatch::Requests,
    geometry::{Logical, Size},
    security,
    serial::Serial,
    state::State,
};

/// The states a toplevel is told it is in, by their numbers on the wire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct States(u32);

impl States {
    pub fn contains(self, state: xdg_toplevel::State) -> bool {
        self.0 & bit(state) != 0
    }

    /// Sets or clears a state: whether that changed it.
    pub fn set(&mut self, state: xdg_toplevel::State, on: bool) -> bool {
        let was = self.contains(state);
        if on {
            self.0 |= bit(state);
        } else {
            self.0 &= !bit(state);
        }
        was != on
    }

    fn wire(self, version: u32) -> Vec<u8> {
        (1..32)
            .filter(|number| self.0 & (1 << number) != 0 && version >= since(*number))
            .flat_map(|number: u32| number.to_ne_bytes())
            .collect()
    }
}

fn bit(state: xdg_toplevel::State) -> u32 {
    1 << u32::from(state)
}

fn since(number: u32) -> u32 {
    match number {
        // Tiled on each edge.
        5..=8 => 2,
        // Suspended.
        9 => 6,
        // Constrained on each edge.
        10..=13 => 7,
        _ => 1,
    }
}

/// What a toplevel is told by a configure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToplevelState {
    /// Its window geometry's size, or none for one of its own.
    pub size: Option<Size<i32, Logical>>,
    /// What a size of its own is to keep within.
    pub bounds: Option<Size<i32, Logical>>,
    pub states: States,
    /// Who draws its frame, told to a toplevel that asked about it.
    pub decoration: Option<Mode>,
}

/// An app's window, from its `xdg_toplevel`'s creation until its client
/// destroys it.
#[derive(Debug, Clone)]
pub struct Toplevel(pub(super) Arc<ToplevelData>);

impl PartialEq for Toplevel {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Debug)]
pub(super) struct ToplevelData {
    xdg: Arc<Shared>,
    object: std::sync::OnceLock<Weak<XdgToplevel>>,
    inner: Mutex<Inner>,
}

#[derive(Debug)]
struct Inner {
    title: Option<String>,
    app_id: Option<String>,
    parent: Option<WlSurface>,
    asked: ToplevelState,
    configures: Configures<ToplevelState>,
    decoration: Option<Weak<ZxdgToplevelDecorationV1>>,
    decoration_told: bool,
    decoration_dropped: bool,
    dialog: Option<Weak<XdgDialogV1>>,
    modal: bool,
}

impl Inner {
    fn new() -> Self {
        Self {
            title: None,
            app_id: None,
            parent: None,
            asked: ToplevelState::default(),
            configures: Configures::new(),
            decoration: None,
            decoration_told: false,
            decoration_dropped: false,
            dialog: None,
            modal: false,
        }
    }
}

/// The toplevel `surface` is the window of, while its object lives.
pub fn toplevel_of(surface: &WlSurface) -> Option<Toplevel> {
    xdg_of(surface)?.toplevel()
}

impl Toplevel {
    pub(super) fn new(xdg: Arc<Shared>) -> Self {
        Self(Arc::new(ToplevelData {
            xdg,
            object: std::sync::OnceLock::new(),
            inner: Mutex::new(Inner::new()),
        }))
    }

    pub(super) fn made(&self, object: &XdgToplevel) {
        let _ = self.0.object.set(object.downgrade());
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.inner.lock().expect("a toplevel's state")
    }

    fn object(&self) -> Option<XdgToplevel> {
        self.0.object.get()?.upgrade().ok()
    }

    /// The toplevel an `xdg_toplevel` object is, while it is its surface's.
    pub fn from_object(object: &XdgToplevel) -> Option<Self> {
        let toplevel = object.data::<Self>()?;
        (object.is_alive() && is_role_object(&toplevel.0.xdg, &toplevel.0))
            .then(|| toplevel.clone())
    }

    /// Whether `object` is its `xdg_toplevel`.
    pub fn is(&self, object: &XdgToplevel) -> bool {
        self.0
            .object
            .get()
            .is_some_and(|ours| ours.id() == object.id())
    }

    pub fn wl_surface(&self) -> &WlSurface {
        &self.0.xdg.surface
    }

    pub fn alive(&self) -> bool {
        self.object().is_some() && self.wl_surface().is_alive()
    }

    pub fn title(&self) -> Option<String> {
        self.inner().title.clone()
    }

    /// The app id it set; for a client from a sandbox that names its app,
    /// that app's id unless the one set is it or one under it, as an app's
    /// second desktop entry, so that no sandboxed app passes for another.
    pub fn app_id(&self) -> Option<String> {
        let set = self.inner().app_id.clone();
        let Some(own) = self.wl_surface().client().and_then(|client| {
            security::sandbox_of(&client)
                .and_then(|sandbox| sandbox.app_id.clone())
                .filter(|own| !own.is_empty())
        }) else {
            return set;
        };
        let under = set.as_deref().is_some_and(|set| {
            set.strip_prefix(own.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        });
        if under { set } else { Some(own) }
    }

    pub fn parent(&self) -> Option<WlSurface> {
        self.inner().parent.clone()
    }

    /// Makes it belong to `parent`, as xdg-foreign does, or to nothing.
    pub fn set_parent(&self, parent: Option<WlSurface>) {
        self.inner().parent = parent;
    }

    /// A dialog its client says its parent cannot be used past.
    pub fn modal(&self) -> bool {
        self.inner().modal
    }

    /// The smallest and largest size it allows as of its last commit, 0
    /// where it sets none.
    pub fn size_limits(&self) -> (Size<i32, Logical>, Size<i32, Logical>) {
        let cached = committed(self.wl_surface());
        let scale = client_scale_of(self.wl_surface());
        // Those of a commit that ended its client may be negative still.
        let size = |(width, height): (i32, i32)| {
            Size::<i32, Logical>::from((width.max(0), height.max(0)))
                .to_f64()
                .downscale(scale)
                .to_i32_round()
        };
        (size(cached.min_size), size(cached.max_size))
    }

    /// Changes what its next configure tells it.
    pub fn with_asked<T>(&self, change: impl FnOnce(&mut ToplevelState) -> T) -> T {
        change(&mut self.inner().asked)
    }

    /// What the configure its last commit answered told it, while it has
    /// a buffer.
    pub fn committed(&self) -> Option<ToplevelState> {
        match committed(self.wl_surface()).acked {
            Some(Acked::Toplevel(state)) => Some(state),
            _ => None,
        }
    }

    pub(super) fn acked(&self) -> Option<ToplevelState> {
        self.inner().configures.acked()
    }

    pub(super) fn ack(&self, serial: Serial) -> bool {
        self.inner().configures.ack(serial)
    }

    /// Whether it was sent a configure since it was made or unmapped.
    pub fn configured(&self) -> bool {
        self.inner().configures.configured
    }

    /// Tells it what changed since its last configure, if anything did or
    /// none went out yet.
    pub fn send_pending_configure(&self) -> Option<Serial> {
        let due = {
            let inner = self.inner();
            let untold_decoration = !inner.decoration_told
                && inner
                    .decoration
                    .as_ref()
                    .is_some_and(|decoration| decoration.upgrade().is_ok());
            !inner.configures.configured
                || inner.configures.told() != Some(inner.asked)
                || untold_decoration
        };
        due.then(|| self.send_configure())
    }

    /// Tells it its size and states, changed or not.
    pub fn send_configure(&self) -> Serial {
        let serial = Serial::next();
        let (asked, first, bounds_changed, decoration) = {
            let mut inner = self.inner();
            let asked = inner.asked;
            let told = inner.configures.told();
            let first = !inner.configures.configured;
            let bounds_changed = told.is_none_or(|told| told.bounds != asked.bounds);
            let decoration = inner
                .decoration
                .as_ref()
                .and_then(|decoration| decoration.upgrade().ok())
                .filter(|_| {
                    !inner.decoration_told
                        || told.is_none_or(|told| told.decoration != asked.decoration)
                });
            if decoration.is_some() {
                inner.decoration_told = true;
            }
            inner.configures.sent(serial, asked);
            (asked, first, first || bounds_changed, decoration)
        };
        let Some(object) = self.object() else {
            return serial;
        };
        if let Some(decoration) = decoration {
            decoration.configure(asked.decoration.unwrap_or(Mode::ClientSide));
        }
        let version = object.version();
        // Told in its client's units.
        let scale = client_scale_of(self.wl_surface());
        let to_client = |size: Size<i32, Logical>| size.to_f64().upscale(scale).to_i32_round();
        if bounds_changed && version >= xdg_toplevel::EVT_CONFIGURE_BOUNDS_SINCE {
            let bounds = to_client(asked.bounds.unwrap_or_default());
            object.configure_bounds(bounds.w, bounds.h);
        }
        if first && version >= xdg_toplevel::EVT_WM_CAPABILITIES_SINCE {
            use xdg_toplevel::WmCapabilities;
            let capabilities = [
                WmCapabilities::WindowMenu,
                WmCapabilities::Maximize,
                WmCapabilities::Fullscreen,
                WmCapabilities::Minimize,
            ];
            object.wm_capabilities(
                capabilities
                    .into_iter()
                    .flat_map(|capability| u32::from(capability).to_ne_bytes())
                    .collect(),
            );
        }
        let size = to_client(asked.size.unwrap_or_default());
        object.configure(size.w, size.h, asked.states.wire(version));
        self.0.xdg.configure(serial);
        serial
    }

    /// Asks its client to close it.
    pub fn close(&self) {
        if let Some(object) = self.object() {
            object.close();
        }
    }

    pub(super) fn unmapped(&self) -> Option<WlSurface> {
        let mut inner = self.inner();
        inner.configures.unmapped();
        inner.title = None;
        inner.app_id = None;
        inner.asked = ToplevelState::default();
        inner.decoration_told = false;
        inner.parent.take()
    }

    pub(super) fn refuse_size(&self, limits: String) {
        if let Some(object) = self.object() {
            object.post_error(xdg_toplevel::Error::InvalidSize, limits);
        }
    }

    fn would_loop(&self, parent: &WlSurface) -> bool {
        let mut at = Some(parent.clone());
        while let Some(surface) = at {
            if surface == *self.wl_surface() {
                return true;
            }
            at = toplevel_of(&surface).and_then(|toplevel| toplevel.parent());
        }
        false
    }

    /// Whether xdg-foreign may make it belong to `parent`.
    pub fn can_belong_to(&self, parent: &WlSurface) -> bool {
        !self.would_loop(parent)
    }

    pub(super) fn decoration(&self) -> Option<ZxdgToplevelDecorationV1> {
        let inner = self.inner();
        inner.decoration.as_ref()?.upgrade().ok()
    }

    pub(super) fn set_decoration(&self, decoration: &ZxdgToplevelDecorationV1) {
        let mut inner = self.inner();
        inner.decoration = Some(decoration.downgrade());
        inner.decoration_told = false;
        inner.decoration_dropped = false;
    }

    pub(super) fn decoration_gone(&self, decoration: &ZxdgToplevelDecorationV1) {
        let mut inner = self.inner();
        if inner
            .decoration
            .as_ref()
            .is_some_and(|ours| ours.id() == decoration.id())
        {
            inner.decoration = None;
            inner.decoration_dropped = true;
        }
    }

    pub(super) fn take_decoration_dropped(&self) -> bool {
        std::mem::take(&mut self.inner().decoration_dropped)
    }

    pub(super) fn has_dialog(&self) -> bool {
        let inner = self.inner();
        inner
            .dialog
            .as_ref()
            .is_some_and(|dialog| dialog.upgrade().is_ok())
    }

    pub(super) fn set_dialog(&self, dialog: &XdgDialogV1) {
        let mut inner = self.inner();
        inner.dialog = Some(dialog.downgrade());
        inner.modal = false;
    }

    pub(super) fn set_modal(&self, dialog: &XdgDialogV1, modal: bool) {
        let mut inner = self.inner();
        if inner
            .dialog
            .as_ref()
            .is_some_and(|ours| ours.id() == dialog.id())
        {
            inner.modal = modal;
        }
    }

    pub(super) fn dialog_gone(&self, dialog: &XdgDialogV1) {
        let mut inner = self.inner();
        if inner
            .dialog
            .as_ref()
            .is_some_and(|ours| ours.id() == dialog.id())
        {
            inner.dialog = None;
            inner.modal = false;
        }
    }

    pub(super) fn is_current(&self) -> bool {
        is_role_object(&self.0.xdg, &self.0)
    }

    pub(super) fn has_buffer(&self) -> bool {
        let surface = self.wl_surface();
        surface.is_alive()
            && (crate::scene::is_mapped(surface)
                || crate::compositor::with_states(surface, |states| {
                    crate::compositor::attaches(states) == Some(true)
                }))
    }
}

impl Requests<XdgToplevel> for Toplevel {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &XdgToplevel,
        request: xdg_toplevel::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use xdg_toplevel::{Error, Request};
        if !self.is_current() {
            return;
        }
        match request {
            Request::SetParent { parent } => {
                let parent = parent.as_ref().and_then(Self::from_object);
                if let Some(parent) = &parent
                    && self.would_loop(parent.wl_surface())
                {
                    resource.post_error(
                        Error::InvalidParent,
                        "the parent is the toplevel or belongs to it",
                    );
                    return;
                }
                // An unmapped parent is as good as none.
                let parent = parent.filter(|parent| parent.committed().is_some());
                self.set_parent(parent.map(|parent| parent.wl_surface().clone()));
            }
            Request::SetTitle { title } => {
                let changed = {
                    let mut inner = self.inner();
                    let changed = inner.title.as_ref() != Some(&title);
                    inner.title = Some(title);
                    changed
                };
                if changed {
                    state.title_changed(self);
                }
            }
            Request::SetAppId { app_id } => self.inner().app_id = Some(app_id),
            Request::ShowWindowMenu { serial, x, y, .. } => {
                state.window_menu_asked(self, Serial::from(serial), (x, y).into());
            }
            Request::Move { serial, .. } => state.move_asked(self, Serial::from(serial)),
            Request::Resize { serial, edges, .. } => match edges {
                WEnum::Value(edges) if edges != ResizeEdge::None => {
                    state.resize_asked(self, Serial::from(serial), edges);
                }
                WEnum::Value(_) => {}
                WEnum::Unknown(edges) => {
                    resource.post_error(Error::InvalidResizeEdge, format!("edges {edges}"));
                }
            },
            Request::SetMaxSize { width, height } => self.limit(|cached| {
                cached.max_size = (width, height);
            }),
            Request::SetMinSize { width, height } => self.limit(|cached| {
                cached.min_size = (width, height);
            }),
            Request::SetMaximized => state.maximize_asked(self, true),
            Request::UnsetMaximized => state.maximize_asked(self, false),
            Request::SetFullscreen { output } => state.fullscreen_asked(self, output.as_ref()),
            Request::UnsetFullscreen => state.unfullscreen_asked(self),
            Request::SetMinimized => state.minimize_asked(self),
            Request::Destroy => {
                if let Some(decoration) = self.decoration() {
                    decoration.post_error(
                        zxdg_toplevel_decoration_v1::Error::Orphaned,
                        "the toplevel went before its decoration object",
                    );
                }
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, _resource: &XdgToplevel) {
        if !self.is_current() {
            return;
        }
        state.toplevel_destroyed(self);
        state.play_menus_closing(self.wl_surface());
        super::popup::dismiss_popups_of(self.wl_surface());
        let parent = self.unmapped();
        self.0.xdg.role_object_gone(Arc::as_ptr(&self.0).cast());
        state.toplevel_unmapped(self, parent.as_ref());
    }
}

impl Toplevel {
    fn limit(&self, change: impl FnOnce(&mut super::surface::Cached)) {
        let surface = self.wl_surface();
        if surface.is_alive() {
            crate::compositor::with_states(surface, |states| {
                change(
                    states
                        .cached_state
                        .get::<super::surface::Cached>()
                        .pending(),
                );
            });
        }
    }
}
