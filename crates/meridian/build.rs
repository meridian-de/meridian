//! The compositor's shaders, for both renderers: each program's GLES source
//! put together from the pieces in `src/render/shaders`, and the same
//! carried over to Vulkan and compiled to SPIR-V. Each program gets a
//! parameter struct that sets its GLES uniforms and fills its Vulkan
//! uniform block alike.

use std::{env, fmt::Write as _, fs, path::PathBuf};

use meridian_glsl::{Stage, Ty, Uniform};

/// Pixels either side of a pixel that a shadow's blur takes in at most:
/// three deviations of the widest look, at the largest scale it is baked
/// at.
const MOST_REACH: i32 = 72;

const PIECES: [(&str, &str); 8] = [
    ("//_SAMPLED_", "sampled.glsl"),
    ("//_SHAPE_", "shape.glsl"),
    ("//_DEBUG_", "debug.glsl"),
    ("//_COVERAGE_", "coverage.glsl"),
    ("//_GAUSS_", "gauss.glsl"),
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

const PROGRAMS: [Program; 18] = [
    texture("rounded_texture", "rounded_texture.frag"),
    defined(
        texture("rounded_texture_converted", "rounded_texture.frag"),
        &["CONVERT"],
    ),
    pixel("rounded_rect", "rounded_rect.frag"),
    texture("premultiply", "premultiply.frag"),
    texture("symbolic", "symbolic.frag"),
    pixel("shadow_shape", "shadow_shape.frag"),
    texture("shadow_blur", "shadow_blur.frag"),
    texture("shadow", "shadow.frag"),
    defined(texture("blur_first", "blur_down.frag"), &["FIRST"]),
    texture("blur_down", "blur_down.frag"),
    texture("blur_up", "blur_up.frag"),
    texture("glass", "glass.frag"),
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
}

fn defining<'a>(defines: impl IntoIterator<Item = &'a str>) -> String {
    defines
        .into_iter()
        .fold(String::new(), |mut lines, define| {
            let _ = writeln!(lines, "#define {define}");
            lines
        })
}

fn gles(program: &Program) -> String {
    let source = spliced(program.file);
    match program.kind {
        Kind::Texture => source.replace(
            "//_DEFINES_",
            &format!("{}//_DEFINES_", defining(program.defines.iter().copied())),
        ),
        Kind::Pixel => format!("{}{source}", defining(program.defines.iter().copied())),
    }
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

fn uniform_type(ty: Ty) -> &'static str {
    match ty {
        Ty::Float => "_1f",
        Ty::Vec2 => "_2f",
        Ty::Vec3 => "_3f",
        Ty::Vec4 => "_4f",
        Ty::Mat3 => "Matrix3x3",
    }
}

fn module(
    program: &Program,
    uniforms: &[Uniform],
    size: u32,
    out: &str,
    same_as: Option<&str>,
) -> String {
    let name = program.name;
    let sampled = program.kind == Kind::Texture;
    let mut code = format!(
        "pub mod {name} {{\n\
         \x20   pub const GLES: &str = include_str!(\"{out}/{name}.gles.frag\");\n\n\
         \x20   pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {{\n\
         \x20       name: \"{name}\",\n\
         \x20       spirv: include_bytes!(\"{out}/{name}.frag.spv\"),\n\
         \x20       sampled: {sampled},\n\
         \x20       params: {size},\n\
         \x20   }};\n\n"
    );
    if let Some(earlier) = same_as {
        let _ = writeln!(
            code,
            "    pub type Params = super::{earlier}::Params;\n}}\n"
        );
        return code;
    }
    code.push_str(
        "    #[derive(Debug, Clone, Copy, Default, PartialEq)]\n    pub struct Params {\n",
    );
    for uniform in uniforms {
        let _ = writeln!(
            code,
            "        pub {}: {},",
            uniform.name,
            rust_type(uniform.ty)
        );
    }
    code.push_str("    }\n\n    impl crate::renderer::Uniforms for Params {\n");
    code.push_str("        fn names() -> Vec<smithay::backend::renderer::gles::UniformName<'static>> {\n            vec![\n");
    for uniform in uniforms {
        let _ = writeln!(
            code,
            "                smithay::backend::renderer::gles::UniformName::new(\"{}\", smithay::backend::renderer::gles::UniformType::{}),",
            uniform.name,
            uniform_type(uniform.ty)
        );
    }
    code.push_str("            ]\n        }\n\n");
    code.push_str("        fn uniforms(&self) -> Vec<smithay::backend::renderer::gles::Uniform<'static>> {\n            vec![\n");
    for uniform in uniforms {
        let value = if uniform.ty == Ty::Mat3 {
            format!(
                "smithay::backend::renderer::gles::UniformValue::Matrix3x3 {{ matrices: vec![std::array::from_fn(|at| self.{}[at / 3][at % 3])], transpose: false }}",
                uniform.name
            )
        } else {
            format!("self.{}", uniform.name)
        };
        let _ = writeln!(
            code,
            "                smithay::backend::renderer::gles::Uniform::new(\"{}\", {value}),",
            uniform.name
        );
    }
    code.push_str("            ]\n        }\n    }\n\n");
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
    let mut taken: Vec<(Vec<Uniform>, &str)> = Vec::new();
    for program in &PROGRAMS {
        let name = program.name;
        fs::create_dir_all(&out).expect("the out dir can be made");
        fs::write(out.join(format!("{name}.gles.frag")), gles(program))
            .expect("the GLES source can be written");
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
        let same_as = taken
            .iter()
            .find(|(uniforms, _)| *uniforms == translated.uniforms)
            .map(|&(_, earlier)| earlier);
        code.push_str(&module(
            program,
            &translated.uniforms,
            translated.size,
            out_name,
            same_as,
        ));
        if same_as.is_none() {
            taken.push((translated.uniforms, name));
        }
    }
    fs::write(out.join("programs.rs"), code).expect("the programs can be written");
}
