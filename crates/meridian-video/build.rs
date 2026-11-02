//! The compute shaders, compiled to SPIR-V and validated.

use std::{env, fs, path::PathBuf};

use meridian_glsl::Stage;

fn main() {
    let out =
        PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets the out dir")).join("shaders");
    println!("cargo::rerun-if-changed=shaders");
    let shaders = [
        ("convert", "convert", false),
        ("convert_ten", "convert", true),
        ("deltas", "deltas", false),
        ("deltas_ten", "deltas", true),
        ("to_rgb", "to_rgb", false),
    ];
    for (name, file, ten_bits) in shaders {
        let mut source = fs::read_to_string(format!("shaders/{file}.comp"))
            .unwrap_or_else(|error| panic!("{file}.comp: {error}"));
        if ten_bits {
            source = source.replacen("#version 450\n", "#version 450\n#define TEN_BITS\n", 1);
        }
        meridian_glsl::compile(&source, Stage::Compute, name, &out)
            .unwrap_or_else(|error| panic!("{error}"));
    }
}
