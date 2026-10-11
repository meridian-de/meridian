//! Surfaces the desktop's own clients put in layers below and above the
//! windows: wallpapers, panels, docks, notifications. Those anchored to an
//! edge can keep windows off it with an exclusive zone.

use std::{
    cell::Cell,
    cmp::Reverse,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use smithay::{
    backend::renderer::utils::{RendererSurfaceStateUserData, with_renderer_surface_state},
    desktop::{
        LayerMap, LayerSurface, PopupKind, WindowSurfaceType, find_popup_root_surface,
        get_popup_toplevel_coords, layer_map_for_output, utils::bbox_from_surface_tree,
    },
    output::Output,
    reexports::wayland_server::{
        Resource,
        protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    },
    utils::{Logical, Point, Rectangle},
    wayland::{
        compositor::{TraversalAction, with_states, with_surface_tree_downward},
        shell::{
            wlr_layer::{
                KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
                WlrLayerShellHandler, WlrLayerShellState,
            },
            xdg::PopupSurface,
        },
    },
};
use tracing::warn;

use crate::{
    animation::{Kind, Pose},
    blackout::Prompt,
    glass::glass_of,
    on_screen_keyboard,
    render::SurfaceHit,
    shell::output_area,
    state::{Leaving, Shell, State},
    window::Window,
};

/// The layers drawn over the windows, topmost first.
pub const ABOVE: [Layer; 2] = [Layer::Overlay, Layer::Top];
/// The layers drawn under the windows, topmost first.
pub const BELOW: [Layer; 2] = [Layer::Bottom, Layer::Background];

struct OnPrimary;

struct Stacked {
    layer: Cell<Layer>,
    at: Cell<u64>,
}

static NEXT_STACKED: AtomicU64 = AtomicU64::new(1);

fn restack(surface: &LayerSurface) {
    let layer = surface.layer();
    let next = || NEXT_STACKED.fetch_add(1, Ordering::Relaxed);
    surface.user_data().insert_if_missing(|| Stacked {
        layer: Cell::new(layer),
        at: Cell::new(next()),
    });
    if let Some(stacked) = surface.user_data().get::<Stacked>()
        && stacked.layer.replace(layer) != layer
    {
        stacked.at.set(next());
    }
}

/// The surfaces on a layer of an output, topmost first: the on-screen
/// keyboard over the others, as it is for typing into them.
pub fn stacked(map: &LayerMap, layer: Layer) -> Vec<LayerSurface> {
    let mut surfaces: Vec<LayerSurface> = map.layers_on(layer).rev().cloned().collect();
    surfaces.sort_by_key(|surface| {
        Reverse((
            surface.namespace() == on_screen_keyboard::NAMESPACE,
            surface
                .user_data()
                .get::<Stacked>()
                .map_or(0, |stacked| stacked.at.get()),
        ))
    });
    surfaces
}

fn on_primary(layer: &LayerSurface) -> bool {
    layer.user_data().get::<OnPrimary>().is_some()
}

/// What of an output windows may cover: all of it but the zones layer
/// surfaces keep for themselves.
pub fn usable_area(output: &Output) -> Rectangle<i32, Logical> {
    let mut zone = layer_map_for_output(output).non_exclusive_zone();
    zone.loc += output.current_location();
    let keys = area_above_keys(output);
    let bottom = (zone.loc.y + zone.size.h).min(keys.loc.y + keys.size.h);
    zone.size.h = bottom - zone.loc.y;
    zone
}

/// All of an output but what the on-screen keyboard takes along its bottom
/// while up.
pub fn area_above_keys(output: &Output) -> Rectangle<i32, Logical> {
    let mut area = crate::shell::output_area(output);
    area.size.h -= on_screen_keyboard::keyboard_room(output);
    area
}

/// Whether a surface has something to show.
pub fn has_buffer(surface: &WlSurface) -> bool {
    with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false)
}

/// Where a layer surface is, in the layout.
pub fn layer_location(output: &Output, layer: &LayerSurface) -> Option<Point<i32, Logical>> {
    let geometry = layer_map_for_output(output).layer_geometry(layer)?;
    Some(geometry.loc + output.current_location())
}

