//! The displays: which are in the layout, where, at what mode, scale and
//! turn, and which are lit. Windows follow the displays they are on.

pub mod gamma;
pub mod management;
mod output;
pub mod power;
mod wl_output;
mod xdg_output;

use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use tracing::info;
use wayland_protocols::wp::content_type::v1::server::wp_content_type_v1::Type;

use crate::{
    backend::Backend,
    content_type::content_of,
    geometry::{Logical, Physical, Point, Raw, Rectangle, Size, Transform},
    layers::map_of,
    settings::{
        displays::{Identity, Kept, kept_in, layout_for},
        eight_bit, hdr_peak,
    },
    shell::output_area,
    state::State,
    window::{Window, WindowId, center},
};

pub use self::{
    output::{Mode, Output, PhysicalProperties, Subpixel, WeakOutput},
    xdg_output::create_global,
};

const DEFAULT_REFRESH: i32 = 60_000;

const GLOBAL_LINGER: Duration = Duration::from_secs(10);

/// How long a window filling its display may go without drawing before its
/// display stops following it with VRR.
const STILL: Duration = Duration::from_secs(1);

/// A display the backend drives, in the layout or not.
#[derive(Debug)]
pub struct Head {
    pub output: Output,
    /// Its refresh rate is to follow what is drawn, when the settings say
    /// so for what it shows.
    pub variable_refresh_rate: bool,
    /// Its refresh rate follows what is drawn.
    pub refresh_following: bool,
}

/// What a display is asked to become; what is left out stays as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Change {
    pub mode: Option<Mode>,
    pub position: Option<Point<i32, Logical>>,
    pub transform: Option<Transform>,
    pub scale: Option<f64>,
    /// Whether the refresh rate follows what is drawn.
    pub variable_refresh_rate: Option<bool>,
}

