//! Window management: where windows go, which has the keyboard, and what
//! they fill.

use std::time::Instant;

use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    output::Output,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel::State as XdgState,
        wayland_server::{Resource, protocol::wl_surface::WlSurface},
    },
    utils::{IsAlive, Logical, Point, Rectangle, SERIAL_COUNTER, Size},
    wayland::{
        compositor::{
            BufferAssignment, SurfaceAttributes, add_destruction_hook, add_pre_commit_hook,
            with_states,
        },
        shell::{wlr_layer::KeyboardInteractivity, xdg::ToplevelSurface},
    },
};

use crate::{
    animation::{Animated, Kind, Pose, Spring},
    control::WindowChange,
    layers::{self, usable_area},
    render::SurfaceHit,
    render::lamp::Lamp,
    render::snapshot::Reshaped,
    settings::{MinimizeEffect, TileGaps, WindowButton},
    state::{Closing, State},
    tiling::Tile,
    titlebar::Titlebar,
    window::{Centred, Window, WindowId, center},
    workspaces::SCRATCHPAD,
};

const CASCADE: i32 = crate::titlebar::HEIGHT;

fn centered_on(size: Size<i32, Logical>, area: Rectangle<i32, Logical>) -> Point<i32, Logical> {
    Point::from((
        area.loc.x + ((area.size.w - size.w) / 2).max(0),
        area.loc.y + ((area.size.h - size.h) / 2).max(0),
    ))
}

fn room_for(window: &Window, output: &Output) -> Rectangle<i32, Logical> {
    let whole = output_area(output);
    if window.bare() && window.frame().size == whole.size {
        whole
    } else {
        usable_area(output)
    }
}

fn fitted_in(window: &Window, area: Option<Rectangle<i32, Logical>>) -> Size<i32, Logical> {
    let drawn = window.frame().size;
    area.filter(|_| window.filling.is_none() && window.tile.is_none())
        .map_or(drawn, |area| {
            Size::from((drawn.w.min(area.size.w), drawn.h.min(area.size.h)))
        })
}

/// Where an output sits in the layout, and how much of it: its mode, turned
/// and scaled.
pub fn output_area(output: &Output) -> Rectangle<i32, Logical> {
    let size = output
        .current_mode()
        .map(|mode| {
            output
                .current_transform()
                .transform_size(mode.size)
                .to_f64()
                .to_logical(output.current_scale().fractional_scale())
                .to_i32_round()
        })
        .unwrap_or_default();
    Rectangle::new(output.current_location(), size)
}

impl State {
    pub(crate) fn add_window(&mut self, toplevel: ToplevelSurface) {
        let id = self.shell.next_window_id();
        // Once a commit takes the buffer away, what the window showed is
        // gone: it is drawn for the way out before.
        add_pre_commit_hook::<Self, _>(toplevel.wl_surface(), move |state, _, surface| {
            let unmapping = with_states(surface, |states| {
                matches!(
                    states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .pending()
                        .buffer,
                    Some(BufferAssignment::Removed)
                )
            });
            if unmapping {
                state.play_closing(id);
            }
        });
        // A client that quits takes its surfaces with it, and Smithay forgets
        // what they showed in a hook of its own, run after this one.
        add_destruction_hook::<Self, _>(toplevel.wl_surface(), |state, surface| {
            state.remove_window(surface);
        });
        let workspace = self.current_workspace();
        let prompt = toplevel
            .wl_surface()
            .client()
            .is_some_and(|client| self.is_prompt(&client));
        let x11 = self.x11.as_ref().and_then(|x11| x11.satellite.as_ref());
        let from_x11 = x11.is_some() && toplevel.wl_surface().client().as_ref() == x11;
        let mut window = Window::new(id, toplevel, workspace);
        window.prompt = prompt;
        window.x11 = from_x11;
        self.shell.windows.push(window);
    }

