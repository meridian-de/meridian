//! An X11 window as the loop knows it: what the manager last heard of it,
//! and its surface once Xwayland gave it one. Kept in the X server's
//! coordinates, and taken to the layout's with the scale X11 apps draw at
//! as it is when asked, so a change of scale leaves nothing stale.

use std::{
    cell::RefCell,
    fmt,
    rc::{Rc, Weak},
};

use smithay::{
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle, Size},
    wayland::compositor::HookId,
};
use x11rb::protocol::xproto::Window as XWindow;

use super::{
    Shared,
    wm::{Asked, Extents, Geometry, Properties, States, WindowType},
};

#[derive(Clone)]
pub struct X11Window(Rc<Inner>);

struct Inner {
    id: XWindow,
    wm: Weak<Shared>,
    mirror: RefCell<Mirror>,
}

struct Mirror {
    override_redirect: bool,
    geometry: Geometry,
    properties: Box<Properties>,
    states: States,
    surface: Option<WlSurface>,
    opaque_hook: Option<HookId>,
    opaque_laid: bool,
    found_pid: Option<i32>,
}

impl PartialEq for X11Window {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for X11Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("X11Window").field(&self.0.id).finish()
    }
}

impl X11Window {
    pub fn new(
        id: XWindow,
        wm: &Rc<Shared>,
        override_redirect: bool,
        geometry: Geometry,
        properties: Box<Properties>,
    ) -> Self {
        Self(Rc::new(Inner {
            id,
            wm: Rc::downgrade(wm),
            mirror: RefCell::new(Mirror {
                override_redirect,
                geometry,
                properties,
                states: States::empty(),
                surface: None,
                opaque_hook: None,
                opaque_laid: false,
                found_pid: None,
            }),
        }))
    }

    pub fn window_id(&self) -> XWindow {
        self.0.id
    }

    fn ask(&self, asked: Asked) {
        if let Some(wm) = self.0.wm.upgrade() {
            wm.ask(asked);
        }
    }

    fn scale(&self) -> f64 {
        self.0.wm.upgrade().map_or(1.0, |wm| wm.scale())
    }

    fn logical(&self, value: i32) -> i32 {
        (f64::from(value) / self.scale()).round() as i32
    }

    fn server(&self, value: i32) -> i32 {
        (f64::from(value) * self.scale()).round() as i32
    }

    fn logical_size(&self, (width, height): (u32, u32)) -> Size<i32, Logical> {
        Size::from((
            self.logical(width.cast_signed()),
            self.logical(height.cast_signed()),
        ))
    }

    pub fn is_override_redirect(&self) -> bool {
        self.0.mirror.borrow().override_redirect
    }

    /// Where it was last placed, in the layout.
    pub fn last_configure(&self) -> Rectangle<i32, Logical> {
        let geometry = self.0.mirror.borrow().geometry;
        Rectangle::new(
            Point::from((self.logical(geometry.x), self.logical(geometry.y))),
            self.logical_size((geometry.width, geometry.height)),
        )
    }

    /// What the shadows its client draws around it take of it.
    pub fn frame_extents(&self) -> smithay::utils::FrameExtents<i32, Logical> {
        let Extents {
            left,
            right,
            top,
            bottom,
        } = self.0.mirror.borrow().properties.frame_extents;
        let logical = |value: u32| self.logical(value.cast_signed()).max(0);
        smithay::utils::FrameExtents::new(
            logical(left),
            logical(right),
            logical(top),
            logical(bottom),
        )
    }

    /// Places it at `place` in the layout; a menu places itself.
    pub fn configure(&self, place: Rectangle<i32, Logical>) {
        if self.is_override_redirect() {
            return;
        }
        let geometry = Geometry {
            x: self.server(place.loc.x),
            y: self.server(place.loc.y),
            width: self.server(place.size.w).max(1).cast_unsigned(),
            height: self.server(place.size.h).max(1).cast_unsigned(),
        };
        self.0.mirror.borrow_mut().geometry = geometry;
        self.ask(Asked::Configure {
            window: self.0.id,
            geometry,
        });
    }

    /// Sets the states within `mask` to those in `states`, telling its
    /// client only when that changes any.
    pub fn set_states(&self, states: States, mask: States) {
        let mut mirror = self.0.mirror.borrow_mut();
        let told = (mirror.states - mask) | (states & mask);
        if told == mirror.states {
            return;
        }
        mirror.states = told;
        drop(mirror);
        self.ask(Asked::States {
            window: self.0.id,
            states,
            mask,
        });
    }

    pub fn map(&self) {
        self.ask(Asked::Map(self.0.id));
    }

    pub fn close(&self) {
        self.ask(Asked::Close(self.0.id));
    }