/// Why the displays were not set up as asked.
#[derive(Debug, thiserror::Error)]
pub enum ConfigureError {
    #[error("{0} is gone")]
    Gone(String),
    #[error("{name} cannot show {width}x{height}")]
    Size {
        name: String,
        width: i32,
        height: i32,
    },
    #[error("{name} cannot be scaled by {scale}")]
    Scale { name: String, scale: f64 },
    #[error("{0} has no variable refresh rate")]
    NoVariableRefreshRate(String),
    #[error("{name} cannot show that mode: {source:#}")]
    Mode {
        name: String,
        #[source]
        source: anyhow::Error,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Setting {
    Enabled(Change),
    Disabled,
}

impl State {
    /// Makes an output of the given size and refresh rate in millihertz, or
    /// default ones, to the right of the others, named `name` or as the
    /// backend numbers them.
    pub fn add_output(
        &mut self,
        size: Option<Size<i32, Physical>>,
        refresh: Option<i32>,
        name: Option<&str>,
    ) -> anyhow::Result<Output> {
        let output = self.backend.add_output(size, refresh, name)?;
        self.output_plugged(&output);
        Ok(output)
    }

    /// Takes an output away, as unplugging it does.
    pub fn remove_output(&mut self, output: &Output) -> anyhow::Result<()> {
        self.backend.remove_output(output)?;
        self.output_unplugged(output);
        Ok(())
    }

    pub(crate) fn output_plugged(&mut self, output: &Output) {
        let x = self
            .shell
            .outputs
            .iter()
            .map(|placed| {
                let area = output_area(placed);
                area.loc.x + area.size.w
            })
            .max()
            .unwrap_or(0);
        let handset = self.shell.desktop.behaviour.mobile_layout
            && meridian_displays::is_built_in(&output.name());
        let scale = output
            .current_mode()
            .map(|mode| starting_scale(mode.size, output.physical_properties().size, handset));
        output.change_current_state(None, None, scale, Some((x, 0).into()));
        info!(name = output.name(), "output added");
        // A window on another compositor is shown as that one paces it.
        let nested = matches!(self.backend, Backend::Nested(_));
        self.heads.push(Head {
            output: output.clone(),
            variable_refresh_rate: nested,
            refresh_following: nested,
        });
        if self.stream_monitor_plugged(output) {
            self.publish_outputs();
            return;
        }
        self.enable(output);
        self.rehome_layers();
        self.publish_outputs();
    }

    pub(crate) fn output_unplugged(&mut self, output: &Output) {
        if let Err(error) = self.configure_outputs(vec![(output.clone(), Setting::Disabled)], false)
        {
            tracing::warn!("{} did not leave the layout: {error}", output.name());
        }
        self.heads.retain(|head| head.output != *output);
        info!(name = output.name(), "output removed");
        self.restore_layout();
        self.publish_outputs();
    }

    pub(crate) fn restore_layout(&mut self) {
        if self.shell.stream_display.is_some() {
            return;
        }
        let connected: Vec<Identity> = self
            .heads
            .iter()
            .map(|head| identity(&head.output))
            .collect();
        let Some(layout) = layout_for(&self.shell.desktop.layouts, &connected).cloned() else {
            return;
        };
        let settings = self
            .heads
            .iter()
            .filter_map(|head| {
                let kept = kept_in(&layout, &identity(&head.output))?;
                let mut setting = kept_setting(&head.output, kept);
                // Kept for a display that may no longer have it.
                if let Setting::Enabled(change) = &mut setting
                    && self.backend.has_variable_refresh_rate(&head.output)
                {
                    change.variable_refresh_rate = Some(kept.variable_refresh_rate);
                }
                Some((head.output.clone(), setting))
            })
            .collect();
        if let Err(error) = self.configure_outputs(settings, false) {
            tracing::warn!("the displays cannot be set up as they were kept: {error}");
        }
        self.restore_hdr();
    }

    pub(crate) fn restore_hdr(&mut self) {
        let connected: Vec<Identity> = self
            .heads
            .iter()
            .map(|head| identity(&head.output))
            .collect();
        let Some(layout) = layout_for(&self.shell.desktop.layouts, &connected).cloned() else {
            return;
        };
        if !self.backend.showing() {
            return;
        }
        let outputs: Vec<Output> = self.heads.iter().map(|head| head.output.clone()).collect();
        for output in outputs {
            let Some(kept) = kept_in(&layout, &identity(&output)) else {
                continue;
            };
            if self.backend.hdr(&output) == Some(!kept.hdr)
                && let Err(error) = self.switch_hdr(&output, kept.hdr)
            {
                tracing::warn!("{} keeps its dynamic range: {error}", output.name());
            }
        }
        self.hdr_refresh();
    }

    pub(crate) fn switch_hdr(&mut self, output: &Output, on: bool) -> anyhow::Result<()> {
        if !on && self.backend.hdr(output) != Some(true) {
            return Ok(());
        }
        self.backend.set_hdr(output, on)?;
        info!(name = output.name(), hdr = on, "dynamic range");
        if !on && eight_bit::is_held(&self.shell.desktop.eight_bit, &identity(output)) {
            self.backend.set_ten_bit(output, false)?;
        }
        self.queue_frame();
        Ok(())
    }

    pub(crate) fn follow_hdr_levels(&mut self) {
        let desktop = &self.shell.desktop;
        if let Some(white) = desktop.sdr_brightness {
            let peaks = &desktop.hdr_peaks;
            self.backend
                .set_hdr_levels(white, |output| hdr_peak::peak_of(peaks, &identity(output)));
        }
        self.queue_frame();
        self.hdr_refresh();
    }

    /// Shows 10 bits a color channel on each display that can, but those
    /// held to 8. A display already at its depth is set again all the same,
    /// for the link to it, which another session may have left otherwise.
    /// The login screen leaves the link as it finds it.
    pub(crate) fn restore_ten_bit(&mut self) {
        if !self.sets_depth || !self.backend.showing() {
            return;
        }
        let outputs: Vec<Output> = self.heads.iter().map(|head| head.output.clone()).collect();
        for output in outputs {
            let Some(on) = self.backend.ten_bit(&output) else {
                continue;
            };
            // HDR holds it to 10.
            let wanted = self.backend.hdr(&output) == Some(true)
                || !eight_bit::is_held(&self.shell.desktop.eight_bit, &identity(&output));
            match self.backend.set_ten_bit(&output, wanted) {
                Ok(()) if wanted != on => {
                    info!(name = output.name(), ten_bit = wanted, "colour depth");
                    self.queue_frame();
                }
                Ok(()) => {}
                Err(error) => tracing::warn!("{} keeps its colour depth: {error}", output.name()),
            }
        }
        self.hdr_refresh();
    }

    /// The display kept as the primary one, while it is in the layout.
    pub fn primary_output(&self) -> Option<Output> {
        let connected: Vec<Identity> = self
            .heads
            .iter()
            .map(|head| identity(&head.output))
            .collect();
        let layout = layout_for(&self.shell.desktop.layouts, &connected)?;
        self.shell
            .outputs
            .iter()
            .find(|output| kept_in(layout, &identity(output)).is_some_and(|kept| kept.primary))
            .cloned()
    }

    /// Whether an output is in the layout.
    pub fn enabled(&self, output: &Output) -> bool {
        self.shell.outputs.contains(output)
    }

    /// Checks the settings asked of the displays and, unless only testing,
    /// takes them up, with the windows following.
    ///
    /// # Errors
    /// What is wrong with a setting, when nothing is changed; or what the
    /// backend could not take up.
    pub(crate) fn configure_outputs(
        &mut self,
        settings: Vec<(Output, Setting)>,
        test_only: bool,
    ) -> Result<(), ConfigureError> {
        for (output, setting) in &settings {
            let name = output.name();
            if !self.heads.iter().any(|head| head.output == *output) {
                return Err(ConfigureError::Gone(name));
            }
            let Setting::Enabled(change) = setting else {
                continue;
            };
            if let Some(mode) = change.mode
                && (mode.size.w <= 0 || mode.size.h <= 0 || mode.refresh < 0)
            {
                return Err(ConfigureError::Size {
                    name,
                    width: mode.size.w,
                    height: mode.size.h,
                });
            }
            if let Some(scale) = change.scale
                && !(scale.is_finite() && (0.25..=10.0).contains(&scale))
            {
                return Err(ConfigureError::Scale { name, scale });
            }
            if change.variable_refresh_rate == Some(true)
                && !self.backend.has_variable_refresh_rate(output)
            {
                return Err(ConfigureError::NoVariableRefreshRate(name));
            }
        }
        if test_only {
            return Ok(());
        }
        // Where each window is, to follow its display wherever it goes.
        let homes: Vec<(WindowId, Option<Home>)> = self
            .shell
            .windows
            .iter()
            .map(|window| {
                let home = self.home_of(window);
                (
                    window.id,
                    home.map(|home| (home.clone(), output_area(&home))),
                )
            })
            .collect();
        for (output, setting) in settings {
            match setting {
                Setting::Disabled => self.disable(&output),
                Setting::Enabled(mut change) => {
                    // A rate left unsaid is the usual one.
                    if let Some(mode) = &mut change.mode
                        && mode.refresh == 0
                    {
                        mode.refresh = DEFAULT_REFRESH;
                    }
                    if let Some(mode) = change.mode
                        && output.current_mode() != Some(mode)
                        && let Err(error) = self.backend.set_mode(&output, mode)
                    {
                        return Err(ConfigureError::Mode {
                            name: output.name(),
                            source: error,
                        });
                    }
                    output.change_current_state(
                        change.mode,
                        change.transform,
                        change.scale,
                        change.position,
                    );
                    if let Some(wanted) = change.variable_refresh_rate
                        && let Some(head) = self.heads.iter_mut().find(|head| head.output == output)
                    {
                        head.variable_refresh_rate = wanted;
                    }
                    self.enable(&output);
                }
            }
        }
        self.outputs_changed(&homes);
        self.publish_outputs();
        Ok(())
    }

    /// Lets the refresh rate of each display that is to have it follow
    /// what is drawn: all the time, or, as the settings have it by default,
    /// while a window fills the display, so the desktop itself refreshes at
    /// a steady rate. A window that says it shows still pictures is left
    /// at the steady rate too: drawn seldom, some panels flicker as their
    /// refresh rate drops.
    ///
    /// Only the window in front counts, and not under the overview or the
    /// lock: the desktop drawn on demand under VRR swings between the panel's
    /// lowest rate and its highest, which flickers. For the same reason a
    /// window that has not drawn for [`STILL`] is not followed until it
    /// draws again. Answers when to look again.
    pub(crate) fn follow_refresh_rates(&mut self, now: Instant) -> Option<Instant> {
        let always = self.shell.desktop.variable_refresh_rate_always;
        let mut again: Option<Instant> = None;
        for index in 0..self.heads.len() {
            let head = &self.heads[index];
            let output = head.output.clone();
            let still_at = self
                .shell
                .refresh_follows(&output)
                .filter(|window| content_of(window.wl_surface()) != Type::Photo)
                .map(|window| window.committed + STILL);
            let drawing = still_at.filter(|&at| now < at);
            let wanted = head.variable_refresh_rate && self.enabled(&output);
            let on = wanted && (always || drawing.is_some());
            if wanted
                && !always
                && let Some(at) = drawing
            {
                again = Some(again.map_or(at, |again| again.min(at)));
            }
            if on != self.heads[index].refresh_following
                && self.backend.use_variable_refresh_rate(&output, on)
            {
                self.heads[index].refresh_following = on;
                info!(name = output.name(), following = on, "refresh rate");
                // Nothing on screen changes as a window goes still, and the
                // change is committed with a frame.
                if !on && still_at.is_some() {
                    self.queue_frame();
                }
            }
        }
        again
    }

    pub(crate) fn follows_refresh(&self, output: &Output) -> bool {
        self.heads
            .iter()
            .any(|head| head.output == *output && head.refresh_following)
    }

    pub(crate) fn home_of(&self, window: &Window) -> Option<Output> {
        window
            .filling()
            .cloned()
            .or_else(|| self.output_at(center(window.frame())))
    }

    fn enable(&mut self, output: &Output) {
        if !self.shell.outputs.contains(output) {
            self.shell.outputs.push(output.clone());
            self.workspaces_attach(output);
        }
        if self.heads.iter().any(|head| head.output == *output) {
            wl_output::advertise(&self.display, output);
        }
        self.reconsider_accelerometer();
        self.tell_mobile_output();
    }

    fn disable(&mut self, output: &Output) {
        let was_in = self.enabled(output);
        self.shell.outputs.retain(|other| other != output);
        if was_in {
            self.workspaces_detach(output);
        }
        self.shell.unlit.retain(|other| other != output);
        self.reconsider_accelerometer();
        self.tell_mobile_output();
        self.power_gone(output);
        self.gamma_gone(output);
        self.unplace_layers(output);
        let Some(global) = wl_output::withdraw(output) else {
            return;
        };
        self.display.disable_global::<Self>(global.clone());
        let removed = self.loop_handle.insert_source(
            Timer::from_duration(GLOBAL_LINGER),
            move |_, (), state| {
                state.display.remove_global::<Self>(global.clone());
                TimeoutAction::Drop
            },
        );
        if let Err(error) = removed {
            tracing::warn!("the global of {} stays: {error}", output.name());
        }
    }

    fn outputs_changed(&mut self, homes: &[(WindowId, Option<Home>)]) {
        for output in self.shell.outputs.clone() {
            map_of(&output).arrange(&output);
        }
        self.fit_lock();
        self.load_wallpaper();
        self.eis_outputs_changed();
        self.input_capture_outputs_changed();
        let Some(first) = self.shell.outputs.first().cloned() else {
            return;
        };
        for (id, home) in homes {
            let staying = home
                .as_ref()
                .map(|(home, _)| home)
                .filter(|home| self.enabled(home))
                .cloned();
            let Some(window) = self.shell.window(*id) else {
                continue;
            };
            let frame = window.frame();
            let target = staying.unwrap_or_else(|| first.clone());
            let area = output_area(&target);
            let from = home
                .as_ref()
                .map(|&(_, from)| from)
                .filter(|&from| from != area);
            if let Some(from) = from {
                if let Some(window) = self.shell.window_mut(*id) {
                    window.location = carried(frame.loc, frame.size, from, area);
                    if let Some(floating) = &mut window.floating {
                        floating.loc = carried(floating.loc, floating.size, from, area);
                    }
                }
            } else if self.output_at(center(frame)).is_none()
                && let Some(window) = self.shell.window_mut(*id)
            {
                // Left where no display is: brought onto the first one.
                window.location = area.loc;
            }
            if let Some(window) = self.shell.window_mut(*id) {
                window.move_fit_to(&target);
            }
            self.refit(*id);
            self.fit_to_layout(*id);
        }
        self.rehome_layers();
        for output in self.shell.outputs.clone() {
            self.layers_changed(&output);
        }
        self.overview_sync();
    }
}

type Home = (Output, Rectangle<i32, Logical>);

pub(crate) fn carried(
    loc: Point<i32, Logical>,
    size: Size<i32, Logical>,
    from: Rectangle<i32, Logical>,
    to: Rectangle<i32, Logical>,
) -> Point<i32, Logical> {
    let offset = loc - from.loc;
    Point::from((
        to.loc.x + offset.x.clamp(0, (to.size.w - size.w).max(0)),
        to.loc.y + offset.y.clamp(0, (to.size.h - size.h).max(0)),
    ))
}

fn identity(output: &Output) -> Identity {
    let properties = output.physical_properties();
    Identity {
        connector: output.name(),
        make: properties.make,
        model: properties.model,
        serial: properties.serial_number,
    }
}

/// The scale a display of `pixels` over `millimetres` starts at until one is
/// kept for it. A phone's own panel, a `handset`, is held close and touched,
/// so it is scaled to [`HANDSET_DENSITY`], in quarters. Any other display
/// starts at twice when it is dense enough for whole pixels to make text too
/// small, and large enough to keep room at that.
fn starting_scale(pixels: Size<i32, Physical>, millimetres: Size<i32, Raw>, handset: bool) -> f64 {
    const DENSE: f64 = 192.0;
    const LEAST_ROOM: i32 = 1200;
    if handset {
        return handset_scale(pixels, millimetres);
    }
    let (width, height) = (millimetres.w, millimetres.h);
    // Projectors and televisions give their shape here, not their size.
    let shape_only = matches!(
        (width.max(height), width.min(height)),
        (16, 9 | 10) | (160, 90 | 100) | (1600, 900 | 1000)
    );
    if width <= 0 || height <= 0 || shape_only || pixels.w.min(pixels.h) < LEAST_ROOM {
        return 1.0;
    }
    let per_inch =
        |pixels: i32, millimetres: i32| f64::from(pixels) * 25.4 / f64::from(millimetres);
    if per_inch(pixels.w, width) >= DENSE && per_inch(pixels.h, height) >= DENSE {
        2.0
    } else {
        1.0
    }
}

const HANDSET_DENSITY: f64 = 160.0;

fn handset_scale(pixels: Size<i32, Physical>, millimetres: Size<i32, Raw>) -> f64 {
    const NARROW_SIDE: f64 = 70.0;
    let across = f64::from(pixels.w.min(pixels.h));
    let millimetres = match (millimetres.w, millimetres.h) {
        (width, height) if width > 0 && height > 0 => f64::from(width.min(height)),
        _ => NARROW_SIDE,
    };
    let density = across * 25.4 / millimetres;
    ((density / HANDSET_DENSITY * 4.0).round() / 4.0).max(1.0)
}

fn kept_setting(output: &Output, kept: &Kept) -> Setting {
    if !kept.enabled {
        return Setting::Disabled;
    }
    let size = Size::from((kept.width, kept.height));
    let mode = (kept.width > 0 && kept.height > 0).then(|| {
        output
            .modes()
            .into_iter()
            .find(|mode| mode.size == size && (kept.refresh == 0 || mode.refresh == kept.refresh))
            .unwrap_or(Mode {
                size,
                refresh: kept.refresh,
            })
    });
    let transform = Transform::of_wire(kept.transform);
    Setting::Enabled(Change {
        mode,
        position: Some((kept.x, kept.y).into()),
        transform: Some(transform),
        scale: Some(kept.scale),
        variable_refresh_rate: None,
    })
}

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "the scales are whole numbers")]
mod tests {
    use super::starting_scale;