    fn play_closing(&mut self, id: WindowId) {
        let Some(window) = self.shell.window(id) else {
            return;
        };
        if !self.shell.desktop.animations.enabled
            || !window.drawn()
            || !self.shell.workspaces.shows(window)
        {
            return;
        }
        let now = Instant::now();
        // Where it shows: spread out in the overview, when it is.
        let shown = window.pose(now);
        let from = self
            .shell
            .overview
            .as_ref()
            .filter(|overview| overview.active)
            .and_then(|overview| overview.pose(id, now, shown))
            .unwrap_or(shown);
        let rate = window
            .motion
            .map(|going| going.rate(now, window.target_pose()));
        let under = self
            .shell
            .windows
            .iter()
            .skip_while(|window| window.id != id)
            .skip(1)
            .find(|window| window.drawn())
            .map(|window| window.id);
        let kept_out = self.shell.kept_out().contains(&id);
        let modal = window.modal();
        let Some(snapshot) = self.backend.gpu_mut().snapshot(&mut self.shell, id) else {
            return;
        };
        // A modal dialog goes as it came.
        let to = if modal {
            from.shrunk()
        } else {
            Pose { alpha: 0.0, ..from }
        };
        if let Some(motion) = self.shell.motion(Kind::Close, from, Some(to)) {
            self.shell.closing.push(Closing {
                snapshot,
                motion: rate.map_or(motion, |rate| motion.carrying(rate, now)),
                under,
                kept_out,
            });
        }
    }

    pub(crate) fn remove_window(&mut self, surface: &WlSurface) {
        let Some(id) = self
            .shell
            .window_by_surface(surface)
            .map(|window| window.id)
        else {
            return;
        };
        self.remember_window_size(id);
        self.play_closing(id);
        let Some(index) = self.shell.windows.iter().position(|window| window.id == id) else {
            return;
        };
        let was_focused = self.focused() == Some(id);
        if self.shell.windows[index].mapped {
            self.notify(WindowChange::Close, id);
        }
        let terminal = self.give_terminal_back(id);
        let Some(index) = self.shell.windows.iter().position(|window| window.id == id) else {
            return;
        };
        let window = self.shell.windows.remove(index);
        self.shell
            .leaving
            .retain(|leaving| leaving.over != Some(id));
        self.overview_forget(id);
        self.switcher_forget(id);
        self.shell.focus_order.retain(|&id| id != window.id);
        if was_focused {
            self.focus_back(terminal);
        }
        self.tidy_workspaces();
    }

    pub(crate) fn toplevel_committed(&mut self, root: &WlSurface) {
        let Some(window) = self
            .shell
            .windows
            .iter()
            .find(|window| window.wl_surface() == root)
        else {
            return;
        };
        window.surface.on_commit();
        let toplevel = window.toplevel().clone();
        let id = window.id;
        let was_mapped = window.mapped;
        if let Some(window) = self.shell.window_mut(id) {
            window.commits += 1;
        }
        if !toplevel.is_initial_configure_sent() {
            // The client picks its own size to start with, unless a rule
            // does, or it opens in a terminal's place.
            self.apply_titlebar_rule(id);
            let in_place_of = self.terminal_to_swallow(id);
            if let Some(window) = self.shell.window_mut(id) {
                window.in_place_of = in_place_of;
            }
            let titlebar = self.shell.window(id).map_or(0, Window::titlebar_height);
            let size = in_place_of
                .and_then(|terminal| self.shell.window(terminal))
                .map(Window::frame)
                .map(|place| Size::from((place.size.w, place.size.h - titlebar)))
                .or_else(|| self.opening_size(id));
            // What a client picking its own size keeps within.
            let bounds = self
                .output_at(self.shell.pointer)
                .map(|output| usable_area(&output).size - Size::from((0, titlebar)));
            toplevel.with_pending_state(|state| {
                state.size = size;
                state.bounds = bounds;
            });
            if let Some(window) = self.shell.window(id) {
                window.tell_tiled();
            }
            toplevel.send_configure();
            return;
        }
        // Glass a window takes on after it opened gives it its own shape.
        if self.shell.window(id).is_some_and(Window::tell_tiled) {
            toplevel.send_pending_configure();
        }
        self.keep_resize_anchor(id);
        self.keep_centred(id);
        let has_buffer = with_renderer_surface_state(root, |surface| surface.buffer().is_some())
            .unwrap_or(false);
        match (was_mapped, has_buffer) {
            (false, true) => self.map(id),
            (true, false) => self.unmap(id),
            _ => {}
        }
        let in_front = self.shell.outputs.iter().any(|output| {
            self.shell
                .covering_in_front(output)
                .is_some_and(|window| window.id == id)
        });
        if in_front {
            self.frame_early(false);
        }
    }

    fn keep_resize_anchor(&mut self, id: WindowId) {
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        let Some((edges, grabbed)) = window.resize_anchor else {
            return;
        };
        window.location = edges.anchored(grabbed, window.frame().size);
        let toplevel = window.toplevel();
        let asked = toplevel
            .with_pending_state(|state| (state.size, state.states.contains(XdgState::Resizing)));
        // A commit for a configure sent before the last one, as a client
        // drawing on while it catches up, is not the size that ends it.
        let taken = toplevel.with_committed_state(|state| {
            state.map(|state| (state.size, state.states.contains(XdgState::Resizing)))
        });
        if taken == Some(asked) && !asked.1 {
            window.resize_anchor = None;
        }
    }

