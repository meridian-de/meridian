//! What an output shows: the renderer's scene, and the elements of
//! clients' surfaces in it.

mod surface;

pub use meridian_renderer::scene::*;
pub use surface::{
    ClientBuffer, bbox, client_buffer, committed, drawn_since, drop_gpu_caches,
    elements as surface_elements, frame_done, hides, id as surface_id, id_of as surface_id_of,
    is_mapped, shown_on, under, upload, view, view_of,
};
