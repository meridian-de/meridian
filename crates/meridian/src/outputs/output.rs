//! A display as the layout and clients know it: its name, modes, place,
//! turn and scale, the `wl_output` and `xdg_output` objects clients made of
//! it, and the surfaces showing on it.

use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::{Arc, Mutex, MutexGuard, Weak},
};

use meridian_kms::drm::control::{Mode as DrmMode, ModeFlags, connector::SubPixel};
use smithay::{
    reexports::{
        wayland_protocols::xdg::xdg_output::zv1::server::zxdg_output_v1::ZxdgOutputV1,
        wayland_server::{
            Client, Resource, Weak as WlWeak,
            backend::{GlobalId, ObjectId},
            protocol::{wl_output::WlOutput, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Physical, Point, Raw, Rectangle, Size, Transform, user_data::UserDataMap},
};

use super::{wl_output, xdg_output};
use crate::state::ClientState;

/// A size in pixels and a refresh rate in millihertz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    pub size: Size<i32, Physical>,
    pub refresh: i32,
}

impl From<DrmMode> for Mode {
    fn from(mode: DrmMode) -> Self {
        let (htotal, vtotal) = (u64::from(mode.hsync().2), u64::from(mode.vsync().2));
        let lines = htotal * vtotal;
        let mut refresh = (u64::from(mode.clock()) * 1_000_000 + lines / 2)
            .checked_div(lines)
            .unwrap_or(0);
        let flags = mode.flags();
        if flags.contains(ModeFlags::INTERLACE) {
            refresh *= 2;
        }
        if flags.contains(ModeFlags::DBLSCAN) {
            refresh /= 2;
        }
        if mode.vscan() > 1 {
            refresh /= u64::from(mode.vscan());
        }
        let (width, height) = mode.size();
        Self {
            size: (i32::from(width), i32::from(height)).into(),
            refresh: i32::try_from(refresh).unwrap_or(i32::MAX),
        }
    }
}

/// How a display's pixels are made of red, green and blue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subpixel {
    Unknown,
    None,
    HorizontalRgb,
    HorizontalBgr,
    VerticalRgb,
    VerticalBgr,
}

impl From<SubPixel> for Subpixel {
    fn from(subpixel: SubPixel) -> Self {
        match subpixel {
            SubPixel::None => Self::None,
            SubPixel::HorizontalRgb => Self::HorizontalRgb,
            SubPixel::HorizontalBgr => Self::HorizontalBgr,
            SubPixel::VerticalRgb => Self::VerticalRgb,
            SubPixel::VerticalBgr => Self::VerticalBgr,
            _ => Self::Unknown,
        }
    }
}

/// What a display is, which does not change.
#[derive(Debug, Clone)]
pub struct PhysicalProperties {
    /// In millimetres, 0 where it means nothing.
    pub size: Size<i32, Raw>,
    pub subpixel: Subpixel,
    pub make: String,
    pub model: String,
    pub serial_number: String,
}

/// A display, from its connector showing up until it goes.
#[derive(Debug, Clone)]
pub struct Output(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    inner: Mutex<Inner>,
    user_data: UserDataMap,
}

#[derive(Debug)]
pub(super) struct Inner {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) physical: PhysicalProperties,
    modes: Vec<Mode>,
    pub(super) current_mode: Option<Mode>,
    pub(super) preferred_mode: Option<Mode>,
    pub(super) transform: Transform,
    pub(super) scale: f64,
    pub(super) location: Point<i32, Logical>,
    pub(super) global: Option<(GlobalId, u64)>,
    pub(super) globals_given: u64,
    pub(super) wl_outputs: Vec<WlWeak<WlOutput>>,
    pub(super) xdg_outputs: Vec<WlWeak<ZxdgOutputV1>>,
    pub(super) entered: HashMap<ObjectId, WlWeak<WlSurface>>,
}

impl Inner {
    pub(super) fn logical_size(&self) -> Size<i32, Logical> {
        self.logical_for(1.0).size
    }

    pub(super) fn logical_for(&self, client_scale: f64) -> Rectangle<i32, Logical> {
        let location = self.location.to_f64().upscale(client_scale).to_i32_round();
        let size = self
            .current_mode
            .map(|mode| {
                self.transform
                    .transform_size(mode.size)
                    .to_f64()
                    .to_logical(self.scale)
                    .upscale(client_scale)
                    .to_i32_round()
            })
            .unwrap_or_default();
        Rectangle::new(location, size)
    }

    pub(super) fn integer_scale(&self) -> i32 {
        // Scales are kept between 0.25 and 10.
        self.scale.ceil() as i32
    }

    fn wl_outputs_of(&self, client: Option<&Client>) -> impl Iterator<Item = WlOutput> + '_ {
        let client = client.map(Client::id);
        self.wl_outputs
            .iter()
            .filter_map(|output| output.upgrade().ok())
            .filter(move |output| output.client().map(|owner| owner.id()) == client)
    }
}

impl Output {
    pub fn new(name: String, physical: PhysicalProperties) -> Self {
        let description = format!("{} - {} - {name}", physical.make, physical.model);
        Self(Arc::new(Shared {
            inner: Mutex::new(Inner {
                name,
                description,
                physical,
                modes: Vec::new(),
                current_mode: None,
                preferred_mode: None,
                transform: Transform::Normal,
                scale: 1.0,
                location: Point::default(),
                global: None,
                globals_given: 0,
                wl_outputs: Vec::new(),
                xdg_outputs: Vec::new(),
                entered: HashMap::new(),
            }),
            user_data: UserDataMap::default(),
        }))
    }

