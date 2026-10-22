//! The compositor's shaders: each program put together from the pieces in
//! `src/render/shaders`, carried over to Vulkan's GLSL and compiled to
//! SPIR-V, with a parameter struct that fills its uniform block.

use std::{env, fmt::Write as _, fs, path::PathBuf};

use meridian_glsl::{Stage, Ty, Uniform};

/// Pixels either side of a pixel that a shadow's blur takes in at most:
/// three deviations of the widest look, at the largest scale it is baked
/// at.
const MOST_REACH: i32 = 72;
/// The blur's weights go four to a vec4, two layers at two distances.
const WEIGHTS: i32 = MOST_REACH / 2 + 1;

const PIECES: [(&str, &str); 9] = [
    ("//_SAMPLED_", "sampled.glsl"),
    ("//_SHAPE_", "shape.glsl"),
    ("//_DEBUG_", "debug.glsl"),
    ("//_COVERAGE_", "coverage.glsl"),
    ("//_GAUSS_", "gauss.glsl"),
    ("//_ERFC_", "erfc.glsl"),
    ("//_LIGHT_", "light.glsl"),
    ("//_DITHER_", "dither.glsl"),
    ("//_COLOR_", "color.glsl"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Texture,
    Pixel,
}

#[derive(Clone, Copy)]
struct Program {
    name: &'static str,
    file: &'static str,
    kind: Kind,
    defines: &'static [&'static str],
}

const fn texture(name: &'static str, file: &'static str) -> Program {
    Program {
        name,
        file,
        kind: Kind::Texture,
        defines: &[],
    }
}

const fn pixel(name: &'static str, file: &'static str) -> Program {
    Program {
        name,
        file,
        kind: Kind::Pixel,
        defines: &[],
    }
}

const fn defined(program: Program, defines: &'static [&'static str]) -> Program {
    Program { defines, ..program }
}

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

fn shader_dir() -> PathBuf {
    PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets the manifest dir"))
        .join("src/render/shaders")
}

fn read(file: &str) -> String {
    let path = shader_dir().join(file);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn spliced(file: &str) -> String {
    PIECES
        .iter()
        .fold(read(file), |source, (mark, piece)| {
            source.replace(mark, &read(piece))
        })
        .replace("MOST_REACH_VALUE", &MOST_REACH.to_string())
        .replace("WEIGHTS_VALUE", &WEIGHTS.to_string())
}

fn defining<'a>(defines: impl IntoIterator<Item = &'a str>) -> String {
    defines
        .into_iter()
        .fold(String::new(), |mut lines, define| {
            let _ = writeln!(lines, "#define {define}");
            lines
        })
}

fn vulkan(program: &Program) -> String {
    let defines = defining(program.defines.iter().copied().chain(["DEBUG_FLAGS"]));
    let source = spliced(program.file);
    match program.kind {
        Kind::Texture => source.replace("//_DEFINES_", &defines),
        Kind::Pixel => format!("#version 100\n{defines}{source}"),
    }
}

fn rust_type(ty: Ty) -> &'static str {
    match ty {
        Ty::Float => "f32",
        Ty::Vec2 => "[f32; 2]",
        Ty::Vec3 => "[f32; 3]",
        Ty::Vec4 => "[f32; 4]",
        Ty::Mat3 => "[[f32; 3]; 3]",
    }
}

