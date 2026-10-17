//! `xdg_surface`: the base a window or a popup is made on, the configures it
//! is sent and acks, and what each commit of it must hold to.

use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

use smithay::{
    reexports::{
        wayland_protocols::xdg::shell::server::{
            xdg_popup::XdgPopup,
            xdg_positioner::XdgPositioner,
            xdg_surface::{self, XdgSurface},
            xdg_toplevel::XdgToplevel,
            xdg_wm_base::{self, XdgWmBase},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, Resource, Weak, backend::ClientId,
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Rectangle, Serial},
    wayland::{
        Dispatch2,
        compositor::{
            BufferAssignment, Cacheable, SurfaceAttributes, add_pre_commit_hook, get_role,
            give_role, with_states,
        },
    },
};

use super::{
    popup::{Popup, PopupData, PopupState},
    positioner::Rules,
    toplevel::{Toplevel, ToplevelData, ToplevelState},
};
use crate::state::State;

pub(super) const TOPLEVEL_ROLE: &str = "xdg_toplevel";
pub(super) const POPUP_ROLE: &str = "xdg_popup";

#[derive(Debug, Default)]
struct Marks(Mutex<std::sync::Weak<Shared>>);

pub(super) fn xdg_of(surface: &WlSurface) -> Option<Arc<Shared>> {
    if !surface.is_alive() {
        return None;
    }
    with_states(surface, |states| {
        let marks = states.data_map.get::<Marks>()?;
        marks.0.lock().expect("a surface's xdg marks").upgrade()
    })
}

#[derive(Debug)]
pub(super) struct Shared {
    pub(super) surface: WlSurface,
    object: OnceLock<Weak<XdgSurface>>,
    wm_base: Weak<XdgWmBase>,
    live: Arc<AtomicUsize>,
    role: Mutex<RoleObject>,
}

#[derive(Debug, Default)]
enum RoleObject {
    #[default]
    None,
    Toplevel(std::sync::Weak<ToplevelData>),
    Popup(std::sync::Weak<PopupData>),
}

impl Shared {
    pub(super) fn object(&self) -> Option<XdgSurface> {
        self.object.get()?.upgrade().ok()
    }

    pub(super) fn refuse(&self, error: xdg_wm_base::Error, message: impl Into<String>) {
        if let Ok(wm_base) = self.wm_base.upgrade() {
            wm_base.post_error(error, message);
        }
    }

    pub(super) fn refuse_surface(&self, error: xdg_surface::Error, message: impl Into<String>) {
        if let Some(object) = self.object() {
            object.post_error(error, message);
        }
    }

    pub(super) fn configure(&self, serial: Serial) {
        if let Some(object) = self.object() {
            object.configure(serial.into());
        }
    }

    pub(super) fn toplevel(&self) -> Option<Toplevel> {
        match &*self.role.lock().expect("an xdg_surface's role") {
            RoleObject::Toplevel(toplevel) => toplevel.upgrade().map(Toplevel),
            _ => None,
        }
    }

    pub(super) fn popup(&self) -> Option<Popup> {
        match &*self.role.lock().expect("an xdg_surface's role") {
            RoleObject::Popup(popup) => popup.upgrade().map(Popup),
            _ => None,
        }
    }

    fn has_role_object(&self) -> bool {
        self.toplevel().is_some() || self.popup().is_some()
    }

    pub(super) fn role_object_gone(&self, data: *const ()) {
        let mut role = self.role.lock().expect("an xdg_surface's role");
        let theirs = match &*role {
            RoleObject::Toplevel(toplevel) => toplevel.as_ptr().cast() == data,
            RoleObject::Popup(popup) => popup.as_ptr().cast() == data,
            RoleObject::None => false,
        };
        if theirs {
            *role = RoleObject::None;
        }
        drop(role);
        if theirs && self.surface.is_alive() {
            with_states(&self.surface, |states| {
                let mut cached = states.cached_state.get::<Cached>();
                *cached.pending() = Cached::default();
                *cached.current() = Cached::default();
            });
        }
    }

    fn take_role(&self, role: &'static str) -> bool {
        if self.has_role_object() {
            self.refuse_surface(
                xdg_surface::Error::AlreadyConstructed,
                "the xdg_surface has a role object",
            );
            return false;
        }
        if give_role(&self.surface, role).is_err() {
            self.refuse(xdg_wm_base::Error::Role, "the surface has another role");
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Cached {
    /// The window geometry set, which stays until set again.
    pub geometry: Option<Rectangle<i32, Logical>>,
    /// A toplevel's size limits as its client sets them, 0 where none is
    /// set; negative ones end the client.
    pub min_size: (i32, i32),
    pub max_size: (i32, i32),
    /// The configure acked as of the commit, while it has a buffer.
    pub acked: Option<Acked>,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Acked {
    Toplevel(ToplevelState),
    Popup(PopupState),
}

impl Cacheable for Cached {
    fn commit(&mut self, _display: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _display: &DisplayHandle) {
        *into = self;
    }
}

pub(super) fn committed(surface: &WlSurface) -> Cached {
    if !surface.is_alive() {
        return Cached::default();
    }
    with_states(surface, |states| {
        *states.cached_state.get::<Cached>().current()
    })
}

/// The window geometry an xdg surface set, as of its last commit.
pub fn geometry_of(surface: &WlSurface) -> Option<Rectangle<i32, Logical>> {
    committed(surface).geometry
}

#[derive(Debug)]
pub(super) struct Configures<T> {
    sent: Vec<(Serial, T)>,
    acked: Option<T>,
    /// Whether the first went out since it was made or unmapped.
    pub configured: bool,
}

impl<T: Copy> Configures<T> {
    pub(super) fn new() -> Self {
        Self {
            sent: Vec::new(),
            acked: None,
            configured: false,
        }
    }

    pub(super) fn told(&self) -> Option<T> {
        self.sent.last().map(|(_, sent)| *sent).or(self.acked)
    }

    pub(super) fn acked(&self) -> Option<T> {
        self.acked
    }

    pub(super) fn sent(&mut self, serial: Serial, state: T) {
        self.sent.push((serial, state));
        self.configured = true;
    }

    pub(super) fn ack(&mut self, serial: Serial) -> bool {
        let Some(at) = self.sent.iter().position(|(sent, _)| *sent == serial) else {
            return false;
        };
        self.acked = Some(self.sent[at].1);
        self.sent.drain(..=at);
        true
    }

    pub(super) fn unmapped(&mut self) {
        self.acked = None;
        self.configured = false;
    }
}

enum Next {
    Grab(Popup, Serial),
    ToplevelUnmapped(Toplevel, Option<WlSurface>),
    DecorationDropped(Toplevel),
}

fn check_commit(state: &mut State, _display: &DisplayHandle, surface: &WlSurface) {
    let Some(xdg) = xdg_of(surface) else {
        return;
    };
    let toplevel = xdg.toplevel();
    let popup = xdg.popup();
    if toplevel.is_none() && popup.is_none() {
        xdg.refuse_surface(
            xdg_surface::Error::NotConstructed,
            "a commit before a role object",
        );
        return;
    }
    if let Some(popup) = &popup
        && popup.parent().is_none()
    {
        xdg.refuse_surface(
            xdg_surface::Error::NotConstructed,
            "a popup committed without a parent",
        );
        return;
    }
    let next = with_states(surface, |states| {
        let attached = states
            .cached_state
            .get::<SurfaceAttributes>()
            .pending()
            .buffer
            .as_ref()
            .map(|buffer| matches!(buffer, BufferAssignment::NewBuffer(_)));
        let mut cached = states.cached_state.get::<Cached>();
        let pending = cached.pending();
        if let Some(toplevel) = &toplevel
            && let Some(limits) = wrong_limits(pending.min_size, pending.max_size)
        {
            toplevel.refuse_size(limits);
            return Err(());
        }
        let was_mapped = pending.acked.is_some();
        let mapped = attached.unwrap_or(was_mapped);
        let acked = match (&toplevel, &popup) {
            (Some(toplevel), _) => toplevel.acked().map(Acked::Toplevel),
            (None, Some(popup)) => popup.acked().map(Acked::Popup),
            (None, None) => None,
        };
        if mapped && acked.is_none() {
            xdg.refuse_surface(
                xdg_surface::Error::UnconfiguredBuffer,
                "a buffer before a configure was acked",
            );
            return Err(());
        }
        pending.acked = if mapped { acked } else { None };
        let mut next = Vec::new();
        if let Some(popup) = &popup
            && let Some(serial) = popup.take_grab()
        {
            next.push(Next::Grab(popup.clone(), serial));
        }
        if let Some(toplevel) = &toplevel
            && toplevel.take_decoration_dropped()
        {
            next.push(Next::DecorationDropped(toplevel.clone()));
        }
        let unmapped = was_mapped && !mapped;
        if unmapped {
            match (&toplevel, &popup) {
                (Some(toplevel), _) => {
                    let parent = toplevel.unmapped();
                    next.push(Next::ToplevelUnmapped(toplevel.clone(), parent));
                }
                (None, Some(popup)) => popup.unmapped(),
                (None, None) => {}
            }
        }
        Ok((next, unmapped))
    });
    let Ok((next, unmapped)) = next else {
        return;
    };
    if unmapped {
        state.play_menus_closing(surface);
        super::popup::dismiss_popups_of(surface);
    }
    for next in next {
        match next {
            Next::Grab(popup, serial) => state.popup_grab(popup, serial),
            Next::ToplevelUnmapped(toplevel, parent) => {
                state.toplevel_unmapped(&toplevel, parent.as_ref());
            }
            Next::DecorationDropped(toplevel) => state.decoration_dropped(&toplevel),
        }
    }
}

fn wrong_limits(min: (i32, i32), max: (i32, i32)) -> Option<String> {
    let negative = min.0 < 0 || min.1 < 0 || max.0 < 0 || max.1 < 0;
    let crossed = (max.0 != 0 && max.0 < min.0) || (max.1 != 0 && max.1 < min.1);
    (negative || crossed).then(|| format!("smallest {min:?}, largest {max:?}"))
}

#[derive(Debug, Default)]
pub(super) struct WmBase {
    live: Arc<AtomicUsize>,
}

impl WmBase {
    pub(super) fn has_surfaces(&self) -> bool {
        self.live.load(Ordering::Relaxed) > 0
    }

    pub(super) fn get_xdg_surface(
        &self,
        wm_base: &XdgWmBase,
        id: smithay::reexports::wayland_server::New<XdgSurface>,
        surface: &WlSurface,
        data_init: &mut DataInit<'_, State>,
    ) {
        self.live.fetch_add(1, Ordering::Relaxed);
        let shared = Arc::new(Shared {
            surface: surface.clone(),
            object: OnceLock::new(),
            wm_base: wm_base.downgrade(),
            live: self.live.clone(),
            role: Mutex::new(RoleObject::None),
        });
        let object = data_init.init(id, Object(shared.clone()));
        let _ = shared.object.set(object.downgrade());
        if get_role(surface).is_some_and(|role| role != TOPLEVEL_ROLE && role != POPUP_ROLE)
            || xdg_of(surface).is_some()
        {
            wm_base.post_error(xdg_wm_base::Error::Role, "the surface has a role");
            return;
        }
        let attached = with_states(surface, |states| {
            matches!(
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer,
                Some(BufferAssignment::NewBuffer(_))
            )
        });
        if attached || crate::scene::is_mapped(surface) {
            object.post_error(
                xdg_surface::Error::UnconfiguredBuffer,
                "the surface has a buffer",
            );
            return;
        }
        let first = with_states(surface, |states| {
            let first = states.data_map.insert_if_missing_threadsafe(Marks::default);
            let marks = states.data_map.get::<Marks>().expect("the xdg marks");
            *marks.0.lock().expect("a surface's xdg marks") = Arc::downgrade(&shared);
            first
        });
        if first {
            add_pre_commit_hook::<State, _>(surface, check_commit);
        }
    }
}

#[derive(Debug)]
pub(super) struct Object(pub(super) Arc<Shared>);

impl Dispatch2<XdgSurface, State> for Object {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &XdgSurface,
        request: xdg_surface::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use xdg_surface::{Error, Request};
        let xdg = &self.0;
        match request {
            Request::GetToplevel { id } => {
                let toplevel = Toplevel::new(xdg.clone());
                let object: XdgToplevel = data_init.init(id, toplevel.clone());
                toplevel.made(&object);
                if !xdg.take_role(TOPLEVEL_ROLE) {
                    return;
                }
                *xdg.role.lock().expect("an xdg_surface's role") =
                    RoleObject::Toplevel(Arc::downgrade(&toplevel.0));
                state.toplevel_made(toplevel);
            }
            Request::GetPopup {
                id,
                parent,
                positioner,
            } => {
                let positioner = positioner_of(&positioner);
                let popup = Popup::new(xdg.clone(), positioner);
                let object: XdgPopup = data_init.init(id, popup.clone());
                popup.made(&object);
                if !positioner.complete() {
                    xdg.refuse(
                        xdg_wm_base::Error::InvalidPositioner,
                        "the positioner has no size or no anchor rectangle",
                    );
                    return;
                }
                let parent = match parent.as_ref().map(parent_of) {
                    Some(Some(parent)) => Some(parent),
                    Some(None) => {
                        xdg.refuse(
                            xdg_wm_base::Error::InvalidPopupParent,
                            "the parent has no role object",
                        );
                        return;
                    }
                    None => None,
                };
                if !xdg.take_role(POPUP_ROLE) {
                    return;
                }
                *xdg.role.lock().expect("an xdg_surface's role") =
                    RoleObject::Popup(Arc::downgrade(&popup.0));
                if let Some(parent) = parent {
                    popup.adopt(&parent);
                }
                state.popup_made(&popup);
            }
            Request::SetWindowGeometry {
                x,
                y,
                width,
                height,
            } => {
                if !xdg.has_role_object() {
                    resource.post_error(Error::NotConstructed, "no role object yet");
                } else if width <= 0 || height <= 0 {
                    resource.post_error(
                        Error::InvalidSize,
                        format!("window geometry {width}x{height}"),
                    );
                } else if xdg.surface.is_alive() {
                    with_states(&xdg.surface, |states| {
                        states.cached_state.get::<Cached>().pending().geometry =
                            Some(Rectangle::new((x, y).into(), (width, height).into()));
                    });
                }
            }
            Request::AckConfigure { serial } => {
                let serial = Serial::from(serial);
                let acked = match (xdg.toplevel(), xdg.popup()) {
                    (Some(toplevel), _) => toplevel.ack(serial),
                    (None, Some(popup)) => popup.ack(serial),
                    (None, None) => {
                        resource.post_error(Error::NotConstructed, "no role object yet");
                        return;
                    }
                };
                if !acked {
                    resource.post_error(
                        Error::InvalidSerial,
                        format!("no configure {}", u32::from(serial)),
                    );
                }
            }
            Request::Destroy if xdg.has_role_object() => {
                resource.post_error(Error::DefunctRoleObject, "destroyed before its role object");
            }
            _ => {}
        }
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, _resource: &XdgSurface) {
        let xdg = &self.0;
        xdg.live.fetch_sub(1, Ordering::Relaxed);
        if xdg.surface.is_alive() {
            with_states(&xdg.surface, |states| {
                if let Some(marks) = states.data_map.get::<Marks>() {
                    let mut marks = marks.0.lock().expect("a surface's xdg marks");
                    if std::ptr::eq(marks.as_ptr(), Arc::as_ptr(xdg)) {
                        *marks = std::sync::Weak::new();
                    }
                }
            });
        }
    }
}

fn positioner_of(positioner: &XdgPositioner) -> super::Positioner {
    positioner
        .data::<Rules>()
        .map(Rules::get)
        .unwrap_or_default()
}

fn parent_of(parent: &XdgSurface) -> Option<WlSurface> {
    let parent = &parent.data::<Object>()?.0;
    parent.has_role_object().then(|| parent.surface.clone())
}

pub(super) fn is_role_object<T>(xdg: &Shared, data: &Arc<T>) -> bool {
    let role = xdg.role.lock().expect("an xdg_surface's role");
    let ptr = Arc::as_ptr(data).cast::<()>();
    match &*role {
        RoleObject::Toplevel(toplevel) => toplevel.as_ptr().cast() == ptr,
        RoleObject::Popup(popup) => popup.as_ptr().cast() == ptr,
        RoleObject::None => false,
    }
}
