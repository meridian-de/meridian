//! The video crate's compute shaders are kept compiled beside their sources in
//! `shaders`, so the published crate builds without the shader tools. This
//! fails when a shader source or compiler output differs from the checked-in
//! SPIR-V; `MERIDIAN_WRITE_PROGRAMS=1` compiles them again.

use std::{fs, path::PathBuf};

use meridian_glsl::Stage;

const SHADERS: [(&str, &str, bool); 5] = [
    ("convert", "convert", false),
    ("convert_ten", "convert", true),
    ("deltas", "deltas", false),
    ("deltas_ten", "deltas", true),
    ("to_rgb", "to_rgb", false),
];

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn the_kept_shaders_match_their_compiled_sources() {
    let shaders_dir = manifest().join("shaders");
    let out = tempfile::tempdir().expect("temp dir created");
    let write_files = std::env::var_os("MERIDIAN_WRITE_PROGRAMS").is_some();

    for (name, file, ten_bits) in SHADERS {
        let mut source = fs::read_to_string(shaders_dir.join(format!("{file}.comp")))
            .unwrap_or_else(|error| panic!("{file}.comp: {error}"));
        if ten_bits {
            source = source.replacen("#version 450\n", "#version 450\n#define TEN_BITS\n", 1);
        }
        let compiled_path = meridian_glsl::compile(&source, Stage::Compute, name, out.path())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let compiled = fs::read(&compiled_path).expect("compiled SPIR-V read");
        let kept_path = shaders_dir.join(format!("{name}.comp.spv"));
        if write_files && fs::read(&kept_path).ok().as_deref() != Some(compiled.as_slice()) {
            fs::write(&kept_path, &compiled).expect("compiled SPIR-V written");
        }
        let kept = fs::read(&kept_path).unwrap_or_else(|error| {
            panic!(
                "{} missing ({error}): run this test with MERIDIAN_WRITE_PROGRAMS=1",
                kept_path.display()
            )
        });
        assert_eq!(
            kept, compiled,
            "{name}.comp.spv differs from compiled {file}.comp: run this test with \
             MERIDIAN_WRITE_PROGRAMS=1"
        );
    }
}
