//! `xdg_popup`: menus and other short-lived surfaces placed against a
//! parent, each parent keeping those open from it.

use std::sync::{Arc, Mutex, OnceLock};

use wayland_protocols::xdg::shell::server::{
    xdg_popup::{self, XdgPopup},
    xdg_wm_base,
};
use wayland_server::{
    Client, DataInit, DisplayHandle, Resource, Weak, backend::ClientId,
    protocol::wl_surface::WlSurface,
};

use super::{
    Positioner,
    surface::{Acked, Configures, Shared, committed, geometry_of, is_role_object, xdg_of},
};
use crate::{
    compositor::{client_scale_of, from_client_rect, with_states},
    dispatch::Requests,
    geometry::{Logical, Point, Rectangle},
    serial::Serial,
    state::State,
};

/// What a popup is told by a configure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PopupState {
    /// Where it goes and its size, from its parent's window geometry.
    pub geometry: Rectangle<i32, Logical>,
    pub positioner: Positioner,
}

/// A popup, from its `xdg_popup`'s creation until its client destroys it.
#[derive(Debug, Clone)]
pub struct Popup(pub(super) Arc<PopupData>);

impl PartialEq for Popup {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Debug)]
pub(super) struct PopupData {
    xdg: Arc<Shared>,
    object: OnceLock<Weak<XdgPopup>>,
    inner: Mutex<Inner>,
}

#[derive(Debug)]
struct Inner {
    parent: Option<WlSurface>,
    asked: PopupState,
    configures: Configures<PopupState>,
    grab: Option<Serial>,
    token: Option<u32>,
    dismissed: bool,
}

#[derive(Debug, Default)]
struct Children(Mutex<Vec<std::sync::Weak<PopupData>>>);

fn children_of(parent: &WlSurface) -> Vec<Popup> {
    if !parent.is_alive() {
        return Vec::new();
    }
    with_states(parent, |states| {
        let Some(children) = states.data_map.get::<Children>() else {
            return Vec::new();
        };
        let mut children = children.0.lock().expect("a surface's popups");
        children.retain(|child| child.strong_count() > 0);
        children
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .map(Popup)
            .filter(Popup::alive)
            .collect()
    })
}

/// The most popups open one from another: far more than any menu nests,
/// and each is a step down the stack of every gathering of them.
pub(super) const MAX_POPUP_DEPTH: usize = 64;

pub(super) fn too_deep_to_open_from(parent: &WlSurface) -> bool {
    let mut count = 0;
    let mut surface = Some(parent.clone());
    while let Some(popup) = surface.as_ref().and_then(popup_of) {
        count += 1;
        surface = popup.parent();
    }
    count >= MAX_POPUP_DEPTH
}

/// Every popup open from `root` and from those open from it, topmost
/// first, each with its surface's origin from the root's window geometry.
pub fn popups_of(root: &WlSurface) -> Vec<(Popup, Point<i32, Logical>)> {
    let mut found = Vec::new();
    gather(root, Point::default(), &mut found);
    found
}

fn gather(
    parent: &WlSurface,
    at: Point<i32, Logical>,
    found: &mut Vec<(Popup, Point<i32, Logical>)>,
) {
    for child in children_of(parent).into_iter().rev() {
        let placed = at
            + child
                .committed()
                .map_or_else(Point::default, |state| state.geometry.loc);
        gather(child.wl_surface(), placed, found);
        let geometry = committed(child.wl_surface()).geometry.unwrap_or_default();
        let origin = Rectangle::new(placed - geometry.loc, (0, 0).into());
        let scale = client_scale_of(child.wl_surface());
        found.push((child, from_client_rect(origin, scale).loc));
    }
}

pub(super) fn dismiss_popups_of(parent: &WlSurface) {
    for child in children_of(parent).into_iter().rev() {
        child.dismiss();
    }
}

/// The popup `surface` is, while its object lives.
pub fn popup_of(surface: &WlSurface) -> Option<Popup> {
    xdg_of(surface)?.popup()
}

impl Popup {
    pub(super) fn new(xdg: Arc<Shared>, positioner: Positioner) -> Self {
        Self(Arc::new(PopupData {
            xdg,
            object: OnceLock::new(),
            inner: Mutex::new(Inner {
                parent: None,
                asked: PopupState {
                    geometry: positioner.geometry(),
                    positioner,
                },
                configures: Configures::new(),
                grab: None,
                token: None,
                dismissed: false,
            }),
        }))
    }