impl Shell {
    /// The layers shown over the windows on an output, topmost first: a
    /// fullscreen window in front covers all but the overlay, unless the
    /// overview is over it.
    pub fn layers_above(&self, output: &Output) -> &'static [Layer] {
        if self.fullscreen_in_front(output) && self.overview.is_none()
            || self.scratchpad_over(output)
        {
            &ABOVE[..1]
        } else {
            &ABOVE
        }
    }

    /// The layers left under the scratchpad's glass while it is called up
    /// over an output: the panels and the dock, out of reach until it goes.
    pub fn layers_under_scratchpad(&self, output: &Output) -> &'static [Layer] {
        if self.scratchpad_over(output)
            && !(self.fullscreen_in_front(output) && self.overview.is_none())
        {
            &ABOVE[1..]
        } else {
            &[]
        }
    }

    /// Whether the scratchpad is called up over an output.
    pub fn scratchpad_over(&self, output: &Output) -> bool {
        self.workspaces.scratchpad() == Some(output.name().as_str())
    }

    /// Whether a fullscreen window, or one covering the output, is in front
    /// on an output. The topmost window filling the output decides, as
    /// smaller ones in front of a fullscreen one, its dialogs or a picture
    /// in picture, leave the rest of it covering the output.
    pub fn fullscreen_in_front(&self, output: &Output) -> bool {
        self.covering_in_front(output).is_some()
    }

    /// The fullscreen window, or the one covering the output, in front on
    /// it, as `fullscreen_in_front` has it.
    pub fn covering_in_front(&self, output: &Output) -> Option<&Window> {
        let area = output_area(output);
        self.windows
            .iter()
            .rev()
            .find(|window| {
                self.shows(window)
                    && window.frame().overlaps(area)
                    && (window.fullscreen() || window.covering.is_some() || window.maximized())
            })
            .filter(|window| window.fullscreen() || window.covering.is_some())
    }

    /// Whether a window is out of sight under the window covering a
    /// display in front: on that display, below it, and that window drawn
    /// opaque all over.
    pub fn covered(&self, window: &Window) -> bool {
        let place = |id| self.windows.iter().position(|window| window.id == id);
        let frame = window.frame();
        self.outputs.iter().any(|output| {
            output_area(output).contains_rect(frame)
                && self
                    .covering_in_front(output)
                    .is_some_and(|cover| place(window.id) < place(cover.id) && drawn_opaque(cover))
        })
    }

    /// Finds the windows lying bare over all of an output, not filling it
    /// or tiled on it by Meridian.
    pub fn find_covering(&mut self) {
        let outputs = &self.outputs;
        for window in &mut self.windows {
            let frame = window.frame();
            window.covering = if !window.bare() || window.fitted() {
                None
            } else {
                outputs
                    .iter()
                    .find(|output| output_area(output) == frame)
                    .cloned()
            };
        }
    }

    /// Whether the desktop's menus show on an output: not with a fullscreen
    /// window in front, which covers the desktop, nor in the overview, which
    /// takes the desktop into its cards.
    pub fn desktop_shows(&self, output: &Output) -> bool {
        self.overview.is_none() && self.layers_above(output).len() == ABOVE.len()
    }

    /// Whether the layer surfaces of `namespace` are out of sight and reach:
    /// the desktop icons in tablet mode, where the app grid is the desktop,
    /// and the on-screen keyboard while it is down.
    pub fn layer_hidden(&self, namespace: &str) -> bool {
        match namespace {
            crate::desktop_icons::NAMESPACE => self.tablet,
            on_screen_keyboard::NAMESPACE => self.on_screen_keyboard.down(Instant::now()),
            _ => false,
        }
    }

    /// How far below its place a layer surface `height` tall is drawn and
    /// touched at `now`: the on-screen keyboard as it slides.
    pub fn layer_lowered(&self, surface: &LayerSurface, height: i32, now: Instant) -> i32 {
        if surface.namespace() == on_screen_keyboard::NAMESPACE {
            let above = surface.cached_state().margin.bottom;
            self.on_screen_keyboard.lowered(height, above, now)
        } else {
            0
        }
    }
}

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let chosen = output.as_ref().and_then(Output::from_resource);
        let Some(output) = chosen.clone().or_else(|| self.panel_output()) else {
            surface.send_close();
            return;
        };
        let prompt = surface
            .wl_surface()
            .client()
            .is_some_and(|client| self.is_prompt(&client));
        let layer = LayerSurface::new(surface, namespace);
        if chosen.is_none() {
            layer.user_data().insert_if_missing(|| OnPrimary);
        }
        if prompt {
            layer.user_data().insert_if_missing(|| Prompt);
        }
        if let Err(error) = layer_map_for_output(&output).map_layer(&layer) {
            warn!("layer surface {} not placed: {error}", layer.namespace());
        }
    }

    // Already tracked as it was made, parentless, and taken into the tree
    // once it maps.
    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        self.unconstrain_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        self.shell
            .unplaced_layers
            .retain(|layer| layer.layer_surface() != &surface);
        if let Some((output, layer)) = self.layer_of(surface.wl_surface()) {
            layer_map_for_output(&output).unmap_layer(&layer);
            if layer.namespace() == on_screen_keyboard::NAMESPACE {
                self.keyboard_gone();
            }
            self.layers_changed(&output);
        }
    }
}