    fn keep_centred(&mut self, id: WindowId) {
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let Some(centred) = window.centred else {
            return;
        };
        // Resized from its edges as a dialog is, it keeps its middle.
        if window.resize_anchor.is_some_and(|(edges, _)| edges.centred) {
            let at = window.location;
            if let Some(window) = self.shell.window_mut(id) {
                window.centred = Some(Centred { at, ..centred });
            }
            return;
        }
        let placed_elsewhere = window.location != centred.at
            || window.tile.is_some()
            || window.fills()
            || window.resize_anchor.is_some();
        if placed_elsewhere || !window.mapped {
            if placed_elsewhere && let Some(window) = self.shell.window_mut(id) {
                window.centred = None;
            }
            return;
        }
        let size = window.frame().size;
        let Some(area) = self
            .output_at(centred.middle.to_f64())
            .map(|output| room_for(window, &output))
        else {
            return;
        };
        let at = Point::from((
            (centred.middle.x - size.w / 2).clamp(
                area.loc.x,
                area.loc.x.max(area.loc.x + area.size.w - size.w),
            ),
            (centred.middle.y - size.h / 2).clamp(
                area.loc.y,
                area.loc.y.max(area.loc.y + area.size.h - size.h),
            ),
        ));
        if let Some(window) = self.shell.window_mut(id) {
            window.location = at;
            window.centred = Some(Centred { at, ..centred });
        }
    }

    fn ask_size(&self, id: WindowId, size: Size<i32, Logical>) {
        if let Some(window) = self.shell.window(id) {
            let toplevel = window.toplevel().clone();
            toplevel.with_pending_state(|state| state.size = Some(size));
            toplevel.send_pending_configure();
        }
    }

    fn map(&mut self, id: WindowId) {
        let pointer = self.shell.pointer;
        let area = self
            .output_at(pointer)
            .zip(self.shell.window(id))
            .map(|(output, window)| room_for(window, &output));
        let parent = self.shell.window(id).and_then(|window| {
            let parent = self
                .shell
                .window_by_surface(&window.parent()?)
                .filter(|parent| parent.mapped)?;
            Some((
                self.place_over(window, parent),
                parent.workspace,
                parent.above,
                parent.sticky,
            ))
        });
        let over_parent = parent.map(|(over, ..)| over);
        let cascaded = area
            .filter(|_| parent.is_none() && self.shell.desktop.behaviour.cascade_windows)
            .and_then(|area| self.cascaded(id, area));
        let active = self.current_workspace();
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        window.mapped = true;
        let opening = !window.placed;
        let mut too_large = None;
        if !window.placed {
            window.placed = true;
            // A dialog goes with its parent, anything else where the user is.
            window.workspace = parent.map_or(active, |(_, workspace, ..)| workspace);
            if let Some((_, _, above, sticky)) = parent {
                window.above = above;
                window.sticky = sticky;
            }
            let filling = window.filling.is_some();
            let size = fitted_in(window, area);
            too_large = (size != window.frame().size)
                .then(|| Size::from((size.w, size.h - window.titlebar_height())));
            window.location = match (over_parent, area) {
                // Over the output it was filled on before it opened.
                _ if filling => window.location,
                (Some(over), _) => over,
                (None, Some(area)) => cascaded.unwrap_or_else(|| centered_on(size, area)),
                (None, None) => Point::default(),
            };
            window.centred =
                (!filling && over_parent.is_none() && cascaded.is_none() && area.is_some()).then(
                    || Centred {
                        at: window.location,
                        middle: window.location + Point::from((size.w / 2, size.h / 2)),
                    },
                );
        }
        if let Some(size) = too_large {
            self.ask_size(id, size);
        }
        if opening && parent.is_none() {
            self.maximize_as_last(id);
            self.apply_window_rule(id);
            self.follow_display(id);
            self.keep_picture_in_picture(id);
            self.swallow_terminal(id);
            self.shell.find_covering();
        }
        // A window made for a drag opens under the pointer.
        if opening {
            self.carry_window();
        }
        if opening && parent.is_some() {
            let appearing = self
                .shell
                .window(id)
                .filter(|window| window.modal())
                .and_then(|window| {
                    let here = window.target_pose();
                    self.shell.motion(Kind::Appear, here.shrunk(), None)
                });
            if let Some(window) = self.shell.window_mut(id) {
                window.set_out(appearing.as_ref());
            }
        }
        self.shell.focus_order.insert(0, id);
        self.notify(WindowChange::Open, id);
        // A window opening is what the user turns to, unless a rule sent it
        // to another workspace.
        let here = self
            .shell
            .window(id)
            .is_some_and(|window| self.shell.workspaces.shows(window));
        if here {
            self.close_overview(None);
            self.focus(Some(id));
        }
        self.tidy_workspaces();
    }

