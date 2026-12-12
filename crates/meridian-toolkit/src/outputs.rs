//! The displays Meridian has, by name and logical size, as they come, go
//! and change.

use std::sync::{Mutex, PoisonError};

use meridian_canvas::Transform;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    protocol::{
        wl_output::{self, WlOutput},
        wl_registry::WlRegistry,
    },
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

use crate::display::Heard;

pub(crate) const VERSIONS: std::ops::RangeInclusive<u32> = 4..=4;

/// A display, where it is among the others and as wide and tall as
/// surfaces on it are laid out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Output {
    /// Its connector's, as `eDP-1`.
    pub name: String,
    /// What it is, as the display tells, or nothing.
    pub description: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// Orthogonal transform reported by `wl_output::Event::Geometry`.
    pub transform: Transform,
    /// Current physical mode `(width, height)` in pixels, once reported.
    pub mode: Option<(i32, i32)>,
}

impl Output {
    #[must_use]
    pub fn new(name: impl Into<String>, width: i32, height: i32) -> Self {
        Self {
            name: name.into(),
            width,
            height,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    #[must_use]
    pub fn x(mut self, x: i32) -> Self {
        self.x = x;
        self
    }

    #[must_use]
    pub fn y(mut self, y: i32) -> Self {
        self.y = y;
        self
    }

    #[must_use]
    pub fn width(mut self, width: i32) -> Self {
        self.width = width;
        self
    }

    #[must_use]
    pub fn height(mut self, height: i32) -> Self {
        self.height = height;
        self
    }

    #[must_use]
    pub fn transform(mut self, transform: Transform) -> Self {
        self.transform = transform;
        self
    }

    #[must_use]
    pub fn mode(mut self, width: i32, height: i32) -> Self {
        self.mode = Some((width, height));
        self
    }
}

/// What an output was told last, and what of it is in effect since the
/// last done: its name comes once, and its logical size after its first
/// done.
#[derive(Debug, Default)]
pub(crate) struct Told {
    name: Option<String>,
    description: String,
    position: (i32, i32),
    size: Option<(i32, i32)>,
    transform: Transform,
    mode: Option<(i32, i32)>,
    pub(crate) scale: i32,
    pub(crate) current: Option<Output>,
}

pub(crate) struct Bound {
    global: u32,
    pub(crate) output: WlOutput,
    logical: Option<ZxdgOutputV1>,
}

impl Bound {
    pub(crate) fn told(&self) -> std::sync::MutexGuard<'_, Told> {
        self.output
            .data::<Mutex<Told>>()
            .expect("an output's data")
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        if let Some(logical) = &self.logical {
            logical.destroy();
        }
        self.output.release();
    }
}

#[derive(Default)]
pub(crate) struct Outputs {
    pub(crate) manager: Option<ZxdgOutputManagerV1>,
    pub(crate) bound: Vec<Bound>,
}

impl Outputs {
    pub(crate) fn bind(
        &mut self,
        registry: &WlRegistry,
        global: u32,
        version: u32,
        handle: &QueueHandle<Heard>,
    ) {
        if version < *VERSIONS.start() {
            return;
        }
        let output: WlOutput = registry.bind(
            global,
            version.min(*VERSIONS.end()),
            handle,
            Mutex::<Told>::default(),
        );
        let logical = self
            .manager
            .as_ref()
            .map(|manager| manager.get_xdg_output(&output, handle, output.clone()));
        self.bound.push(Bound {
            global,
            output,
            logical,
        });
    }

    pub(crate) fn remove(&mut self, global: u32) -> bool {
        let before = self.bound.len();
        self.bound.retain(|bound| bound.global != global);
        self.bound.len() != before
    }

    pub(crate) fn listed(&self) -> Vec<Output> {
        self.bound
            .iter()
            .filter_map(|bound| bound.told().current.clone())
            .collect()
    }

    pub(crate) fn name_of(&self, output: &WlOutput) -> Option<String> {
        self.output_of(output).map(|told| told.name)
    }

    pub(crate) fn output_of(&self, output: &WlOutput) -> Option<Output> {
        self.bound
            .iter()
            .find(|bound| bound.output == *output)
            .and_then(|bound| bound.told().current.clone())
    }

    pub(crate) fn named(&self, name: &str) -> Option<WlOutput> {
        self.bound
            .iter()
            .find(|bound| {
                bound
                    .told()
                    .current
                    .as_ref()
                    .is_some_and(|output| output.name == name)
            })
            .map(|bound| bound.output.clone())
    }
}

pub(crate) fn output_scale(output: &WlOutput) -> Option<i32> {
    let told = output.data::<Mutex<Told>>()?;
    Some(told.lock().unwrap_or_else(PoisonError::into_inner).scale)
}

impl Dispatch<WlOutput, Mutex<Told>> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        told: &Mutex<Told>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            wl_output::Event::Name { name } => told.name = Some(name),
            wl_output::Event::Description { description } => told.description = description,
            wl_output::Event::Scale { factor } => told.scale = factor,
            wl_output::Event::Geometry {
                transform: WEnum::Value(transform),
                ..
            } => told.transform = transform_from_wl(transform),
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => {
                told.mode = Some((width, height));
            }
            wl_output::Event::Done => {
                let (Some(name), Some((width, height))) = (told.name.clone(), told.size) else {
                    return;
                };
                let (x, y) = told.position;
                let now = Some(Output {
                    name,
                    description: told.description.clone(),
                    x,
                    y,
                    width,
                    height,
                    transform: told.transform,
                    mode: told.mode,
                });
                if told.current != now {
                    told.current = now;
                    heard.outputs_changed = true;
                    heard.changed = true;
                }
            }
            _ => {}
        }
    }
}

fn transform_from_wl(transform: wl_output::Transform) -> Transform {
    match transform {
        wl_output::Transform::_90 => Transform::_90,
        wl_output::Transform::_180 => Transform::_180,
        wl_output::Transform::_270 => Transform::_270,
        wl_output::Transform::Flipped => Transform::Flipped,
        wl_output::Transform::Flipped90 => Transform::Flipped90,
        wl_output::Transform::Flipped180 => Transform::Flipped180,
        wl_output::Transform::Flipped270 => Transform::Flipped270,
        _ => Transform::Normal,
    }
}

impl Dispatch<ZxdgOutputV1, WlOutput> for Heard {
    fn event(
        _: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        output: &WlOutput,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(told) = output.data::<Mutex<Told>>() else {
            return;
        };
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => told.position = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                told.size = Some((width, height));
            }
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(Heard: ignore ZxdgOutputManagerV1);
