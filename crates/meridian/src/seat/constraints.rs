//! pointer-constraints: a surface asking to hold the pointer, locked where
//! it is or kept within it, as games do. Whether and when it holds it is
//! the shell's to decide, in `held_pointer`.

use std::sync::Mutex;

use smithay::{
    reexports::{
        wayland_protocols::wp::pointer_constraints::zv1::server::{
            zwp_confined_pointer_v1::{self, ZwpConfinedPointerV1},
            zwp_locked_pointer_v1::{self, ZwpLockedPointerV1},
            zwp_pointer_constraints_v1::{self, Lifetime, ZwpPointerConstraintsV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, WEnum,
            backend::ClientId,
            protocol::{wl_region::WlRegion, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Point},
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{RegionAttributes, get_region_attributes},
    },
};

use crate::state::State;

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpPointerConstraintsV1, _>(VERSION, ManagerGlobal);
}

#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    Locked(ZwpLockedPointerV1),
    Confined(ZwpConfinedPointerV1),
}

impl Object {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Locked(_) => "locked",
            Self::Confined(_) => "confined",
        }
    }
}

/// A surface's hold on the pointer, as it asked for it.
#[derive(Debug)]
pub struct Constraint {
    pub object: Object,
    pub surface: WlSurface,
    /// Where on the surface the pointer is held; on all of it when none.
    pub region: Option<RegionAttributes>,
    active: bool,
    oneshot: bool,
    spent: bool,
}

impl Constraint {
    pub fn is_active(&self) -> bool {
        self.active
    }

    fn usable(&self) -> bool {
        !self.spent && self.surface.is_alive()
    }
}

#[derive(Debug, Default)]
struct Pending {
    region: RegionChange,
    hint: Option<Point<f64, Logical>>,
}

#[derive(Debug, Default)]
enum RegionChange {
    #[default]
    Kept,
    To(Option<RegionAttributes>),
}

#[derive(Debug, Default)]
struct ConstraintData(Mutex<Pending>);

impl State {
    pub(crate) fn constraint_of(&self, surface: &WlSurface) -> Option<&Constraint> {
        self.seat
            .constraints
            .iter()
            .find(|constraint| constraint.surface == *surface && constraint.usable())
    }

    pub(crate) fn activate_constraint(&mut self, surface: &WlSurface) {
        let Some(constraint) = self
            .seat
            .constraints
            .iter_mut()
            .find(|constraint| constraint.surface == *surface && constraint.usable())
            .filter(|constraint| !constraint.active)
        else {
            return;
        };
        constraint.active = true;
        match &constraint.object {
            Object::Locked(locked) => locked.locked(),
            Object::Confined(confined) => confined.confined(),
        }
    }

    pub(crate) fn deactivate_constraint(&mut self, surface: &WlSurface) {
        let Some(constraint) = self
            .seat
            .constraints
            .iter_mut()
            .find(|constraint| constraint.surface == *surface && constraint.active)
        else {
            return;
        };
        constraint.active = false;
        constraint.spent = constraint.oneshot;
        match &constraint.object {
            Object::Locked(locked) => locked.unlocked(),
            Object::Confined(confined) => confined.unconfined(),
        }
    }

    pub(crate) fn constraints_committed(&mut self, surface: &WlSurface) {
        let mut hinted = None;
        for constraint in self
            .seat
            .constraints
            .iter_mut()
            .filter(|constraint| constraint.surface == *surface)
        {
            let pending = match &constraint.object {
                Object::Locked(locked) => pending_of(locked),
                Object::Confined(confined) => pending_of(confined),
            };
            let pending = std::mem::take(&mut *pending.0.lock().expect("a constraint's state"));
            if let RegionChange::To(region) = pending.region {
                constraint.region = region;
            }
            if let Some(hint) = pending.hint {
                hinted = Some(hint);
            }
        }
        if let Some(hint) = hinted {
            self.cursor_position_hinted(surface, hint);
        }
    }

    fn add_constraint(
        &mut self,
        manager: &ZwpPointerConstraintsV1,
        object: Object,
        surface: &WlSurface,
        region: Option<&WlRegion>,
        lifetime: WEnum<Lifetime>,
    ) {
        if self.constraint_of(surface).is_some() {
            manager.post_error(
                zwp_pointer_constraints_v1::Error::AlreadyConstrained,
                "the surface holds the pointer already",
            );
            return;
        }
        // A spent one of the surface's goes, for the new one to be found.
        self.seat
            .constraints
            .retain(|constraint| constraint.surface != *surface);
        self.seat.constraints.push(Constraint {
            object,
            region: region.map(get_region_attributes),
            surface: surface.clone(),
            active: false,
            oneshot: lifetime != WEnum::Value(Lifetime::Persistent),
            spent: false,
        });
        self.constraint_added(surface);
    }

    fn remove_constraint(&mut self, object: &Object) {
        let Some(at) = self
            .seat
            .constraints
            .iter()
            .position(|constraint| constraint.object == *object)
        else {
            return;
        };
        let constraint = self.seat.constraints.remove(at);
        self.constraint_removed(&constraint);
    }
}

fn pending_of(object: &impl Resource) -> &ConstraintData {
    object
        .data::<ConstraintData>()
        .expect("a constraint has its state")
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ZwpPointerConstraintsV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpPointerConstraintsV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<ZwpPointerConstraintsV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwpPointerConstraintsV1,
        request: zwp_pointer_constraints_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            zwp_pointer_constraints_v1::Request::LockPointer {
                id,
                surface,
                region,
                lifetime,
                ..
            } => {
                let locked = data_init.init(id, ConstraintData::default());
                state.add_constraint(
                    resource,
                    Object::Locked(locked),
                    &surface,
                    region.as_ref(),
                    lifetime,
                );
            }
            zwp_pointer_constraints_v1::Request::ConfinePointer {
                id,
                surface,
                region,
                lifetime,
                ..
            } => {
                let confined = data_init.init(id, ConstraintData::default());
                state.add_constraint(
                    resource,
                    Object::Confined(confined),
                    &surface,
                    region.as_ref(),
                    lifetime,
                );
            }
            _ => {}
        }
    }
}

impl Dispatch2<ZwpLockedPointerV1, State> for ConstraintData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpLockedPointerV1,
        request: zwp_locked_pointer_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let mut pending = self.0.lock().expect("a constraint's state");
        match request {
            zwp_locked_pointer_v1::Request::SetCursorPositionHint {
                surface_x,
                surface_y,
            } => pending.hint = Some((surface_x, surface_y).into()),
            zwp_locked_pointer_v1::Request::SetRegion { region } => {
                pending.region = RegionChange::To(region.as_ref().map(get_region_attributes));
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpLockedPointerV1) {
        state.remove_constraint(&Object::Locked(resource.clone()));
    }
}

impl Dispatch2<ZwpConfinedPointerV1, State> for ConstraintData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpConfinedPointerV1,
        request: zwp_confined_pointer_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let zwp_confined_pointer_v1::Request::SetRegion { region } = request {
            self.0.lock().expect("a constraint's state").region =
                RegionChange::To(region.as_ref().map(get_region_attributes));
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpConfinedPointerV1) {
        state.remove_constraint(&Object::Confined(resource.clone()));
    }
}