    pub(super) fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.inner.lock().expect("an output's state")
    }

    /// The display a `wl_output` object is of, while it lives.
    pub fn from_resource(output: &WlOutput) -> Option<Self> {
        wl_output::output_of(output)
    }

    pub fn name(&self) -> String {
        self.inner().name.clone()
    }

    pub fn physical_properties(&self) -> PhysicalProperties {
        self.inner().physical.clone()
    }

    /// The modes it can show.
    pub fn modes(&self) -> Vec<Mode> {
        self.inner().modes.clone()
    }

    pub fn add_mode(&self, mode: Mode) {
        let mut inner = self.inner();
        if !inner.modes.contains(&mode) {
            inner.modes.push(mode);
        }
    }

    pub fn set_preferred(&self, mode: Mode) {
        self.add_mode(mode);
        self.inner().preferred_mode = Some(mode);
    }

    pub fn preferred_mode(&self) -> Option<Mode> {
        self.inner().preferred_mode
    }

    pub fn current_mode(&self) -> Option<Mode> {
        self.inner().current_mode
    }

    pub fn current_transform(&self) -> Transform {
        self.inner().transform
    }

    pub fn current_scale(&self) -> f64 {
        self.inner().scale
    }

    /// The scale for clients that only know whole ones: the next up.
    pub fn integer_scale(&self) -> i32 {
        self.inner().integer_scale()
    }

    pub fn current_location(&self) -> Point<i32, Logical> {
        self.inner().location
    }

    /// Its size in the layout: its mode, turned and scaled.
    pub fn logical_size(&self) -> Size<i32, Logical> {
        self.inner().logical_size()
    }

    /// Changes what is given, telling clients what that changed.
    pub fn change_current_state(
        &self,
        mode: Option<Mode>,
        transform: Option<Transform>,
        scale: Option<f64>,
        location: Option<Point<i32, Logical>>,
    ) {
        let mut inner = self.inner();
        let before = wl_output::Told::of(&inner);
        if let Some(mode) = mode {
            if !inner.modes.contains(&mode) {
                inner.modes.push(mode);
            }
            inner.current_mode = Some(mode);
        }
        if let Some(transform) = transform {
            inner.transform = transform;
        }
        if let Some(scale) = scale {
            inner.scale = scale;
        }
        if let Some(location) = location {
            inner.location = location;
        }
        let told_xdg = xdg_output::tell_changes(&inner);
        wl_output::tell_changes(&inner, &before, &told_xdg);
    }

    /// The `wl_output` objects `client` made of it.
    pub fn client_outputs(&self, client: &Client) -> Vec<WlOutput> {
        self.inner().wl_outputs_of(Some(client)).collect()
    }

    /// Tells a surface it shows on this display, unless it was told so.
    pub fn enter(&self, surface: &WlSurface) {
        let mut inner = self.inner();
        if inner.entered.contains_key(&surface.id()) {
            return;
        }
        inner.entered.retain(|_, entered| entered.is_alive());
        inner.entered.insert(surface.id(), surface.downgrade());
        for output in inner.wl_outputs_of(surface.client().as_ref()) {
            surface.enter(&output);
        }
    }

    /// Tells a surface it left this display, if it was told it showed on
    /// it.
    pub fn leave(&self, surface: &WlSurface) {
        let mut inner = self.inner();
        if inner.entered.remove(&surface.id()).is_none() {
            return;
        }
        for output in inner.wl_outputs_of(surface.client().as_ref()) {
            surface.leave(&output);
        }
    }

    pub(super) fn leave_all(&self) {
        let mut inner = self.inner();
        let entered = std::mem::take(&mut inner.entered);
        for surface in entered
            .values()
            .filter_map(|surface| surface.upgrade().ok())
        {
            for output in inner.wl_outputs_of(surface.client().as_ref()) {
                surface.leave(&output);
            }
        }
    }

    /// What Meridian keeps of it elsewhere: its layer surfaces, wallpaper and
    /// the room the on-screen keyboard takes on it.
    pub fn user_data(&self) -> &UserDataMap {
        &self.0.user_data
    }

    pub fn downgrade(&self) -> WeakOutput {
        WeakOutput(Arc::downgrade(&self.0))
    }
}

pub(super) fn client_scale(resource: &impl Resource) -> f64 {
    resource
        .client()
        .and_then(|client| {
            client
                .get_data::<ClientState>()
                .map(|data| data.compositor_state.client_scale())
        })
        .unwrap_or(1.0)
}

impl PartialEq for Output {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Output {}

impl Hash for Output {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

/// A display kept without keeping it from going.
#[derive(Debug, Clone, Default)]
pub struct WeakOutput(Weak<Shared>);

impl WeakOutput {
    pub fn upgrade(&self) -> Option<Output> {
        self.0.upgrade().map(Output)
    }
}

impl PartialEq for WeakOutput {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for WeakOutput {}

impl PartialEq<Output> for WeakOutput {
    fn eq(&self, other: &Output) -> bool {
        std::ptr::eq(self.0.as_ptr(), Arc::as_ptr(&other.0))
    }
}
