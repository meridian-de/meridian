//! Which outputs surfaces show on, and the scale and transform to draw them
//! at: `wl_surface.enter` and leave, the preferred buffer scale and transform,
//! and wp-fractional-scale for scales between whole ones.

use smithay::{
    desktop::{PopupManager, layer_map_for_output},
    input::pointer::CursorImageStatus,
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Rectangle},
    wayland::{
        compositor::{
            TraversalAction, send_surface_state, with_states, with_surface_tree_downward,
        },
        fractional_scale::{FractionalScaleHandler, with_fractional_scale},
    },
};

use crate::{color::management, scene, shell::output_area, state::State, window::Window};

fn tell_shown(window: &Window, output: &Output, overlap: Option<Rectangle<i32, Logical>>) {
    let root = window.wl_surface();
    scene::shown_on(output, overlap, root);
    for (popup, location) in PopupManager::popups_for_surface(root) {
        let overlap = overlap.map(|overlap| Rectangle::new(overlap.loc - location, overlap.size));
        scene::shown_on(output, overlap, popup.wl_surface());
    }
}

impl State {
    pub(crate) fn tell_outputs(&self) {
        let outputs = &self.shell.outputs;
        for window in &self.shell.windows {
            let frame = window.frame();
            let origin = window.content_origin() - window.geometry().loc;
            let mut largest: Option<(&Output, i32)> = None;
            for output in outputs {
                let overlap = output_area(output)
                    .intersection(frame)
                    .filter(|_| self.shell.shows(window));
                let Some(overlap) = overlap else {
                    tell_shown(window, output, None);
                    continue;
                };
                tell_shown(
                    window,
                    output,
                    Some(Rectangle::new(overlap.loc - origin, overlap.size)),
                );
                let area = overlap.size.w * overlap.size.h;
                if largest.is_none_or(|(_, most)| area > most) {
                    largest = Some((output, area));
                }
            }
            let output = largest
                .map(|(output, _)| output)
                .or_else(|| self.output_of(frame.loc.to_f64()));
            if let Some(output) = output {
                tell_scale(window.wl_surface(), output);
                for (popup, _) in PopupManager::popups_for_surface(window.wl_surface()) {
                    tell_scale(popup.wl_surface(), output);
                }
            }
        }
        for output in outputs {
            for layer in layer_map_for_output(output).layers() {
                tell_scale(layer.wl_surface(), output);
                for (popup, _) in PopupManager::popups_for_surface(layer.wl_surface()) {
                    tell_scale(popup.wl_surface(), output);
                }
            }
            if let Some(surface) = self
                .shell
                .locked
                .as_ref()
                .and_then(|locked| locked.surface_on(output))
            {
                tell_scale(surface, output);
            }
        }
        if let Some(output) = self.output_of(self.shell.pointer) {
            if let CursorImageStatus::Surface(surface) = &self.shell.cursor.status {
                tell_scale(surface, output);
            }
            if let Some(icon) = &self.shell.drag_icon {
                tell_scale(&icon.surface, output);
            }
        }
        for placed in self.shell.method_popups() {
            if let Some(output) = self.output_of(placed.place.loc.to_f64()) {
                tell_scale(&placed.popup.surface, output);
            }
        }
    }

    fn output_of(
        &self,
        point: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) -> Option<&Output> {
        let outputs = &self.shell.outputs;
        outputs
            .iter()
            .find(|output| output_area(output).to_f64().contains(point))
            .or_else(|| outputs.first())
    }
}

fn tell_scale(surface: &WlSurface, output: &Output) {
    let scale = output.current_scale();
    let transform = output.current_transform();
    with_surface_tree_downward(
        surface,
        (),
        |_, _, ()| TraversalAction::DoChildren(()),
        |surface, states, ()| {
            send_surface_state(surface, states, scale.integer_scale(), transform);
            management::shown_on(states, output);
            with_fractional_scale(states, |fractional| {
                fractional.set_preferred_scale(scale.fractional_scale());
            });
        },
        |_, _, ()| true,
    );
}

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        if let Some(output) = self.output_of(self.shell.pointer) {
            let scale = output.current_scale().fractional_scale();
            with_states(&surface, |states| {
                with_fractional_scale(states, |fractional| {
                    fractional.set_preferred_scale(scale);
                });
            });
        }
    }
}
