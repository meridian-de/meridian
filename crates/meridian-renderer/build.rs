//! The renderer's shaders: each program put together from the pieces in
//! `src/shaders`, carried over to Vulkan's GLSL and compiled to SPIR-V,
//! with a parameter struct that fills its uniform block.

use std::{env, fs, path::PathBuf};

use meridian_glsl::programs::{self, Program, defined, pixel, texture};

const PROGRAMS: [Program; 29] = [
    texture("rounded_texture", "rounded_texture.frag"),
    defined(
        texture("rounded_texture_converted", "rounded_texture.frag"),
        &["CONVERT"],
    ),
    pixel("rounded_rect", "rounded_rect.frag"),
    pixel("box_shadow", "box_shadow.frag"),
    texture("premultiply", "premultiply.frag"),
    texture("symbolic", "symbolic.frag"),
    pixel("spinner", "spinner.frag"),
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
];

fn main() {
    let shaders =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets the manifest dir"))
            .join("src/shaders");
    let out =
        PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets the out dir")).join("shaders");
    let modules = programs::build(&PROGRAMS, &[&shaders], &[], &out)
        .unwrap_or_else(|error| panic!("{error}"));
    let code = format!("// Made by build.rs from src/shaders.\n\n{modules}");
    fs::write(out.join("programs.rs"), code).expect("the programs can be written");
}