    fn cascaded(&self, id: WindowId, area: Rectangle<i32, Logical>) -> Option<Point<i32, Logical>> {
        let size = self.shell.window(id)?.frame().size;
        let last = self
            .shell
            .windows
            .iter()
            .filter(|window| {
                window.id != id
                    && self.shell.shows(window)
                    && window.parent().is_none()
                    && !window.fitted()
                    && area.to_f64().contains(center(window.frame()))
            })
            .max_by_key(|window| window.id)?;
        let at = last.location + Point::from((CASCADE, CASCADE));
        let fits =
            at.x + size.w <= area.loc.x + area.size.w && at.y + size.h <= area.loc.y + area.size.h;
        Some(if fits { at } else { area.loc })
    }

    fn unmap(&mut self, id: WindowId) {
        self.notify(WindowChange::Close, id);
        let was_focused = self.focused() == Some(id);
        let terminal = self.give_terminal_back(id);
        if let Some(window) = self.shell.window_mut(id) {
            window.mapped = false;
            // Taken up again from the start once it maps again.
            window.activated = false;
            window.in_use = Animated::at(0.0);
        }
        self.overview_forget(id);
        self.switcher_forget(id);
        self.shell.focus_order.retain(|&other| other != id);
        if was_focused {
            self.focus_back(terminal);
        }
        self.tidy_workspaces();
    }

    /// The window in use: it has the keyboard, unless a layer surface took
    /// it for a while.
    pub fn focused(&self) -> Option<WindowId> {
        self.shell
            .windows
            .iter()
            .find(|window| window.mapped && window.activated)
            .map(|window| window.id)
    }

    pub(crate) fn update_keyboard_focus(&mut self) {
        self.count_screen_time();
        self.release_hold();
        if self.locked() {
            let target = self.lock_focus();
            let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
            if keyboard.current_focus() != target {
                keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
            }
            return;
        }
        let pressed = self.layer_focus.clone().filter(|layer| {
            layer.alive()
                && layers::has_buffer(layer.wl_surface())
                && layer.cached_state().keyboard_interactivity != KeyboardInteractivity::None
        });
        self.layer_focus.clone_from(&pressed);
        let target = self
            .exclusive_layer()
            .or(pressed)
            .map(|layer| layer.wl_surface().clone())
            .or_else(|| {
                self.focused()
                    .and_then(|id| self.shell.window(id))
                    .map(|window| window.wl_surface().clone())
            });
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        if keyboard.current_focus() != target {
            keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
        }
    }

    /// The first in the focus order that is shown, on whichever display.
    pub fn front(&self) -> Option<WindowId> {
        self.shell.focus_order.iter().copied().find(|&id| {
            self.shell
                .window(id)
                .is_some_and(|window| self.shell.shows(window))
        })
    }

    pub(crate) fn focus_front(&mut self) {
        let front = self.front();
        self.focus(front);
        if front.is_none() {
            self.focus_desktop_layer();
        }
    }

    fn focus_back(&mut self, terminal: Option<WindowId>) {
        if terminal.is_some() {
            self.focus(terminal);
        } else {
            self.focus_front();
        }
    }

    /// The window used last of those shown on the display named `output`.
    pub fn front_on(&self, output: &str) -> Option<WindowId> {
        self.shell.focus_order.iter().copied().find(|&id| {
            self.shell.window(id).is_some_and(|window| {
                self.shell.shows(window)
                    && self.shell.workspaces.output_of(window.workspace) == Some(output)
            })
        })
    }