impl State {
    pub(crate) fn play_menu_closing(&mut self, popup: &PopupSurface) {
        if !self.shell.desktop.animations.enabled || self.locked() {
            return;
        }
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let window = self
            .shell
            .window_by_surface(&root)
            .filter(|window| window.drawn());
        let (root_origin, over) = if let Some(window) = window {
            (window.content_origin(), Some(window.id))
        } else {
            let Some(origin) = self.layer_of(&root).and_then(|(output, layer)| {
                Some(layer_location(&output, &layer)? - layer.geometry().loc)
            }) else {
                return;
            };
            (origin, None)
        };
        let geometry = popup
            .with_committed_state(|state| state.map(|state| state.geometry).unwrap_or_default());
        let offset = get_popup_toplevel_coords(&kind) + geometry.loc;
        let origin = root_origin + offset - kind.geometry().loc;
        let Some(snapshot) =
            self.backend
                .gpu_mut()
                .surface_snapshot(&self.shell, popup.wl_surface(), origin)
        else {
            return;
        };
        let from = snapshot.pose();
        let to = Pose { alpha: 0.0, ..from };
        let glass = glass_of(popup.wl_surface()).map(|glass| {
            let drawn = bbox_from_surface_tree(popup.wl_surface(), origin);
            (glass, origin - drawn.loc)
        });
        if let Some(motion) = self.shell.motion(Kind::Close, from, Some(to)) {
            self.shell.leaving.push(Leaving {
                snapshot,
                motion,
                glass,
                over,
            });
        }
    }

    pub(crate) fn icon_box(&self, window: &Window) -> Option<Rectangle<i32, Logical>> {
        let (surface, local) = window.icon.as_ref()?;
        let origin = match self.layer_of(surface) {
            Some((output, layer)) => {
                layer_map_for_output(&output).layer_geometry(&layer)?.loc
                    + output.current_location()
            }
            None => self
                .shell
                .window_by_surface(surface)
                .filter(|owner| owner.mapped)?
                .content_origin(),
        };
        Some(Rectangle::new(origin + local.loc, local.size))
    }

    pub(crate) fn layer_of(&self, surface: &WlSurface) -> Option<(Output, LayerSurface)> {
        self.shell.outputs.iter().find_map(|output| {
            let layer = layer_map_for_output(output)
                .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .cloned()?;
            Some((output.clone(), layer))
        })
    }

