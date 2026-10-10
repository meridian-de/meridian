//! Windows that hold the pointer, as games do: locked where it is, the
//! window told only how it moves, or kept within the window or a part of
//! it. Only the window in use holds it, from when the pointer is where it
//! asked, until it is used no more. A surface the pointer is over can also
//! move it to another point of itself.

use smithay::{
    backend::input::InputTime,
    input::pointer::PointerHandle,
    reexports::wayland_server::protocol::{wl_pointer::WlPointer, wl_surface::WlSurface},
    utils::{Logical, Point, Serial},
    wayland::{
        compositor::{RegionAttributes, get_parent},
        pointer_constraints::{
            ConstraintRemove, PointerConstraint, PointerConstraintsHandler, with_pointer_constraint,
        },
        pointer_warp::PointerWarpHandler,
    },
};

use crate::{render::SurfaceHit, state::State};

/// How the window under the pointer holds it.
pub enum Hold {
    Locked,
    /// Within its surface and, when it gave one, this region of it.
    Confined(Option<RegionAttributes>),
}

impl State {
    pub(crate) fn hold(&self, pointer: &PointerHandle<Self>, hit: &SurfaceHit) -> Option<Hold> {
        let (surface, origin) = hit;
        let at = (self.shell.pointer - *origin).to_i32_round();
        with_pointer_constraint(surface, pointer, |constraint| {
            let constraint = constraint.filter(|constraint| constraint.is_active())?;
            if !constraint.region().is_none_or(|region| region.contains(at)) {
                return None;
            }
            Some(match &*constraint {
                PointerConstraint::Locked(_) => Hold::Locked,
                PointerConstraint::Confined(confined) => Hold::Confined(confined.region().cloned()),
            })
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
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        let Some((surface, origin)) = self.surface_under(self.shell.pointer) else {
            return;
        };
        if !self.in_use(&surface) {
            return;
        }
        let at = (self.shell.pointer - origin).to_i32_round();
        let taken = with_pointer_constraint(&surface, &pointer, |constraint| {
            let constraint = constraint.filter(|constraint| {
                !constraint.is_active()
                    && constraint.region().is_none_or(|region| region.contains(at))
            })?;
            constraint.activate();
            Some(constraint_kind(&constraint))
        });
        if let Some(kind) = taken {
            self.backend
                .log_event("input", format_args!("constraint on={kind}"));
        }
    }

    pub(crate) fn release_hold(&mut self) {
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        let Some(surface) = pointer.current_focus() else {
            return;
        };
        if self.in_use(&surface) {
            return;
        }
        let released = with_pointer_constraint(&surface, &pointer, |constraint| {
            let constraint = constraint.filter(|constraint| constraint.is_active())?;
            let kind = constraint_kind(&constraint);
            constraint.deactivate();
            Some(kind)
        });
        if let Some(kind) = released {
            self.backend
                .log_event("input", format_args!("constraint off={kind}"));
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
        let geometry = window.surface.geometry();
        Some((window.content_origin() - geometry.loc).to_f64() + at)
    }
}

fn constraint_kind(constraint: &PointerConstraint) -> &'static str {
    match constraint {
        PointerConstraint::Locked(_) => "locked",
        PointerConstraint::Confined(_) => "confined",
    }
}

impl PointerConstraintsHandler for State {
    /// Xwayland asks for a game whether or not the pointer came over it
    /// since the window opened under it: told it has first, as a held
    /// pointer stays put and how it moves goes to the surface it is over.
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        let kind = with_pointer_constraint(surface, pointer, |constraint| {
            constraint.map(|constraint| constraint_kind(&constraint))
        });
        self.backend.log_event(
            "input",
            format_args!("constraint new={}", kind.unwrap_or("-")),
        );
        self.repoint(InputTime::now());
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        self.shell.pointer_hint = self
            .on_window(surface, location)
            .map(|at| (surface.clone(), at));
        self.backend.log_event(
            "input",
            format_args!("constraint hint x={:.1} y={:.1}", location.x, location.y),
        );
    }

    fn remove_constraint(
        &mut self,
        surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        removed: ConstraintRemove,
    ) {
        self.backend
            .log_event("input", format_args!("constraint removed={removed:?}"));
        let Some((hinted, at)) = self.shell.pointer_hint.take() else {
            return;
        };
        if let ConstraintRemove::Destroyed(PointerConstraint::Locked(_)) = removed
            && hinted == *surface
        {
            self.shell.pointer = at;
        }
    }
}

impl PointerWarpHandler for State {
    fn warp_pointer(
        &mut self,
        surface: WlSurface,
        _pointer: WlPointer,
        at: Point<f64, Logical>,
        serial: Serial,
    ) {
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        let refused = |state: &mut Self, why: &str| {
            state.backend.log_event(
                "input",
                format_args!("warp x={:.1} y={:.1} refused={why}", at.x, at.y),
            );
        };
        if pointer.last_enter() != Some(serial) {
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
            .is_some_and(|(there, _)| there == surface);
        if under != surface || !stays {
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
