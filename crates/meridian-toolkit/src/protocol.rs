//! Meridian's protocols, as clients speak them: `meridian_canvas_v1` at
//! the root.

pub use meridian_protocols::{
    canvas::client::*, haptics::client as haptics, layout::client as layout,
};
