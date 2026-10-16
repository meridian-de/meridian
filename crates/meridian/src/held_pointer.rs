//! Windows that hold the pointer, as games do: locked where it is, the
//! window told only how it moves, or kept within the window or a part of
//! it. Only the window in use holds it, from when the pointer is where it
//! asked, until it is used no more. A surface the pointer is over can also
//! move it to another point of itself.

use smithay::{
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Serial},
    wayland::compositor::{RegionAttributes, get_parent},
};

use crate::{
    render::SurfaceHit,
    seat::{
        constraints::{Constraint, Object},
        events::InputTime,
    },
    state::State,
};

/// How the window under the pointer holds it.
pub enum Hold {
    Locked,
    /// Within its surface and, when it gave one, this region of it.
    Confined(Option<RegionAttributes>),
}

impl State {
    pub(crate) fn hold(&self, hit: &SurfaceHit) -> Option<Hold> {
        let (surface, origin) = hit;
        let at = (self.shell.pointer - *origin).to_i32_round();
        let constraint = self
            .constraint_of(surface)
            .filter(|constraint| constraint.is_active())?;
        if !constraint
            .region
            .as_ref()
            .is_none_or(|region| region.contains(at))
        {
            return None;
        }
        Some(match constraint.object {
            Object::Locked(_) => Hold::Locked,
            Object::Confined(_) => Hold::Confined(constraint.region.clone()),
        })
    }

    pub(crate) fn confined(
        &self,
        delta: Point<f64, Logical>,
        hit: &SurfaceHit,
        region: Option<&RegionAttributes>,
    ) -> Point<f64, Logical> {
        let (surface, origin) = hit;
        let from = self.shell.pointer;
        let inside = |to: Point<f64, Logical>| {
            region.is_none_or(|region| region.contains((to - *origin).to_i32_round()))
                && self
                    .surface_under(to)
                    .is_some_and(|(under, _)| under == *surface)
        };
        Point::from((
            if inside(from + Point::from((delta.x, 0.0))) {
                delta.x
            } else {
                0.0
            },
            if inside(from + Point::from((0.0, delta.y))) {
                delta.y
            } else {
                0.0
            },
        ))
    }

    pub(crate) fn take_hold(&mut self) {
        let Some((surface, origin)) = self.surface_under(self.shell.pointer) else {
            return;
        };
        if !self.in_use(&surface) {
            return;
        }
        let at = (self.shell.pointer - origin).to_i32_round();
        let Some(kind) = self
            .constraint_of(&surface)
            .filter(|constraint| {
                !constraint.is_active()
                    && constraint
                        .region
                        .as_ref()
                        .is_none_or(|region| region.contains(at))
            })
            .map(|constraint| constraint.object.kind())
        else {
            return;
        };
        self.activate_constraint(&surface);
        self.backend
            .log_event("input", format_args!("constraint on={kind}"));
    }

    pub(crate) fn release_hold(&mut self) {
        let Some(surface) = self.seat.pointer.current_focus().cloned() else {
            return;
        };
        if self.in_use(&surface) {
            return;
        }
        let Some(object) = self
            .constraint_of(&surface)
            .filter(|constraint| constraint.is_active())
            .map(|constraint| constraint.object.clone())
        else {
            return;
        };
        self.deactivate_constraint(&surface);
        self.backend
            .log_event("input", format_args!("constraint off={}", object.kind()));
        if matches!(object, Object::Locked(_)) {
            self.unlock_at_hint(&surface);
        }
    }

    fn in_use(&self, surface: &WlSurface) -> bool {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        self.focused()
            .and_then(|id| self.shell.window(id))
            .is_some_and(|window| *window.wl_surface() == root)
    }

    fn on_window(
        &self,
        surface: &WlSurface,
        at: Point<f64, Logical>,
    ) -> Option<Point<f64, Logical>> {
        let window = self.shell.window_by_surface(surface)?;
        let geometry = window.geometry();
        Some((window.content_origin() - geometry.loc).to_f64() + at)
    }
}

impl State {
    /// Xwayland asks for a game whether or not the pointer came over it
    /// since the window opened under it: told it has first, as a held
    /// pointer stays put and how it moves goes to the surface it is over.
    pub(crate) fn constraint_added(&mut self, surface: &WlSurface) {
        let kind = self
            .constraint_of(surface)
            .map_or("-", |constraint| constraint.object.kind());
        self.backend
            .log_event("input", format_args!("constraint new={kind}"));
        self.repoint(InputTime::now());
    }

    pub(crate) fn cursor_position_hinted(&mut self, surface: &WlSurface, at: Point<f64, Logical>) {
        self.shell.pointer_hint = self.on_window(surface, at).map(|at| (surface.clone(), at));
        self.backend.log_event(
            "input",
            format_args!("constraint hint x={:.1} y={:.1}", at.x, at.y),
        );
    }

    pub(crate) fn constraint_removed(&mut self, constraint: &Constraint) {
        self.backend.log_event(
            "input",
            format_args!(
                "constraint removed={} active={}",
                constraint.object.kind(),
                constraint.is_active()
            ),
        );
        if constraint.is_active() && matches!(constraint.object, Object::Locked(_)) {
            self.unlock_at_hint(&constraint.surface);
        }
        self.shell
            .pointer_hint
            .take_if(|(hinted, _)| *hinted == constraint.surface);
    }

    pub(crate) fn constraint_left(&mut self, surface: &WlSurface) {
        let Some(kind) = self
            .constraint_of(surface)
            .filter(|constraint| constraint.is_active())
            .map(|constraint| constraint.object.kind())
        else {
            return;
        };
        self.deactivate_constraint(surface);
        self.shell
            .pointer_hint
            .take_if(|(hinted, _)| hinted == surface);
        self.backend
            .log_event("input", format_args!("constraint left={kind}"));
    }

    fn unlock_at_hint(&mut self, surface: &WlSurface) {
        if let Some((_, at)) = self
            .shell
            .pointer_hint
            .take_if(|(hinted, _)| hinted == surface)
        {
            self.shell.pointer = at;
            self.repoint(InputTime::now());
        }
    }

    pub(crate) fn warp_pointer(
        &mut self,
        surface: &WlSurface,
        at: Point<f64, Logical>,
        serial: Serial,
    ) {
        let refused = |state: &mut Self, why: &str| {
            state.backend.log_event(
                "input",
                format_args!("warp x={:.1} y={:.1} refused={why}", at.x, at.y),
            );
        };
        if self.seat.pointer.last_enter() != Some(serial) {
            refused(self, "serial");
            return;
        }
        let Some((under, origin)) = self.surface_under(self.shell.pointer) else {
            refused(self, "nothing-under");
            return;
        };
        let to = origin + at;
        let stays = self
            .surface_under(to)
            .is_some_and(|(there, _)| there == *surface);
        if under != *surface || !stays {
            refused(self, "elsewhere");
            return;
        }
        self.backend
            .log_event("input", format_args!("warp x={:.1} y={:.1}", at.x, at.y));
        self.shell.pointer = to;
        self.repoint(InputTime::now());
        self.queue_frame();
    }
}