    #[test]
    fn dense_displays_start_at_twice_and_others_as_they_are() {
        // A tablet, a 4K laptop, a 4K 27-inch monitor and a 1080p laptop.
        assert_eq!(
            starting_scale((1800, 2880).into(), (148, 237).into(), false),
            2.0
        );
        assert_eq!(
            starting_scale((3840, 2160).into(), (344, 194).into(), false),
            2.0
        );
        assert_eq!(
            starting_scale((3840, 2160).into(), (597, 336).into(), false),
            1.0
        );
        assert_eq!(
            starting_scale((1920, 1080).into(), (294, 165).into(), false),
            1.0
        );
    }

    #[test]
    fn a_display_of_unknown_or_shape_only_size_starts_as_it_is() {
        assert_eq!(
            starting_scale((3840, 2160).into(), (0, 0).into(), false),
            1.0
        );
        assert_eq!(
            starting_scale((3840, 2160).into(), (160, 90).into(), false),
            1.0
        );
    }

    #[test]
    fn a_small_dense_display_keeps_its_room() {
        assert_eq!(
            starting_scale((1080, 1920).into(), (62, 110).into(), false),
            1.0
        );
    }

    #[test]
    fn a_phone_s_panel_starts_at_a_finger_s_size_in_quarters() {
        // 1200x2608 over 73 mm, 720x1440 over 68 mm, 1080x2400 over 67 mm.
        assert_eq!(
            starting_scale((1200, 2608).into(), (73, 158).into(), true),
            2.5
        );
        assert_eq!(
            starting_scale((720, 1440).into(), (68, 136).into(), true),
            1.75
        );
        assert_eq!(
            starting_scale((2400, 1080).into(), (149, 67).into(), true),
            2.5
        );
        // Told no size, it is taken as a phone's width.
        assert_eq!(
            starting_scale((1080, 2400).into(), (0, 0).into(), true),
            2.5
        );
        assert_eq!(
            starting_scale((480, 800).into(), (60, 100).into(), true),
            1.25
        );
    }
}
