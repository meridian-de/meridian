//! The renderer's own shaders are kept compiled beside their sources in
//! `shaders`, with the descriptor bindings they are built with, as the
//! published crate builds without the shader tools; the GLES shader the
//! tests carry over is kept compiled in `tests/shaders`. This fails when
//! the sources or the tools changed since they were compiled;
//! `MERIDIAN_WRITE_PROGRAMS=1` compiles them again.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    path::{Path, PathBuf},
};

use meridian_glsl::{FRAGMENT_INTERFACE, PARAMS_BINDING, Stage, TEXTURE_BINDING};

/// Where the renderer's own shaders that sample two textures find the
/// second.
const SECOND_BINDING: u32 = 2;

const HEADER: &str = "// Compiled from shaders by tests/compiled.rs, fingerprint ";

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(file: &str) -> String {
    fs::read_to_string(manifest().join("shaders").join(file)).unwrap()
}

fn sources(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension().is_some_and(|extension| {
                ["vert", "frag", "rs"].contains(&&*extension.to_string_lossy())
            }) && !path.ends_with("bindings.rs")
        })
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, fs::read(&path).unwrap())
        })
        .collect();
    files.sort();
    files
}

fn fingerprint() -> u64 {
    let root = manifest();
    let mut parts = Vec::new();
    for dir in [
        root.join("shaders"),
        root.join("tests/shaders"),
        root.join("../meridian-glsl/src"),
    ] {
        for (name, contents) in sources(&dir) {
            parts.push(name.into_bytes());
            parts.push(contents);
        }
    }
    parts.push(include_bytes!("compiled.rs").to_vec());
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
        let compiled = meridian_glsl::compile(&source, stage, name, out.path())
            .unwrap_or_else(|error| panic!("{error}"));
        fs::copy(
            &compiled,
            root.join("shaders").join(compiled.file_name().unwrap()),
        )
        .unwrap();
    }
    let preprocessed = meridian_glsl::preprocess(
        &fs::read_to_string(root.join("tests/shaders/params.frag")).unwrap(),
        Stage::Fragment,
        "params.gles",
        out.path(),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let translated =
        meridian_glsl::translate(&preprocessed).unwrap_or_else(|error| panic!("{error}"));
    let compiled =
        meridian_glsl::compile(&translated.source, Stage::Fragment, "params", out.path())
            .unwrap_or_else(|error| panic!("{error}"));
    fs::copy(compiled, root.join("tests/shaders/params.frag.spv")).unwrap();
    fs::write(
        root.join("shaders/bindings.rs"),
        format!(
            "{HEADER}{fingerprint:016x}.\n\n\
             pub const TEXTURE: u32 = {TEXTURE_BINDING};\npub const PARAMS: u32 = {PARAMS_BINDING};\n\
             pub const SECOND: u32 = {SECOND_BINDING};\n"
        ),
    )
    .unwrap();
}

#[test]
fn the_kept_shaders_are_compiled_from_their_sources_as_they_are() {
    let fingerprint = fingerprint();
    if std::env::var_os("MERIDIAN_WRITE_PROGRAMS").is_some() {
        write(fingerprint);
    }
    let kept = fs::read_to_string(manifest().join("shaders/bindings.rs")).unwrap();
    let first = kept.lines().next().unwrap_or_default();
    assert_eq!(
        first,
        format!("{HEADER}{fingerprint:016x}."),
        "the shaders changed since they were compiled: run this test with \
         MERIDIAN_WRITE_PROGRAMS=1"
    );
}
