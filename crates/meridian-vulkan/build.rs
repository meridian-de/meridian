//! The renderer's own shaders, compiled to SPIR-V and validated.

use std::{env, fs, path::PathBuf};

use meridian_glsl::{FRAGMENT_INTERFACE, PARAMS_BINDING, Stage, TEXTURE_BINDING};

/// Where the renderer's own shaders that sample two textures find the
/// second.
const SECOND_BINDING: u32 = 2;

fn main() {
    let out =
        PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets the out dir")).join("shaders");
    println!("cargo::rerun-if-changed=shaders");
    println!("cargo::rerun-if-changed=tests/shaders");
    let read = |file: &str| {
        fs::read_to_string(format!("shaders/{file}"))
            .unwrap_or_else(|error| panic!("{file}: {error}"))
    };
    let shaders = [
        ("quad", Stage::Vertex, read("quad.vert")),
        (
            "texture",
            Stage::Fragment,
            format!("#version 450\n{FRAGMENT_INTERFACE}{}", read("texture.frag")),
        ),
        ("solid", Stage::Fragment, read("solid.frag")),
        (
            "split",
            Stage::Fragment,
            format!(
                "#version 450\n#define TEXTURE {TEXTURE_BINDING}\n#define PARAMS {PARAMS_BINDING}\n\
                 #define SECOND {SECOND_BINDING}\n{FRAGMENT_INTERFACE}{}",
                read("split.frag")
            ),
        ),
    ];
    for (name, stage, source) in shaders {
        meridian_glsl::compile(&source, stage, name, &out)
            .unwrap_or_else(|error| panic!("{error}"));
    }
    // A GLES shader carried over as the compositor's are, for the tests.
    let preprocessed = meridian_glsl::preprocess(
        &fs::read_to_string("tests/shaders/params.frag").expect("the test shader is there"),
        Stage::Fragment,
        "params.gles",
        &out,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let translated =
        meridian_glsl::translate(&preprocessed).unwrap_or_else(|error| panic!("{error}"));
    meridian_glsl::compile(&translated.source, Stage::Fragment, "params", &out)
        .unwrap_or_else(|error| panic!("{error}"));
    fs::write(
        out.join("bindings.rs"),
        format!(
            "pub const TEXTURE: u32 = {TEXTURE_BINDING};\npub const PARAMS: u32 = {PARAMS_BINDING};\n\
             pub const SECOND: u32 = {SECOND_BINDING};\n"
        ),
    )
    .expect("the bindings can be written");
}