fn module(program: &Program, uniforms: &[Uniform], size: u32, out: &str, same_as: bool) -> String {
    let name = program.name;
    let sampled = program.kind == Kind::Texture;
    let mut code = format!(
        "pub mod {name} {{\n\
         \x20   pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {{\n\
         \x20       name: \"{name}\",\n\
         \x20       spirv: include_bytes!(\"{out}/{name}.frag.spv\"),\n\
         \x20       sampled: {sampled},\n\
         \x20       params: {size},\n\
         \x20   }};\n\n"
    );
    if same_as {
        code.push_str("}\n\n");
        return code;
    }
    // The standard library gives no arrays longer than 32 a default.
    let arrays = uniforms.iter().any(|uniform| uniform.length.is_some());
    let derived = if arrays {
        "Debug, Clone, Copy, PartialEq"
    } else {
        "Debug, Clone, Copy, Default, PartialEq"
    };
    let _ = write!(code, "    #[derive({derived})]\n    pub struct Params {{\n");
    let ty = |uniform: &Uniform| match uniform.length {
        Some(length) => format!("[{}; {length}]", rust_type(uniform.ty)),
        None => rust_type(uniform.ty).to_owned(),
    };
    for uniform in uniforms {
        let _ = writeln!(code, "        pub {}: {},", uniform.name, ty(uniform));
    }
    code.push_str("    }\n\n");
    if arrays {
        code.push_str(
            "    impl Default for Params {\n        fn default() -> Self {\n            Self {\n",
        );
        for uniform in uniforms {
            let zero = match (uniform.length, uniform.ty) {
                (Some(length), _) => format!("[[0.0; 4]; {length}]"),
                (None, Ty::Float) => "0.0".to_owned(),
                (None, Ty::Vec2) => "[0.0; 2]".to_owned(),
                (None, Ty::Vec3) => "[0.0; 3]".to_owned(),
                (None, Ty::Vec4) => "[0.0; 4]".to_owned(),
                (None, Ty::Mat3) => "[[0.0; 3]; 3]".to_owned(),
            };
            let _ = writeln!(code, "                {}: {zero},", uniform.name);
        }
        code.push_str("            }\n        }\n    }\n\n");
    }
    let _ = write!(
        code,
        "    impl meridian_vulkan::Params for Params {{\n\
         \x20       const SIZE: usize = {size};\n\n\
         \x20       fn write(&self, block: &mut [u8]) {{\n"
    );
    if uniforms.is_empty() {
        code.push_str("            let _ = block;\n");
    }
    for uniform in uniforms {
        let line = match uniform.ty {
            _ if uniform.length.is_some() => format!(
                "for (at, value) in self.{}.iter().enumerate() {{ meridian_vulkan::put(block, {} + at * 16, value); }}",
                uniform.name, uniform.offset
            ),
            Ty::Float => format!(
                "meridian_vulkan::put(block, {}, &[self.{}]);",
                uniform.offset, uniform.name
            ),
            Ty::Mat3 => format!(
                "meridian_vulkan::put_mat3(block, {}, &self.{});",
                uniform.offset, uniform.name
            ),
            _ => format!(
                "meridian_vulkan::put(block, {}, &self.{});",
                uniform.offset, uniform.name
            ),
        };
        let _ = writeln!(code, "            {line}");
    }
    code.push_str("        }\n    }\n}\n\n");
    code
}

fn main() {
    let out =
        PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets the out dir")).join("shaders");
    println!("cargo::rerun-if-changed=src/render/shaders");
    let out_name = out.to_str().expect("the out dir is UTF-8");
    let mut code = format!(
        "// Made by build.rs from src/render/shaders.\n\n\
         /// Pixels either side of a pixel that a shadow's blur takes in at most.\n\
         #[cfg(test)]\n\
         pub const MOST_REACH: i32 = {MOST_REACH};\n\n"
    );
    let mut taken: Vec<Vec<Uniform>> = Vec::new();
    for program in &PROGRAMS {
        let name = program.name;
        fs::create_dir_all(&out).expect("the out dir can be made");
        let preprocessed = meridian_glsl::preprocess(
            &vulkan(program),
            Stage::Fragment,
            &format!("{name}.carried"),
            &out,
        )
        .unwrap_or_else(|error| panic!("{error}"));
        let translated = meridian_glsl::translate(&preprocessed)
            .unwrap_or_else(|error| panic!("carrying {name} over to Vulkan: {error}"));
        meridian_glsl::compile(&translated.source, Stage::Fragment, name, &out)
            .unwrap_or_else(|error| panic!("{error}"));
        let same_as = taken.contains(&translated.uniforms);
        code.push_str(&module(
            program,
            &translated.uniforms,
            translated.size,
            out_name,
            same_as,
        ));
        if !same_as {
            taken.push(translated.uniforms);
        }
    }
    let _ = writeln!(
        code,
        "/// Every shader, to make known to the renderer.\n\
         pub const ALL: [&meridian_vulkan::Shader; {}] = [{}];",
        PROGRAMS.len(),
        PROGRAMS
            .iter()
            .map(|program| format!("&{}::SHADER", program.name))
            .collect::<Vec<_>>()
            .join(", ")
    );
    fs::write(out.join("programs.rs"), code).expect("the programs can be written");
}