    /// Gives a window the keyboard and raises it, with the windows it is the
    /// parent of above it, showing its workspace; none takes the keyboard
    /// from every window. A modal dialog takes the focus meant for the
    /// window it blocks, which comes back from minimized along with it.
    pub fn focus(&mut self, id: Option<WindowId>) {
        if id.is_some() {
            self.end_show_desktop();
        }
        // Turning to a window outside the scratchpad sends it away.
        let outside = id
            .and_then(|id| self.shell.window(id))
            .is_none_or(|window| window.workspace != SCRATCHPAD);
        if outside {
            self.hide_scratchpad(false);
        }
        let previous = self.focused();
        self.layer_focus = None;
        let Some(mut id) = id.map(|id| self.in_terminal_place(id)) else {
            if let Some(previous) = previous {
                self.set_activated(previous, false);
            }
            self.update_keyboard_focus();
            return;
        };
        self.show_workspace_of(id);
        self.heed(id);
        // Bounded, should parents ever be set in a loop.
        for _ in 0..self.shell.windows.len() {
            let Some(dialog) = self.shell.modal_child(id) else {
                break;
            };
            self.unminimize(id);
            id = dialog;
            self.heed(id);
        }
        if previous != Some(id)
            && let Some(previous) = previous
        {
            self.set_activated(previous, false);
        }
        // In use before it comes back, so that the picture it comes back
        // out of the dock as has the shadow it ends with.
        self.set_activated(id, true);
        self.unminimize(id);
        self.raise(id);
        self.shell.focus_order.retain(|&other| other != id);
        self.shell.focus_order.insert(0, id);
        self.update_keyboard_focus();
        self.prioritize(Some(id));
        if previous != Some(id) {
            self.notify(WindowChange::Focus, id);
        }
    }

    pub(crate) fn want_attention(&mut self, id: WindowId) {
        if self.focused() == Some(id) {
            return;
        }
        if let Some(window) = self.shell.window_mut(id).filter(|window| !window.attention) {
            window.attention = true;
            self.queue_frame();
        }
    }

    fn heed(&mut self, id: WindowId) {
        if let Some(window) = self.shell.window_mut(id).filter(|window| window.attention) {
            window.attention = false;
            self.queue_frame();
        }
    }

    fn set_activated(&mut self, id: WindowId, activated: bool) {
        let animations = self.shell.desktop.animations;
        if let Some(window) = self.shell.window_mut(id) {
            let in_use = f64::from(u8::from(activated));
            window.in_use = if window.drawn() && animations.enabled {
                let spring = Spring::QUICK.at_speed(animations.speed);
                window.in_use.toward(in_use, spring, Instant::now())
            } else {
                Animated::at(in_use)
            };
            window.activated = activated;
            window.toplevel().with_pending_state(|state| {
                if activated {
                    state.states.set(XdgState::Activated);
                } else {
                    state.states.unset(XdgState::Activated);
                }
            });
            window.toplevel().send_pending_configure();
        }
    }

    pub(crate) fn family(&self, id: WindowId) -> Vec<WindowId> {
        let mut family = vec![id];
        while let Some(child) = self.shell.windows.iter().find(|window| {
            !family.contains(&window.id)
                && window
                    .parent()
                    .and_then(|parent| self.shell.window_by_surface(&parent))
                    .is_some_and(|parent| family.contains(&parent.id))
        }) {
            family.push(child.id);
        }
        family
    }

    pub(crate) fn raise(&mut self, id: WindowId) {
        let Some(index) = self.shell.windows.iter().position(|window| window.id == id) else {
            return;
        };
        let window = self.shell.windows.remove(index);
        let surface = window.wl_surface().clone();
        self.shell.windows.push(window);
        let children: Vec<WindowId> = self
            .shell
            .windows
            .iter()
            .filter(|child| child.parent().as_ref() == Some(&surface))
            .map(|child| child.id)
            .collect();
        for child in children {
            self.raise(child);
        }
        self.keep_above_on_top();
    }

    pub fn close(&self, id: WindowId) {
        if let Some(window) = self.shell.window(id) {
            window.toplevel().send_close();
        }
    }

    pub fn move_to(&mut self, id: WindowId, location: Point<i32, Logical>) {
        if let Some(window) = self.shell.window_mut(id) {
            window.location = location;
            window.resize_anchor = None;
        }
    }

    /// Asks the client for a frame of this size, titlebar included, held within
    /// what it allows.
    pub fn resize(&mut self, id: WindowId, size: Size<i32, Logical>) {
        let narrowest = Titlebar::minimum_width(&self.shell.desktop.look);
        if let Some(window) = self.shell.window(id) {
            let size = window.bounded_size(
                (size.w, (size.h - window.titlebar_height()).max(1)).into(),
                narrowest,
            );
            window
                .toplevel()
                .with_pending_state(|state| state.size = Some(size));
            window.toplevel().send_pending_configure();
        }
    }

    pub(crate) fn docked(&self, id: WindowId) -> Option<Pose> {
        let window = self.shell.window(id)?;
        let rest = window.rest_pose();
        if window.fullscreen() {
            return Some(Pose { alpha: 0.0, ..rest });
        }
        if let Some(icon) = self.icon_box(window) {
            return Some(rest.iconified(icon));
        }
        let output = self.output_at(center(window.frame()))?;
        Some(rest.docked(output_area(&output)))
    }

