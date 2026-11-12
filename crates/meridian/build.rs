//! The compositor's own shaders, beside the renderer's: each program put
//! together from its pieces in `src/render/shaders` and the renderer's
//! `src/shaders`, carried over to Vulkan's GLSL and compiled to SPIR-V,
//! with a parameter struct that fills its uniform block.

use std::{env, fs, path::PathBuf};

use meridian_glsl::programs::{self, Program, defined, pixel, texture};

/// Pixels either side of a pixel that a shadow's blur takes in at most:
/// three deviations of the widest look, at the largest scale it is baked
/// at.
const MOST_REACH: i32 = 72;
/// The blur's weights go four to a vec4, two layers at two distances.
const WEIGHTS: i32 = MOST_REACH / 2 + 1;

const PROGRAMS: [Program; 9] = [
    pixel("shadow_shape", "shadow_shape.frag"),
    texture("shadow_blur", "shadow_blur.frag"),
    texture("shadow", "shadow.frag"),
    texture("lamp", "lamp.frag"),
    defined(texture("lamp_converted", "lamp.frag"), &["CONVERT"]),
    texture("loupe", "loupe.frag"),
    pixel("titlebar", "titlebar.frag"),
    pixel("wallpaper_colors", "wallpaper_colors.frag"),
    texture("wallpaper_picture", "wallpaper_picture.frag"),
];

fn main() {
    let manifest =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets the manifest dir"));
    let shaders = manifest.join("src/render/shaders");
    let pieces = manifest.join("../meridian-renderer/src/shaders");
    let out =
        PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets the out dir")).join("shaders");
    let modules = programs::build(
        &PROGRAMS,
        &[&shaders, &pieces],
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
