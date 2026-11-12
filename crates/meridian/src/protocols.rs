//! Meridian's own protocols, and a newer presentation-time than
//! wayland-protocols has, as the compositor speaks them.

pub use meridian_protocols::{
    canvas::server as canvas, eis::server as eis, frames::server as frames,
    haptics::server as haptics, hdr::server as hdr, input_capture::server as input_capture,
    layout::server as layout, presentation_time::server as presentation_time,
    shortcuts::server as shortcuts, stream_workspace::server as stream_workspace,
    window_boxes::server as window_boxes, window_icons::server as window_icons,
};