    pub fn title(&self) -> String {
        self.0.mirror.borrow().properties.title.clone()
    }

    pub fn class(&self) -> String {
        self.0.mirror.borrow().properties.class.clone()
    }

    pub fn is_modal(&self) -> bool {
        self.0.mirror.borrow().states.contains(States::MODAL)
    }

    pub fn is_fullscreen(&self) -> bool {
        self.0.mirror.borrow().states.contains(States::FULLSCREEN)
    }

    pub fn is_maximized(&self) -> bool {
        self.0.mirror.borrow().states.contains(States::MAXIMIZED)
    }

    pub fn min_size(&self) -> Option<Size<i32, Logical>> {
        let size = self.0.mirror.borrow().properties.min_size?;
        Some(self.logical_size(size))
    }

    pub fn max_size(&self) -> Option<Size<i32, Logical>> {
        let size = self.0.mirror.borrow().properties.max_size?;
        Some(self.logical_size(size))
    }

    /// Its client asks for no frame around it.
    pub fn frameless(&self) -> bool {
        self.0.mirror.borrow().properties.frameless
    }

    pub fn transient_for(&self) -> Option<XWindow> {
        self.0.mirror.borrow().properties.transient_for
    }

    pub fn window_type(&self) -> Option<WindowType> {
        self.0.mirror.borrow().properties.window_type
    }

    /// The process its client runs in: as the server knows it, else as
    /// the client says.
    pub fn pid(&self) -> Option<i32> {
        let mirror = self.0.mirror.borrow();
        mirror
            .found_pid
            .or_else(|| i32::try_from(mirror.properties.pid?).ok())
    }

    /// Takes `pid` as its client's process, as the server knows it: false
    /// when it was known already.
    pub fn set_found_pid(&self, pid: i32) -> bool {
        let found = &mut self.0.mirror.borrow_mut().found_pid;
        found.replace(pid) != Some(pid)
    }

    pub fn wl_surface(&self) -> Option<WlSurface> {
        self.0.mirror.borrow().surface.clone()
    }

    pub fn set_override_redirect(&self, override_redirect: bool) {
        self.0.mirror.borrow_mut().override_redirect = override_redirect;
    }

    pub fn set_geometry(&self, geometry: Geometry) {
        self.0.mirror.borrow_mut().geometry = geometry;
    }

    /// Keeps it at `place` in the layout as the scale changes, without
    /// telling its client, who hears of it at the next configure.
    pub fn keep_place(&self, place: Rectangle<i32, Logical>) {
        self.0.mirror.borrow_mut().geometry = Geometry {
            x: self.server(place.loc.x),
            y: self.server(place.loc.y),
            width: self.server(place.size.w).max(1).cast_unsigned(),
            height: self.server(place.size.h).max(1).cast_unsigned(),
        };
    }

    /// Takes in `states` its client set itself before asking to be shown.
    pub fn set_client_states(&self, states: States) {
        self.0.mirror.borrow_mut().states = states;
    }

    /// Takes in `properties`, handing back those it had.
    pub fn set_properties(&self, properties: Box<Properties>) -> Box<Properties> {
        std::mem::replace(&mut self.0.mirror.borrow_mut().properties, properties)
    }

    /// Takes `surface` as the one it is drawn on, or none, handing back
    /// what lays its opaque region on the one before.
    pub fn set_surface(
        &self,
        surface: Option<WlSurface>,
        opaque_hook: Option<HookId>,
    ) -> Option<(WlSurface, HookId)> {
        let mut mirror = self.0.mirror.borrow_mut();
        let before = mirror.surface.take().zip(mirror.opaque_hook.take());
        mirror.surface = surface;
        mirror.opaque_hook = opaque_hook;
        mirror.opaque_laid = false;
        before
    }

    /// The opaque region to lay on its surface at a commit.
    pub fn opaque_region(&self) -> Opaque {
        let mut mirror = self.0.mirror.borrow_mut();
        match &mirror.properties.opaque_region {
            Some(region) => {
                let region = region
                    .iter()
                    .map(|rect| {
                        let loc = Point::from((self.logical(rect.x), self.logical(rect.y)));
                        Rectangle::new(loc, self.logical_size((rect.width, rect.height)))
                    })
                    .collect();
                mirror.opaque_laid = true;
                Opaque::Lay(region)
            }
            None if mirror.opaque_laid => {
                mirror.opaque_laid = false;
                Opaque::Clear
            }
            None => Opaque::Leave,
        }
    }
}

/// What of an X11 window's surface is opaque, as it says.
pub enum Opaque {
    /// Its own region, in the layout.
    Lay(Vec<Rectangle<i32, Logical>>),
    /// None any more, where it said one before.
    Clear,
    /// It says nothing, which leaves what the surface has.
    Leave,
}
