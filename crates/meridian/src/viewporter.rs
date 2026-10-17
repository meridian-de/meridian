//! viewporter: the part of its buffer a surface shows, and the size it
//! shows it at.

use smithay::{
    reexports::{
        wayland_protocols::wp::viewporter::server::{
            wp_viewport::{self, WpViewport},
            wp_viewporter::{self, WpViewporter},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Rectangle, Size},
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{Cacheable, CompositorHandler, SurfaceData, with_states},
    },
};

use crate::{
    extension::{attach, attached},
    state::State,
};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpViewporter, _>(VERSION, Viewporter);
}

/// A surface's crop and scale, from its commit on.
#[derive(Debug, Default, Clone, Copy)]
pub struct Viewport {
    /// The part of the buffer shown, in surface coordinates.
    pub src: Option<Rectangle<f64, Logical>>,
    pub dst: Option<Size<i32, Logical>>,
}

impl Viewport {
    /// The size the surface shows at, when its viewport says.
    pub fn size(&self) -> Option<Size<i32, Logical>> {
        self.dst.or_else(|| {
            self.src
                .map(|src| Size::from((src.size.w as i32, src.size.h as i32)))
        })
    }
}

impl Cacheable for Viewport {
    fn commit(&mut self, _display: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _display: &DisplayHandle) {
        *into = self;
    }
}

/// A surface's viewport as its state was last applied.
pub fn viewport_of(states: &SurfaceData) -> Viewport {
    *states.cached_state.get::<Viewport>().current()
}

/// Checks a surface's viewport as its state is applied, `buffer` the size
/// its buffer is in surface coordinates while it has one.
pub fn check(states: &SurfaceData, buffer: Option<Size<i32, Logical>>) {
    let Some(object) = attached::<WpViewport>(states) else {
        return;
    };
    let viewport = viewport_of(states);
    let fractional = viewport
        .src
        .is_some_and(|src| src.size.w.fract() != 0.0 || src.size.h.fract() != 0.0);
    if viewport.dst.is_none() && fractional {
        object.post_error(
            wp_viewport::Error::BadSize,
            "the source size is not whole and no destination size is set",
        );
        return;
    }
    let (Some(buffer), Some(src)) = (buffer, viewport.src) else {
        return;
    };
    let area = Rectangle::from_size(buffer.to_f64());
    if !area.contains_rect(src) {
        object.post_error(
            wp_viewport::Error::OutOfBuffer,
            format!(
                "the source {}x{} at {},{} reaches past the buffer's {}x{}",
                src.size.w, src.size.h, src.loc.x, src.loc.y, buffer.w, buffer.h
            ),
        );
    }
}

#[derive(Debug)]
struct Viewporter;

impl GlobalDispatch2<WpViewporter, State> for Viewporter {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpViewporter>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Viewporter);
    }
}

impl Dispatch2<WpViewporter, State> for Viewporter {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpViewporter,
        request: wp_viewporter::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_viewporter::Request::GetViewport { id, surface } = request else {
            return;
        };
        let object = data_init.init(id, Viewing(surface.clone()));
        if !attach(&surface, &object) {
            resource.post_error(
                wp_viewporter::Error::ViewportExists,
                "the surface has a viewport",
            );
        }
    }
}

#[derive(Debug)]
struct Viewing(WlSurface);

impl Viewing {
    fn change(&self, change: impl FnOnce(&mut Viewport)) {
        with_states(&self.0, |states| {
            change(states.cached_state.get::<Viewport>().pending());
        });
    }
}

impl Dispatch2<WpViewport, State> for Viewing {
    fn request(
        &self,
        state: &mut State,
        client: &Client,
        resource: &WpViewport,
        request: wp_viewport::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            // Uncropped and unscaled from the next commit; destroying the
            // viewport after its surface is no error.
            wp_viewport::Request::Destroy if self.0.is_alive() => {
                self.change(|viewport| *viewport = Viewport::default());
            }
            wp_viewport::Request::Destroy => {}
            _ if !self.0.is_alive() => {
                resource.post_error(wp_viewport::Error::NoSurface, "the surface was destroyed");
            }
            wp_viewport::Request::SetSource {
                x,
                y,
                width,
                height,
            } => {
                #[expect(
                    clippy::float_cmp,
                    reason = "-1 is exact in the protocol's fixed point"
                )]
                let unset = [x, y, width, height] == [-1.0; 4];
                if !unset && (x < 0.0 || y < 0.0 || width <= 0.0 || height <= 0.0) {
                    resource.post_error(
                        wp_viewport::Error::BadValue,
                        format!("the source {width}x{height} at {x},{y} is no rectangle"),
                    );
                    return;
                }
                let src = (!unset).then(|| Rectangle::new((x, y).into(), (width, height).into()));
                self.change(|viewport| viewport.src = src);
            }
            wp_viewport::Request::SetDestination { width, height } => {
                let unset = (width, height) == (-1, -1);
                if !unset && (width <= 0 || height <= 0) {
                    resource.post_error(
                        wp_viewport::Error::BadValue,
                        format!("the destination {width}x{height} is no size"),
                    );
                    return;
                }
                // An X11 client scaled by Xwayland gives sizes in its own
                // pixels; however small, a surface stays 1x1 at least.
                let scale = state.client_compositor_state(client).client_scale();
                let dst = (!unset).then(|| {
                    let logical = |length: i32| ((f64::from(length) / scale).round() as i32).max(1);
                    Size::from((logical(width), logical(height)))
                });
                self.change(|viewport| viewport.dst = dst);
            }
            _ => {}
        }
    }
}