    fn unminimize(&mut self, id: WindowId) {
        if !self.shell.window(id).is_some_and(|window| window.minimized) {
            return;
        }
        if self.turn_back(id) {
            if let Some(window) = self.shell.window_mut(id) {
                window.minimized = false;
            }
            return;
        }
        let now = Instant::now();
        let (from, lamp) = match self.shell.window(id) {
            Some(window) if window.motion.is_some() => (Some(window.pose(now)), None),
            _ => (self.docked(id), self.lamp(id)),
        };
        let kind = if lamp.is_some() {
            Kind::Unbend
        } else {
            Kind::Restore
        };
        let motion = from.and_then(|from| self.shell.motion(kind, from, None));
        if let Some(window) = self.shell.window_mut(id) {
            window.minimized = false;
            window.lamp = lamp.filter(|_| motion.is_some());
            window.set_out(motion.as_ref());
        }
    }

    fn lamp(&mut self, id: WindowId) -> Option<Lamp> {
        let animations = self.shell.desktop.animations;
        if !animations.enabled
            || animations.reduced
            || animations.minimize != MinimizeEffect::MagicLamp
        {
            return None;
        }
        let window = self.shell.window(id)?;
        let icon = self.icon_box(window)?;
        if window.motion.is_some() || window.fullscreen() || !Lamp::bends_into(window.frame(), icon)
        {
            return None;
        }
        let target = window.rest_pose().iconified(icon).frame;
        let snapshot = self.backend.gpu_mut().snapshot(&mut self.shell, id)?;
        Some(Lamp::new(snapshot, target))
    }

    fn turn_back(&mut self, id: WindowId) -> bool {
        let Some(window) = self.shell.window_mut(id) else {
            return false;
        };
        let here = window.rest_pose();
        window.lamp.is_some()
            && window
                .motion
                .as_mut()
                .is_some_and(|motion| motion.turn_back(here, Instant::now()))
    }

    pub fn set_minimized(&mut self, id: WindowId, minimized: bool) {
        if !minimized {
            self.unminimize(id);
            return;
        }
        let Some(window) = self.shell.window(id) else {
            return;
        };
        if window.minimized {
            return;
        }
        let from = window.drawn().then(|| window.pose(Instant::now()));
        self.take_preview(id);
        if !self.turn_back(id) {
            let lamp = from.and_then(|_| self.lamp(id));
            let kind = if lamp.is_some() {
                Kind::Bend
            } else {
                Kind::Minimize
            };
            let motion = from
                .zip(self.docked(id))
                .and_then(|(from, to)| self.shell.motion(kind, from, Some(to)));
            if let Some(window) = self.shell.window_mut(id) {
                window.lamp = lamp.filter(|_| motion.is_some());
                window.set_out(motion.as_ref());
            }
        }
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        window.minimized = true;
        self.overview_forget(id);
        let was_focused = self.focused() == Some(id);
        self.shell.focus_order.retain(|&other| other != id);
        self.shell.focus_order.push(id);
        if was_focused {
            self.set_activated(id, false);
            self.focus_front();
        }
    }

    pub(crate) fn reshape(&mut self, id: WindowId) {
        let Some(window) = self.shell.window(id).filter(|window| window.drawn()) else {
            return;
        };
        let from = window.pose(Instant::now());
        let titlebar = window.titlebar_height();
        let motion = self.shell.motion(Kind::Reshape, from, None);
        // Taken before the client is asked for the new size, as it shows.
        let before = motion
            .and_then(|_| self.backend.gpu_mut().snapshot(&mut self.shell, id))
            .map(|snapshot| Reshaped::new(snapshot, titlebar));
        if let Some(window) = self.shell.window_mut(id) {
            window.set_out(motion.as_ref());
            window.reshaped = before;
        }
    }

    pub fn set_maximized(&mut self, id: WindowId, maximized: bool) {
        if self.maximizing_tiles(id) {
            let Some(window) = self.shell.window(id) else {
                return;
            };
            if maximized {
                let from = window.tile.filter(|tile| *tile != Tile::FULL);
                if let Some(output) = self.output_at(center(window.frame())) {
                    self.tile(id, &output, Tile::FULL);
                }
                if let Some(window) = self.shell.window_mut(id) {
                    window.maximized_from = from;
                }
                return;
            }
            if window.tile == Some(Tile::FULL) {
                if !self.back_to_tile(id) {
                    self.untile(id);
                }
                return;
            }
        }
        if !maximized && self.back_to_tile(id) {
            return;
        }
        self.reshape(id);
        let Some(frame) = self.shell.window(id).map(Window::frame) else {
            return;
        };
        let output = self.output_at(center(frame));
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        if maximized && let Some(tile) = window.tile.take() {
            window.maximized_from = Some(tile);
        }
        let fullscreen = window.fullscreen();
        window.tell_maximized(maximized);
        match output {
            Some(output) if maximized => self.fill(id, &output),
            _ if !fullscreen => self.leave_fill(id),
            _ => self.configure(id),
        }
    }

