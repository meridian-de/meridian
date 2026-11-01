//! The panel a stream will be shown on: what the PC's display is made to match.

use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_output::{self, Transform, WlOutput},
        wl_registry::{self, WlRegistry},
    },
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

use crate::{net::wire::WantedDisplay, window::WindowError};

/// How a picture is sized against the panel, its layout kept as the scale
/// follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Automatic,
    Native,
    ThreeQuarters,
    Half,
}

impl Size {
    pub fn parse(said: &str) -> Result<Self, String> {
        match said {
            "auto" | "automatic" => Ok(Self::Automatic),
            "native" => Ok(Self::Native),
            "3/4" | "three-quarters" => Ok(Self::ThreeQuarters),
            "1/2" | "half" => Ok(Self::Half),
            _ => Err(format!("{said} is none of auto, native, 3/4 and half")),
        }
    }

    /// The parts of the panel to try, the largest first.
    pub fn parts(self) -> &'static [(u32, u32)] {
        match self {
            Self::Automatic => &[(1, 1), (3, 4), (1, 2)],
            Self::Native => &[(1, 1)],
            Self::ThreeQuarters => &[(3, 4)],
            Self::Half => &[(1, 2)],
        }
    }
}

/// A display of the client's.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub name: String,
    /// Upright, in pixels.
    pub width: u32,
    pub height: u32,
    /// Pixels to a unit of layout, in 120ths.
    pub scale: u16,
    pub millihertz: u32,
    pub turn: Transform,
}

impl Panel {
    /// The display to ask of the PC for `part` of this panel at `millihertz`.
    pub fn wanted(&self, (over, under): (u32, u32), millihertz: u32) -> WantedDisplay {
        // Coders work on blocks: even sizes at the very least.
        let even = |side: u32| (side * over / under) & !1;
        WantedDisplay {
            width: even(self.width),
            height: even(self.height),
            millihertz,
            scale: u16::try_from(u32::from(self.scale) * over / under).unwrap_or(120),
        }
    }
}

#[derive(Default)]
struct Found {
    outputs: Vec<Seen>,
}

#[derive(Default)]
struct Seen {
    name: String,
    mode: (u32, u32),
    millihertz: u32,
    scale: u32,
    turn: Option<Transform>,
    logical_width: Option<u32>,
}

/// What this session's displays are, the one named `on` if there is one and the
/// first otherwise.
///
/// # Errors
/// When there is no compositor, or it has no display.
pub fn read(on: Option<&str>) -> Result<Panel, WindowError> {
    let connection =
        Connection::connect_to_env().map_err(|error| WindowError::Connect(error.to_string()))?;
    let (globals, mut queue) = registry_queue_init::<Found>(&connection)
        .map_err(|error| WindowError::Connect(error.to_string()))?;
    let handle = queue.handle();
    let manager: Option<ZxdgOutputManagerV1> = globals.bind(&handle, 1..=3, ()).ok();
    let mut found = Found::default();
    let mut outputs = Vec::new();
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            let index = found.outputs.len();
            found.outputs.push(Seen::default());
            let output: WlOutput =
                globals
                    .registry()
                    .bind(global.name, global.version.min(4), &handle, index);
            if let Some(manager) = &manager {
                manager.get_xdg_output(&output, &handle, index);
            }
            outputs.push(output);
        }
    }
    queue.roundtrip(&mut found).map_err(|_| WindowError::Lost)?;
    let seen = on
        .and_then(|on| found.outputs.iter().find(|seen| seen.name == on))
        .or_else(|| found.outputs.first())
        .ok_or(WindowError::Missing("wl_output"))?;
    let turn = seen.turn.unwrap_or(Transform::Normal);
    let (width, height) = match turn {
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270 => {
            (seen.mode.1, seen.mode.0)
        }
        _ => seen.mode,
    };
    // A scale that is not a whole number is only told as the layout's size.
    let scale = seen
        .logical_width
        .filter(|&logical| logical > 0)
        .map_or(seen.scale.max(1) * 120, |logical| width * 120 / logical);
    Ok(Panel {
        name: seen.name.clone(),
        width,
        height,
        scale: u16::try_from(scale).unwrap_or(120),
        millihertz: seen.millihertz,
        turn,
    })
}

impl Dispatch<WlOutput, usize> for Found {
    fn event(
        found: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(seen) = found.outputs.get_mut(*index) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => seen.name = name,
            wl_output::Event::Scale { factor } => seen.scale = factor.unsigned_abs(),
            wl_output::Event::Geometry {
                transform: WEnum::Value(transform),
                ..
            } => seen.turn = Some(transform),
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                refresh,
            } if flags.contains(wl_output::Mode::Current) => {
                seen.mode = (width.unsigned_abs(), height.unsigned_abs());
                seen.millihertz = refresh.unsigned_abs();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, usize> for Found {
    fn event(
        found: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_output_v1::Event::LogicalSize { width, .. } = event
            && let Some(seen) = found.outputs.get_mut(*index)
        {
            seen.logical_width = Some(width.unsigned_abs());
        }
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for Found {
    fn event(
        _: &mut Self,
        _: &ZxdgOutputManagerV1,
        _: <ZxdgOutputManagerV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Found {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tablet() -> Panel {
        Panel {
            name: "DSI-1".to_owned(),
            width: 2880,
            height: 1800,
            scale: 240,
            millihertz: 90_050,
            turn: Transform::_270,
        }
    }

    #[test]
    fn a_part_of_the_panel_keeps_the_layout_as_the_scale_follows() {
        let half = tablet().wanted((1, 2), 90_050);
        assert_eq!((half.width, half.height, half.scale), (1440, 900, 120));
        let most = tablet().wanted((3, 4), 90_050);
        assert_eq!(
            (most.width, most.height, most.scale),
            (2160, 1350, 180)
        );
    }

    #[test]
    fn sizes_are_even() {
        let panel = Panel {
            width: 1921,
            height: 1081,
            ..tablet()
        };
        let whole = panel.wanted((1, 1), 60_000);
        assert_eq!((whole.width % 2, whole.height % 2), (0, 0));
    }

    #[test]
    fn automatic_goes_from_the_largest_down() {
        assert_eq!(Size::parse("auto").unwrap().parts()[0], (1, 1));
        assert_eq!(Size::parse("half").unwrap().parts(), &[(1, 2)]);
        assert!(Size::parse("huge").is_err());
    }
}
