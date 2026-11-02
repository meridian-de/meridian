//! The compute shaders, compiled to SPIR-V and validated.

use std::{env, fs, path::PathBuf};

use meridian_glsl::Stage;

fn main() {
    let out =
        PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets the out dir")).join("shaders");
    println!("cargo::rerun-if-changed=shaders");
    for name in ["convert", "deltas", "to_rgb"] {
        let source = fs::read_to_string(format!("shaders/{name}.comp"))
            .unwrap_or_else(|error| panic!("{name}.comp: {error}"));
        meridian_glsl::compile(&source, Stage::Compute, name, &out)
            .unwrap_or_else(|error| panic!("{error}"));
    }
}
