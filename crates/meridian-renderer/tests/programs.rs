//! The renderer's programs are kept compiled in `src/programs`, as the
//! published crate builds without the shader tools: each put together from
//! the pieces in `src/shaders`, carried over to Vulkan's GLSL and compiled
//! to SPIR-V, with a parameter struct that fills its uniform block. This
//! fails when the shaders, the list below or the tools changed since they
//! were compiled; `MERIDIAN_WRITE_PROGRAMS=1` compiles them again.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    path::{Path, PathBuf},
};

use meridian_glsl::programs::{self, Program, defined, pixel, texture};

const PROGRAMS: [Program; 30] = [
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
    texture("turned", "turned.frag"),
];

const KEPT: &str = "src/programs";
const HEADER: &str = "// Compiled from src/shaders by tests/programs.rs, fingerprint ";

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, fs::read(&path).unwrap())
        })
        .collect();
    files.sort();
    files
}

fn fingerprint() -> u64 {
    let root = manifest();
    let mut parts = vec![format!("{PROGRAMS:?}").into_bytes()];
    for dir in [root.join("src/shaders"), root.join("../meridian-glsl/src")] {
        for (name, contents) in files(&dir) {
            parts.push(name.into_bytes());
            parts.push(contents);
        }
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in &parts {
        for &byte in part.iter().chain(&(part.len() as u64).to_le_bytes()) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

fn write(fingerprint: u64) {
    let root = manifest();
    let out = tempfile::tempdir().unwrap();
    let modules = programs::build(&PROGRAMS, &[&root.join("src/shaders")], &[], out.path())
        .unwrap_or_else(|error| panic!("{error}"));
    let kept = root.join(KEPT);
    for (name, _) in files(&kept) {
        fs::remove_file(kept.join(name)).unwrap();
    }
    for program in &PROGRAMS {
        let name = format!("{}.frag.spv", program.name());
        fs::copy(out.path().join(&name), kept.join(&name)).unwrap();
    }
    fs::write(
        kept.join("programs.rs"),
        format!("{HEADER}{fingerprint:016x}.\n\n{modules}"),
    )
    .unwrap();
}

#[test]
fn the_kept_programs_are_compiled_from_the_shaders_as_they_are() {
    let fingerprint = fingerprint();
    if std::env::var_os("MERIDIAN_WRITE_PROGRAMS").is_some() {
        write(fingerprint);
    }
    let kept = fs::read_to_string(manifest().join(KEPT).join("programs.rs")).unwrap();
    let first = kept.lines().next().unwrap_or_default();
    assert_eq!(
        first,
        format!("{HEADER}{fingerprint:016x}."),
        "the shaders changed since they were compiled: run this test with \
         MERIDIAN_WRITE_PROGRAMS=1"
    );
}
