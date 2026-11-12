//! Draws scenes on the GPU through Vulkan: flat lists of rounded
//! rectangles, textures, text, icons, pictures of groups and glass, kept
//! from frame to frame and drawn again only where they changed.

pub mod canvas;
pub mod color;
pub mod color_glyphs;
pub mod face;
pub mod geometry;
pub mod glass;
pub mod gpu;
pub mod icon;
pub mod raster;
pub mod rounded;
pub mod scene;
pub mod shelves;
pub mod strikes;
pub mod svg;
pub mod target;
pub mod text;

use meridian_vulkan::Texture;

/// One thing an output shows.
pub type OutputElement = scene::Element<Texture>;