    fn back_to_tile(&mut self, id: WindowId) -> bool {
        let back = self
            .shell
            .window_mut(id)
            .and_then(|window| Some((window.maximized_from.take()?, window.filling.clone()?)));
        let Some((tile, output)) = back else {
            return false;
        };
        self.tile(id, &output, tile);
        true
    }

    fn maximizing_tiles(&self, id: WindowId) -> bool {
        let behaviour = &self.shell.desktop.behaviour;
        behaviour.edge_tiling
            && behaviour.tile_gaps != TileGaps::default()
            && self
                .shell
                .window(id)
                .is_some_and(|window| !window.fullscreen())
    }

    pub(crate) fn maximize_on(&mut self, id: WindowId, output: &Output) {
        self.reshape(id);
        let Some(window) = self.shell.window(id) else {
            return;
        };
        window
            .toplevel()
            .with_pending_state(|state| state.states.set(XdgState::Maximized));
        self.fill(id, output);
    }

    pub(crate) fn tile(&mut self, id: WindowId, output: &Output, tile: Tile) {
        self.reshape(id);
        let gaps = self.shell.desktop.behaviour.tile_gaps;
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        window.tile = Some(tile);
        window.maximized_from = None;
        // Kept apart, it is drawn as a window on its own, not squared
        // against the others.
        window.gapped = gaps != TileGaps::default();
        window.tell_maximized(tile == Tile::FULL);
        // Told so even with glass of its own: some clients take the size
        // asked of them only while tiled.
        window.tell_tiled();
        self.fill(id, output);
    }

    pub(crate) fn untile(&mut self, id: WindowId) {
        if self
            .shell
            .window(id)
            .is_some_and(|window| window.tile.is_some())
        {
            self.reshape(id);
            self.leave_fill(id);
        }
    }

    pub(crate) fn keep_tiles(&mut self, ids: &[WindowId]) {
        let gaps = self.shell.desktop.behaviour.tile_gaps;
        for &id in ids {
            let Some(window) = self.shell.window_mut(id) else {
                continue;
            };
            let (Some(_), Some(output)) = (window.tile, window.filling.clone()) else {
                continue;
            };
            window.tile = Some(Tile::at(window.asked_frame(), usable_area(&output), gaps));
        }
    }

    pub(crate) fn retile(&mut self) {
        let tiled: Vec<(WindowId, Output, Tile)> = self
            .shell
            .windows
            .iter()
            .filter_map(|window| Some((window.id, window.filling.clone()?, window.tile?)))
            .collect();
        for (id, output, tile) in tiled {
            self.tile(id, &output, tile);
        }
    }

    pub fn set_fullscreen(&mut self, id: WindowId, fullscreen: bool) {
        self.set_fullscreen_on(id, fullscreen, None);
    }

    pub(crate) fn set_fullscreen_on(
        &mut self,
        id: WindowId,
        fullscreen: bool,
        on: Option<&Output>,
    ) {
        let Some(window) = self.shell.window(id) else {
            return;
        };
        // Toolkits ask for what a window is already with each change of
        // state, maximizing too: answered as it is, without moving it.
        let staying = window.fullscreen() == fullscreen
            && (!fullscreen || on.is_none_or(|on| window.filling.as_ref() == Some(on)));
        if staying {
            window.toplevel().send_configure();
            return;
        }
        // Taken before fullscreen hides the titlebar the frame counts.
        let frame = window.frame();
        let mapped = window.mapped;
        let output = on.cloned().or_else(|| self.output_at(center(frame)));
        self.reshape(id);
        let Some(window) = self.shell.window(id) else {
            return;
        };
        window.toplevel().with_pending_state(|state| {
            if fullscreen {
                state.states.set(XdgState::Fullscreen);
            } else {
                state.states.unset(XdgState::Fullscreen);
            }
        });
        // Out of fullscreen, a window tiled at an edge goes back to its tile.
        let fills = self
            .shell
            .window(id)
            .is_some_and(|window| window.fills() || window.tile.is_some());
        match output {
            Some(output) if fills => {
                if mapped && let Some(window) = self.shell.window_mut(id) {
                    window.restore.get_or_insert(frame);
                }
                self.fill(id, &output);
            }
            _ => self.leave_fill(id),
        }
    }