    pub(super) fn made(&self, object: &XdgPopup) {
        let _ = self.0.object.set(object.downgrade());
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.inner.lock().expect("a popup's state")
    }

    fn object(&self) -> Option<XdgPopup> {
        self.0.object.get()?.upgrade().ok()
    }

    /// The popup an `xdg_popup` object is, while it is its surface's.
    pub fn from_object(object: &XdgPopup) -> Option<Self> {
        let popup = object.data::<Self>()?;
        (object.is_alive() && popup.is_current()).then(|| popup.clone())
    }

    pub fn wl_surface(&self) -> &WlSurface {
        &self.0.xdg.surface
    }

    pub fn alive(&self) -> bool {
        self.object().is_some() && self.wl_surface().is_alive()
    }

    /// Sent `popup_done`: hidden.
    pub fn dismissed(&self) -> bool {
        self.inner().dismissed
    }

    /// The surface it was opened from.
    pub fn parent(&self) -> Option<WlSurface> {
        self.inner().parent.clone()
    }

    /// The surface of the window or layer surface it is open from, through
    /// the popups between.
    pub fn root(&self) -> Option<WlSurface> {
        let mut parent = self.parent()?;
        while let Some(popup) = popup_of(&parent) {
            parent = popup.parent()?;
        }
        Some(parent)
    }

    /// Where its parent's window geometry is from the root's: the places of
    /// the popups between.
    pub fn parent_offset(&self) -> Point<i32, Logical> {
        let mut offset = Point::default();
        let mut parent = self.parent();
        while let Some(popup) = parent.as_ref().and_then(popup_of) {
            offset += popup
                .committed()
                .map_or_else(Point::default, |state| state.geometry.loc);
            parent = popup.parent();
        }
        let scale = client_scale_of(self.wl_surface());
        from_client_rect(Rectangle::new(offset, (0, 0).into()), scale).loc
    }

    /// Its window geometry as of its last commit, none set being none.
    pub fn window_geometry(&self) -> Rectangle<i32, Logical> {
        geometry_of(self.wl_surface()).unwrap_or_default()
    }

    /// The positioner it is to be placed by.
    pub fn positioner(&self) -> Positioner {
        self.inner().asked.positioner
    }

    /// Places it, from its parent's window geometry, at its next configure.
    pub fn place(&self, geometry: Rectangle<i32, Logical>) {
        self.inner().asked.geometry = geometry;
    }

    /// What the configure its last commit answered told it, while it has a
    /// buffer.
    pub fn committed(&self) -> Option<PopupState> {
        match committed(self.wl_surface()).acked {
            Some(Acked::Popup(state)) => Some(state),
            _ => None,
        }
    }

    pub(super) fn acked(&self) -> Option<PopupState> {
        self.inner().configures.acked()
    }

    pub(super) fn ack(&self, serial: Serial) -> bool {
        self.inner().configures.ack(serial)
    }

    /// Whether it was sent a configure since it was made or unmapped.
    pub fn configured(&self) -> bool {
        self.inner().configures.configured
    }

    /// Tells it where it is placed: its first configure, or another for a
    /// reactive one of a client that knows of more than one.
    pub fn send_configure(&self) -> Option<Serial> {
        let (configured, reactive) = {
            let inner = self.inner();
            (inner.configures.configured, inner.asked.positioner.reactive)
        };
        let again = self
            .object()
            .is_some_and(|object| object.version() >= xdg_popup::EVT_REPOSITIONED_SINCE);
        if configured && !(reactive && again) {
            return None;
        }
        let token = self.inner().token.take();
        Some(self.send(token))
    }

    /// Answers a reposition with where it is now placed.
    pub fn send_repositioned(&self, token: u32) {
        if self.configured() {
            self.send(Some(token));
        } else {
            self.inner().token = Some(token);
        }
    }

