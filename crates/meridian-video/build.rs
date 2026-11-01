//! The compute shaders, from WGSL into the SPIR-V Vulkan takes.

use std::{env, fs, path::PathBuf};

fn main() {
    for name in ["convert", "to_rgb"] {
        compile(name);
    }
}

fn compile(name: &str) {
    let source = format!("shaders/{name}.wgsl");
    println!("cargo::rerun-if-changed={source}");
    let text = fs::read_to_string(&source).expect("the shader is readable");
    let module = naga::front::wgsl::parse_str(&text)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&text)));
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::IMMEDIATES,
    )
    .validate(&module)
    .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&text)));
    let options = naga::back::spv::Options {
        lang_version: (1, 3),
        ..Default::default()
    };
    let words = naga::back::spv::write_vec(&module, &info, &options, None)
        .expect("the shader turns into SPIR-V");
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    fs::write(out.join(format!("{name}.spv")), bytes).expect("the SPIR-V is written");
}
