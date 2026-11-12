//! The compositor's shaders: each program put together from the pieces in
//! `src/render/shaders`, carried over to Vulkan's GLSL and compiled to
//! SPIR-V, with a parameter struct that fills its uniform block.

use std::{env, fs, path::PathBuf};

use meridian_glsl::programs::{self, Program, defined, pixel, texture};

/// Pixels either side of a pixel that a shadow's blur takes in at most:
/// three deviations of the widest look, at the largest scale it is baked
/// at.
const MOST_REACH: i32 = 72;
/// The blur's weights go four to a vec4, two layers at two distances.
const WEIGHTS: i32 = MOST_REACH / 2 + 1;

const PROGRAMS: [Program; 38] = [
    texture("rounded_texture", "rounded_texture.frag"),
    defined(
        texture("rounded_texture_converted", "rounded_texture.frag"),
        &["CONVERT"],
    ),
    pixel("rounded_rect", "rounded_rect.frag"),
    pixel("box_shadow", "box_shadow.frag"),
    texture("premultiply", "premultiply.frag"),
    texture("symbolic", "symbolic.frag"),
    pixel("shadow_shape", "shadow_shape.frag"),
    pixel("spinner", "spinner.frag"),
    texture("shadow_blur", "shadow_blur.frag"),
    texture("shadow", "shadow.frag"),
    defined(pixel("raster_16", "raster.frag"), &["SEGMENTS 16"]),
    defined(pixel("raster_64", "raster.frag"), &["SEGMENTS 64"]),
    defined(pixel("raster_256", "raster.frag"), &["SEGMENTS 256"]),
    texture("covered", "covered.frag"),
    defined(texture("covered_even_odd", "covered.frag"), &["EVEN_ODD"]),
    defined(texture("glyphs", "glyphs.frag"), &["RUN 32"]),
    defined(
        texture("colr_fill", "colr_fill.frag"),
        &["CLIPS 4", "STOPS 32", "STOP_GROUPS 8"],
    ),
    defined(texture("colr_merge", "colr_merge.frag"), &["CLIPS 4"]),
    texture("masked", "masked.frag"),
    texture("palette", "palette.frag"),
    texture("blocks", "blocks.frag"),
    texture("halved", "halved.frag"),
    defined(texture("halved_first", "halved.frag"), &["FIRST"]),
    texture("gaussian", "gaussian.frag"),
    defined(texture("gaussian_first", "gaussian.frag"), &["FIRST"]),
    texture("filtered", "filtered.frag"),
    defined(texture("filtered_light", "filtered.frag"), &["LIGHT"]),
    defined(texture("blur_first", "blur_down.frag"), &["FIRST"]),
    texture("blur_down", "blur_down.frag"),
    texture("blur_up", "blur_up.frag"),
    texture("glass", "glass.frag"),
    defined(texture("glass_inside", "glass.frag"), &["INSIDE"]),
    texture("lamp", "lamp.frag"),
    defined(texture("lamp_converted", "lamp.frag"), &["CONVERT"]),
    texture("loupe", "loupe.frag"),
    pixel("titlebar", "titlebar.frag"),
    pixel("wallpaper_colors", "wallpaper_colors.frag"),
    texture("wallpaper_picture", "wallpaper_picture.frag"),
];

fn main() {
    let shaders =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets the manifest dir"))
            .join("src/render/shaders");
    let out =
        PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets the out dir")).join("shaders");
    let modules = programs::build(
        &PROGRAMS,
        &[&shaders],
        &[
            ("MOST_REACH_VALUE", &MOST_REACH.to_string()),
            ("WEIGHTS_VALUE", &WEIGHTS.to_string()),
        ],
        &out,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let code = format!(
        "// Made by build.rs from src/render/shaders.\n\n\
         /// Pixels either side of a pixel that a shadow's blur takes in at most.\n\
         #[cfg(test)]\n\
         pub const MOST_REACH: i32 = {MOST_REACH};\n\n\
         {modules}"
    );
    fs::write(out.join("programs.rs"), code).expect("the programs can be written");
}
