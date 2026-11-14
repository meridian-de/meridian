//! The displays Meridian has, by name and logical size, as they come, go
//! and change.

use std::sync::{Mutex, PoisonError};

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{
        wl_output::{self, WlOutput},
        wl_registry::WlRegistry,
    },
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

use crate::{
    display::Heard,
    protocol::layout::meridian_layout_v1::{self, MeridianLayoutV1},
};

pub(crate) const VERSIONS: std::ops::RangeInclusive<u32> = 4..=4;

/// A display, where it is among the others and as wide and tall as
/// surfaces on it are laid out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Its connector's, as `eDP-1`.
    pub name: String,
    /// What it is, as the display tells, or nothing.
    pub description: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// Laid out as a phone's, as Meridian tells.
    pub mobile: bool,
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
    pub(crate) layout: Option<MeridianLayoutV1>,
    mobile: String,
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
            .map(|output| Output {
                mobile: output.name == self.mobile,
                ..output
            })
            .collect()
    }

    pub(crate) fn name_of(&self, output: &WlOutput) -> Option<String> {
        self.bound
            .iter()
            .find(|bound| bound.output == *output)
            .and_then(|bound| bound.told().current.as_ref().map(|told| told.name.clone()))
    }

    pub(crate) fn mobile(&self, output: &WlOutput) -> bool {
        !self.mobile.is_empty()
            && self.bound.iter().any(|bound| {
                bound.output == *output
                    && bound
                        .told()
                        .current
                        .as_ref()
                        .is_some_and(|told| told.name == self.mobile)
            })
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
                    mobile: false,
                });
                if told.current != now {
                    told.current = now;
                    heard.outputs_changed = true;
                }
            }
            _ => {}
        }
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

impl Dispatch<MeridianLayoutV1, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianLayoutV1,
        event: meridian_layout_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let meridian_layout_v1::Event::Mobile { output } = event else {
            return;
        };
        if heard.outputs.mobile != output {
            heard.outputs.mobile = output;
            heard.outputs_changed = true;
            // For surfaces to be told whether their output is a phone's.
            heard.changed = true;
        }
    }
}

wayland_client::delegate_noop!(Heard: ignore ZxdgOutputManagerV1);