    pub(crate) fn fill(&mut self, id: WindowId, output: &Output) {
        let gaps = self.shell.desktop.behaviour.tile_gaps;
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        let area = match window.tile {
            _ if window.fullscreen() => output_area(output),
            Some(tile) if !window.maximized() => tile.area(usable_area(output), gaps),
            _ => usable_area(output),
        };
        // Filled before it opened, it has no frame of its own to go back to.
        if window.mapped {
            window.restore.get_or_insert(window.frame());
        }
        window.filling = Some(output.clone());
        window.location = area.loc;
        window.resize_anchor = None;
        let size: Size<i32, Logical> = (area.size.w, area.size.h - window.titlebar_height()).into();
        window
            .toplevel()
            .with_pending_state(|state| state.size = Some(size));
        window.toplevel().send_pending_configure();
    }

    pub(crate) fn refit(&mut self, id: WindowId, output: &Output) {
        if self.shell.window(id).is_some_and(Window::resizing) {
            return;
        }
        let frame = self.shell.window(id).map(Window::frame);
        self.fill(id, output);
        if self.shell.window(id).map(Window::frame) != frame {
            self.reshape(id);
        }
    }

    pub(crate) fn leave_fill(&mut self, id: WindowId) {
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        let filled = window.filling.take().is_some();
        window.gapped = false;
        window.maximized_from = None;
        if window.tile.take().is_some() {
            window.tell_maximized(false);
            window.tell_tiled();
        }
        match window.restore.take() {
            Some(restore) => {
                window.location = restore.loc;
                window.resize_anchor = None;
                let size: Size<i32, Logical> =
                    (restore.size.w, restore.size.h - window.titlebar_height()).into();
                window
                    .toplevel()
                    .with_pending_state(|state| state.size = Some(size));
            }
            // Filled since before it opened: its client picks its size.
            None if filled => window
                .toplevel()
                .with_pending_state(|state| state.size = None),
            None => {}
        }
        window.toplevel().send_pending_configure();
    }

    fn configure(&self, id: WindowId) {
        if let Some(window) = self.shell.window(id) {
            window.toplevel().send_pending_configure();
        }
    }

    pub fn output_at(&self, point: Point<f64, Logical>) -> Option<Output> {
        self.shell
            .outputs
            .iter()
            .find(|output| output_area(output).to_f64().contains(point))
            .or_else(|| self.shell.outputs.first())
            .cloned()
    }

    /// The titlebar button at a point in the layout.
    pub fn titlebar_button_under(
        &self,
        point: Point<f64, Logical>,
    ) -> Option<(WindowId, WindowButton)> {
        let (id, None) = self.window_under(point)? else {
            return None;
        };
        let window = self.shell.window(id)?;
        let local = point - window.location.to_f64();
        Titlebar::button_at(
            &self.shell.desktop.look,
            window.frame().size.w,
            local.x,
            local.y,
        )
        .map(|button| (id, button))
    }

    pub fn activate_button(&mut self, id: WindowId, button: WindowButton) {
        match button {
            WindowButton::Close => self.close(id),
            WindowButton::Maximize => {
                let maximized = self.shell.window(id).is_some_and(Window::looks_maximized);
                self.set_maximized(id, !maximized);
            }
            WindowButton::Minimize => self.set_minimized(id, true),
        }
    }

    /// The window at a point in the layout, and the surface of it there, if
    /// the point is not on its titlebar.
    pub fn window_under(
        &self,
        point: Point<f64, Logical>,
    ) -> Option<(WindowId, Option<SurfaceHit>)> {
        // A window carried by a drag is not what the drag is over.
        let carried = self.carried_window();
        let glass = self.scratchpad_glass_at(point);
        self.shell
            .windows
            .iter()
            .rev()
            .filter(|window| {
                self.shell.shows(window)
                    && Some(window.id) != carried
                    && (!glass || window.workspace == SCRATCHPAD)
            })
            .find_map(|window| {
                if let Some(hit) = crate::render::surface_under(window, point) {
                    return Some((window.id, Some(hit)));
                }
                (window.titlebar_height() > 0
                    && Rectangle::new(
                        window.location,
                        (window.frame().size.w, window.titlebar_height()).into(),
                    )
                    .to_f64()
                    .contains(point))
                .then_some((window.id, None))
            })
    }
}