    pub(crate) fn layer_committed(&mut self, surface: &WlSurface) -> bool {
        let Some((output, layer)) = self.layer_of(surface) else {
            return false;
        };
        restack(&layer);
        let initial_configure_sent = with_states(surface, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .is_some_and(|data| {
                    data.lock()
                        .expect("the layer surface's state")
                        .initial_configure_sent
                })
        });
        layer_map_for_output(&output).arrange();
        if !initial_configure_sent {
            layer.layer_surface().send_configure();
        }
        // Show Apps opened over the overview takes its place: the overview
        // closes under it. As the home screen, under the windows, it stays.
        if layer.namespace().starts_with("app-grid")
            && layer.layer() == Layer::Overlay
            && has_buffer(surface)
            && self.overview_active()
        {
            self.close_overview(None);
        }
        if layer.namespace() == on_screen_keyboard::NAMESPACE {
            self.keyboard_committed();
        }
        self.layers_changed(&output);
        true
    }

    /// Fits the windows filling an output to what its layers leave them,
    /// and gives the keyboard to whom it goes now.
    /// The display the desktop's panels are on: the primary one, else the
    /// first.
    pub fn panel_output(&self) -> Option<Output> {
        self.primary_output()
            .or_else(|| self.shell.outputs.first().cloned())
    }

    pub(crate) fn unplace_layers(&mut self, output: &Output) {
        let mut map = layer_map_for_output(output);
        for layer in map.layers().cloned().collect::<Vec<_>>() {
            map.unmap_layer(&layer);
            if on_primary(&layer) {
                self.shell.unplaced_layers.push(layer);
            } else {
                layer.layer_surface().send_close();
            }
        }
    }

    pub(crate) fn rehome_layers(&mut self) {
        let Some(home) = self.panel_output() else {
            return;
        };
        let mut moving = std::mem::take(&mut self.shell.unplaced_layers);
        for output in self.shell.outputs.clone() {
            if output == home {
                continue;
            }
            let leaving: Vec<LayerSurface> = {
                let mut map = layer_map_for_output(&output);
                let leaving: Vec<_> = map
                    .layers()
                    .filter(|layer| on_primary(layer))
                    .cloned()
                    .collect();
                for layer in &leaving {
                    map.unmap_layer(layer);
                }
                leaving
            };
            if !leaving.is_empty() {
                moving.extend(leaving);
                self.layers_changed(&output);
            }
        }
        if moving.is_empty() {
            return;
        }
        {
            let mut map = layer_map_for_output(&home);
            for layer in &moving {
                if let Err(error) = map.map_layer(layer) {
                    warn!("layer surface {} not placed: {error}", layer.namespace());
                }
            }
        }
        self.layers_changed(&home);
    }

    pub(crate) fn layers_changed(&mut self, output: &Output) {
        let filling: Vec<_> = self
            .shell
            .windows
            .iter()
            .filter(|window| window.filling() == Some(output))
            .map(|window| window.id)
            .collect();
        for id in filling {
            self.refit(id);
        }
        self.update_keyboard_focus();
    }

    pub(crate) fn layer_above(
        &self,
        point: Point<f64, Logical>,
    ) -> Option<(LayerSurface, SurfaceHit)> {
        let output = self.output_at(point)?;
        let menus = self
            .shell
            .desktop_shows(&output)
            .then(|| desktop_menu_under(&self.shell, &output, point))
            .flatten();
        menus
            .or_else(|| {
                layer_under(
                    &self.shell,
                    &output,
                    self.shell.layers_above(&output),
                    point,
                    |_| true,
                )
            })
            .filter(|(surface, _)| {
                !(self.overview_active() && self.shell.overview_hides(surface.namespace()))
            })
    }

    pub(crate) fn keyboard_over_lock_under(
        &self,
        point: Point<f64, Logical>,
    ) -> Option<(LayerSurface, SurfaceHit)> {
        let output = self.output_at(point)?;
        layer_under(
            &self.shell,
            &output,
            &[Layer::Overlay],
            point,
            on_screen_keyboard::over_lock,
        )
    }

    pub(crate) fn layer_below(
        &self,
        point: Point<f64, Logical>,
    ) -> Option<(LayerSurface, SurfaceHit)> {
        let output = self.output_at(point)?;
        layer_under(&self.shell, &output, &BELOW, point, |_| true)
    }

    pub(crate) fn exclusive_layer(&self) -> Option<LayerSurface> {
        ABOVE.iter().find_map(|&layer| {
            self.shell.outputs.iter().find_map(|output| {
                stacked(&layer_map_for_output(output), layer)
                    .into_iter()
                    .find(|surface| {
                        surface.cached_state().keyboard_interactivity
                            == KeyboardInteractivity::Exclusive
                            && has_buffer(surface.wl_surface())
                    })
            })
        })
    }

    pub(crate) fn holding_layer(&self) -> Option<LayerSurface> {
        self.exclusive_layer().or_else(|| {
            let grab = self.popup_grab.as_ref().filter(|grab| !grab.has_ended())?;
            let popup = self.popups.find_popup(&grab.current_grab()?)?;
            let root = find_popup_root_surface(&popup).ok()?;
            self.layer_of(&root).map(|(_, layer)| layer)
        })
    }

    pub(crate) fn desktop_out_of_reach(&self) -> bool {
        self.desktop_held() || self.shell.workspaces.scratchpad().is_some()
    }

    pub(crate) fn desktop_held(&self) -> bool {
        self.popup_grab
            .as_ref()
            .is_some_and(|grab| !grab.has_ended())
            || self.exclusive_layer().is_some()
    }

    pub(crate) fn press_layer(&mut self, layer: &LayerSurface) {
        if self.exclusive_layer().is_some() {
            return;
        }
        let interactivity = layer.cached_state().keyboard_interactivity;
        let takes = match interactivity {
            KeyboardInteractivity::OnDemand => true,
            KeyboardInteractivity::Exclusive => BELOW.contains(&layer.layer()),
            KeyboardInteractivity::None => false,
        };
        if takes {
            self.layer_focus = Some(layer.clone());
            self.update_keyboard_focus();
        }
    }
}