    fn send(&self, token: Option<u32>) -> Serial {
        let serial = Serial::next();
        let asked = {
            let mut inner = self.inner();
            let asked = inner.asked;
            inner.configures.sent(serial, asked);
            asked
        };
        let Some(object) = self.object() else {
            return serial;
        };
        if let Some(token) = token {
            object.repositioned(token);
        }
        let geometry = asked.geometry;
        object.configure(
            geometry.loc.x,
            geometry.loc.y,
            geometry.size.w,
            geometry.size.h,
        );
        self.0.xdg.configure(serial);
        serial
    }

    pub(crate) fn adopt(&self, parent: &WlSurface) -> bool {
        {
            let mut inner = self.inner();
            if inner.parent.is_some() || inner.configures.configured {
                return false;
            }
            inner.parent = Some(parent.clone());
        }
        if parent.is_alive() {
            with_states(parent, |states| {
                states.data_map.insert_if_missing(Children::default);
                let children = states.data_map.get::<Children>().expect("the popups");
                children
                    .0
                    .lock()
                    .expect("a surface's popups")
                    .push(Arc::downgrade(&self.0));
            });
        }
        true
    }

    fn leave_parent(&self) {
        let Some(parent) = self.parent().filter(WlSurface::is_alive) else {
            return;
        };
        with_states(&parent, |states| {
            if let Some(children) = states.data_map.get::<Children>() {
                children
                    .0
                    .lock()
                    .expect("a surface's popups")
                    .retain(|child| !std::ptr::eq(child.as_ptr(), Arc::as_ptr(&self.0)));
            }
        });
    }

    /// Dismisses it and those open from it, topmost first: they show no
    /// more, and their clients are told to destroy them.
    pub fn dismiss(&self) {
        dismiss_popups_of(self.wl_surface());
        if std::mem::replace(&mut self.inner().dismissed, true) {
            return;
        }
        self.leave_parent();
        if let Some(object) = self.object() {
            object.popup_done();
        }
    }

    pub(crate) fn not_the_topmost(&self, message: &str) {
        self.0
            .xdg
            .refuse(xdg_wm_base::Error::NotTheTopmostPopup, message);
    }

    pub(crate) fn has_grab(&self) -> bool {
        self.inner().grab.is_some()
    }

    pub(super) fn take_grab(&self) -> Option<Serial> {
        self.inner().grab.take()
    }

    pub(super) fn unmapped(&self) {
        self.inner().configures.unmapped();
    }

    fn is_current(&self) -> bool {
        is_role_object(&self.0.xdg, &self.0)
    }

    fn has_children(&self) -> bool {
        !children_of(self.wl_surface()).is_empty()
    }
}

impl Requests<XdgPopup> for Popup {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &XdgPopup,
        request: xdg_popup::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use xdg_popup::Request;
        if !self.is_current() {
            return;
        }
        match request {
            Request::Grab { serial, .. } => {
                if self.committed().is_some() {
                    resource.post_error(xdg_popup::Error::InvalidGrab, "the popup is mapped");
                } else if self.has_children() {
                    self.0.xdg.refuse(
                        xdg_wm_base::Error::NotTheTopmostPopup,
                        "a popup is open from it",
                    );
                } else {
                    self.inner().grab = Some(Serial::from(serial));
                }
            }
            Request::Reposition { positioner, token } => {
                let positioner = positioner
                    .data::<super::positioner::Rules>()
                    .map(super::positioner::Rules::get)
                    .unwrap_or_default();
                if !positioner.complete() {
                    self.0.xdg.refuse(
                        xdg_wm_base::Error::InvalidPositioner,
                        "the positioner has no size or no anchor rectangle",
                    );
                    return;
                }
                if self.dismissed() {
                    return;
                }
                {
                    let mut inner = self.inner();
                    inner.asked = PopupState {
                        geometry: positioner.geometry(),
                        positioner,
                    };
                }
                state.popup_repositioned(self, token);
            }
            Request::Destroy if self.has_children() => {
                self.0.xdg.refuse(
                    xdg_wm_base::Error::NotTheTopmostPopup,
                    "destroyed before the popups open from it",
                );
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, _resource: &XdgPopup) {
        if !self.is_current() {
            return;
        }
        state.popup_destroyed(self);
        dismiss_popups_of(self.wl_surface());
        self.leave_parent();
        self.0.xdg.role_object_gone(Arc::as_ptr(&self.0).cast());
    }
}
