//! The renderer's geometry, and its transforms as `wl_output` names them.

use wayland_server::protocol::wl_output::Transform as WlTransform;

pub use meridian_renderer::geometry::*;

/// `transform` as `wl_output` names it.
pub fn wl_transform(transform: Transform) -> WlTransform {
    WlTransform::try_from(transform.wire()).unwrap_or(WlTransform::Normal)
}

/// The transform `wl_output` names `transform`.
pub fn of_wl_transform(transform: WlTransform) -> Transform {
    Transform::of_wire(transform.into())
}
