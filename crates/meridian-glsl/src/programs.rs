//! A crate's fragment programs, each put together from its source and the
//! pieces it marks, carried over to Vulkan and compiled, with the Rust
//! module that draws with it: its SPIR-V and a parameter struct that fills
//! its uniform block.
//!
//! A line `//_NAME_` in a source stands for the piece `name.glsl`, read
//! from the first of the directories that has it; a mark with no such file
//! is left as the comment it is.

use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use crate::{ShaderError, Stage, Ty, Uniform};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Texture,
    Pixel,
}

/// A fragment program: a source file, made into a variant by its defines.
#[derive(Debug, Clone, Copy)]
pub struct Program {
    name: &'static str,
    file: &'static str,
    kind: Kind,
    defines: &'static [&'static str],
}

impl Program {
    /// Its name, which its SPIR-V file and module are named after.
    pub const fn name(&self) -> &'static str {
        self.name
    }
}

/// A program `name` that draws a texture, from `file`.
pub const fn texture(name: &'static str, file: &'static str) -> Program {
    Program {
        name,
        file,
        kind: Kind::Texture,
        defines: &[],
    }
}

/// A program `name` that draws a shape from nothing, from `file`.
pub const fn pixel(name: &'static str, file: &'static str) -> Program {
    Program {
        name,
        file,
        kind: Kind::Pixel,
        defines: &[],
    }
}

/// `program` with `defines` in front of its source.
pub const fn defined(program: Program, defines: &'static [&'static str]) -> Program {
    Program { defines, ..program }
}

struct Sources<'a> {
    dirs: &'a [&'a Path],
    values: &'a [(&'a str, &'a str)],
}

impl Sources<'_> {
    fn find(&self, file: &str) -> Option<PathBuf> {
        self.dirs
            .iter()
            .map(|dir| dir.join(file))
            .find(|path| path.is_file())
    }

    fn spliced(&self, file: &str) -> Result<String, ShaderError> {
        let path = self.find(file).ok_or_else(|| ShaderError::Missing {
            file: file.to_owned(),
            dirs: self.dirs.iter().map(|dir| dir.to_path_buf()).collect(),
        })?;
        let mut source = String::new();
        for line in read(&path)?.split_inclusive('\n') {
            let piece = line
                .trim()
                .strip_prefix("//_")
                .and_then(|mark| mark.strip_suffix('_'))
                .filter(|name| name.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
                .map(|name| format!("{}.glsl", name.to_ascii_lowercase()))
                .filter(|piece| self.find(piece).is_some());
            match piece {
                Some(piece) => source.push_str(&line.replace(line.trim(), &self.spliced(&piece)?)),
                None => source.push_str(line),
            }
        }
        Ok(source)
    }

    fn vulkan(&self, program: &Program) -> Result<String, ShaderError> {
        let defines = program.defines.iter().copied().chain(["DEBUG_FLAGS"]).fold(
            String::new(),
            |mut lines, define| {
                let _ = writeln!(lines, "#define {define}");
                lines
            },
        );
        let source = self
            .values
            .iter()
            .fold(self.spliced(program.file)?, |source, (name, value)| {
                source.replace(name, value)
            });
        Ok(match program.kind {
            Kind::Texture => source.replace("//_DEFINES_", &defines),
            Kind::Pixel => format!("#version 100\n{defines}{source}"),
        })
    }
}

fn read(path: &Path) -> Result<String, ShaderError> {
    fs::read_to_string(path).map_err(|source| ShaderError::Read {
        path: path.to_owned(),
        source,
    })
}

/// Each of `programs` compiled into `out`, and the Rust code of their
/// modules and of `ALL`, which lists every one, to be put in `out` too: it
/// includes the SPIR-V from beside it. Their files and pieces are
/// read from the first of `dirs` that has each, with each of `values` put
/// in place of its name.
///
/// # Errors
/// When a file is missing, or a program is not carried over or compiled.
pub fn build(
    programs: &[Program],
    dirs: &[&Path],
    values: &[(&str, &str)],
    out: &Path,
) -> Result<String, ShaderError> {
    for dir in dirs {
        println!("cargo::rerun-if-changed={}", dir.display());
    }
    let sources = Sources { dirs, values };
    let mut code = String::new();
    let mut taken: Vec<Vec<Uniform>> = Vec::new();
    for program in programs {
        let name = program.name;
        let preprocessed = crate::preprocess(
            &sources.vulkan(program)?,
            Stage::Fragment,
            &format!("{name}.carried"),
            out,
        )?;
        let translated =
            crate::translate(&preprocessed).map_err(|source| ShaderError::Carrying {
                program: name.to_owned(),
                source: Box::new(source),
            })?;
        crate::compile(&translated.source, Stage::Fragment, name, out)?;
        let same_as = taken.contains(&translated.uniforms);
        code.push_str(&module(
            program,
            &translated.uniforms,
            translated.size,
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
        programs.len(),
        programs
            .iter()
            .map(|program| format!("&{}::SHADER", program.name))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(code)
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

fn module(program: &Program, uniforms: &[Uniform], size: u32, same_as: bool) -> String {
    let name = program.name;
    let sampled = program.kind == Kind::Texture;
    let mut code = format!(
        "pub mod {name} {{\n\
         \x20   pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {{\n\
         \x20       name: \"{name}\",\n\
         \x20       spirv: include_bytes!(\"{name}.frag.spv\"),\n\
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_are_spliced_where_marked_and_in_each_other() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        fs::write(
            first.path().join("main.frag"),
            "a\n  //_OUTER_\n//_NONE_\nb\n",
        )
        .unwrap();
        fs::write(second.path().join("outer.glsl"), "outer\n//_INNER_\n").unwrap();
        fs::write(second.path().join("inner.glsl"), "inner\n").unwrap();
        fs::write(first.path().join("inner.glsl"), "inner first\n").unwrap();
        let sources = Sources {
            dirs: &[first.path(), second.path()],
            values: &[],
        };
        assert_eq!(
            sources.spliced("main.frag").unwrap(),
            "a\n  outer\ninner first\n\n\n//_NONE_\nb\n"
        );
    }
}