fn desktop_menu_under(
    shell: &Shell,
    output: &Output,
    point: Point<f64, Logical>,
) -> Option<(LayerSurface, SurfaceHit)> {
    let map = layer_map_for_output(output);
    let within = point - output.current_location().to_f64();
    BELOW.iter().find_map(|&layer| {
        stacked(&map, layer).into_iter().find_map(|surface| {
            if shell.layer_hidden(surface.namespace()) {
                return None;
            }
            let location = map.layer_geometry(&surface)?.loc - surface.geometry().loc;
            let (hit, at) = surface.surface_under(
                within - location.to_f64(),
                WindowSurfaceType::POPUP | WindowSurfaceType::SUBSURFACE,
            )?;
            let origin = (output.current_location() + location + at).to_f64();
            Some((surface, (hit, origin)))
        })
    })
}

fn layer_under(
    shell: &Shell,
    output: &Output,
    layers: &[Layer],
    point: Point<f64, Logical>,
    keep: impl Fn(&LayerSurface) -> bool,
) -> Option<(LayerSurface, SurfaceHit)> {
    let map = layer_map_for_output(output);
    let within = point - output.current_location().to_f64();
    let now = Instant::now();
    layers.iter().find_map(|&layer| {
        stacked(&map, layer).into_iter().find_map(|surface| {
            if shell.layer_hidden(surface.namespace()) || !keep(&surface) {
                return None;
            }
            let geometry = map.layer_geometry(&surface)?;
            let lowered = shell.layer_lowered(&surface, geometry.size.h, now);
            let location = geometry.loc + Point::from((0, lowered)) - surface.geometry().loc;
            let (hit, at) =
                surface.surface_under(within - location.to_f64(), WindowSurfaceType::ALL)?;
            let origin = (output.current_location() + location + at).to_f64();
            Some((surface, (hit, origin)))
        })
    })
}

fn drawn_opaque(window: &Window) -> bool {
    let root = window.wl_surface();
    let Some(whole) = with_renderer_surface_state(root, |state| state.surface_size())
        .flatten()
        .map(Rectangle::from_size)
    else {
        return false;
    };
    // The states are read from the walk's own: asking for a surface's there
    // would take a lock the walk holds.
    let placed = |states: &smithay::wayland::compositor::SurfaceData,
                  parent: Point<i32, Logical>| {
        let state = states.data_map.get::<RendererSurfaceStateUserData>()?;
        let state = state.lock().ok()?;
        let view = state.view()?;
        let at = parent + view.offset;
        let opaque = state.opaque_regions().is_some_and(|regions| {
            regions
                .iter()
                .any(|region| Rectangle::new(region.loc + at, region.size).contains_rect(whole))
        });
        Some((at, opaque))
    };
    let opaque = Cell::new(false);
    with_surface_tree_downward(
        root,
        Point::default(),
        |_, states, &parent| match placed(states, parent) {
            Some((at, _)) => TraversalAction::DoChildren(at),
            None => TraversalAction::SkipChildren,
        },
        |_, states, &parent| {
            if placed(states, parent).is_some_and(|(_, covers)| covers) {
                opaque.set(true);
            }
        },
        |_, _, _| !opaque.get(),
    );
    opaque.get()
}
