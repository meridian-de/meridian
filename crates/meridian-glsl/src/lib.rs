//! Shaders built with the program, not on the user's machine: GLSL compiled
//! to SPIR-V by the reference compiler and checked by the reference
//! validator, so a broken shader fails at build time instead of runtime.
//!
//! The GLES shaders are carried over to Vulkan here as they are: each one
//! preprocessed for its variant, its loose uniforms gathered into one
//! uniform block with a std140 layout spelled out member by member, which
//! the compiler checks.

pub mod programs;

use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The descriptor binding of the texture a shader samples.
pub const TEXTURE_BINDING: u32 = 0;
/// The descriptor binding of a shader's uniform block.
pub const PARAMS_BINDING: u32 = 1;

/// What every fragment shader drawing a quad gets from the vertex shader
/// and the push constants, and what it writes. The push constants are laid
/// out as `Standard` in meridian-vulkan has them: the vertex shader's two
/// matrices take the first 48 bytes.
pub const FRAGMENT_INTERFACE: &str = "\
layout(location = 0) in vec2 v_coords;
layout(location = 0) out vec4 frag_color;
layout(push_constant) uniform Standard {
    layout(offset = 48) float alpha;
    float tint;
    float simple_corners;
    float dither_step;
};
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Fragment,
    Compute,
}

impl Stage {
    fn extension(self) -> &'static str {
        match self {
            Self::Vertex => "vert",
            Self::Fragment => "frag",
            Self::Compute => "comp",
        }
    }
}

/// The types a carried-over shader's uniforms come in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ty {
    Float,
    Vec2,
    Vec3,
    Vec4,
    Mat3,
}

impl Ty {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "float" => Self::Float,
            "vec2" => Self::Vec2,
            "vec3" => Self::Vec3,
            "vec4" => Self::Vec4,
            "mat3" => Self::Mat3,
            _ => return None,
        })
    }

    pub fn glsl(self) -> &'static str {
        match self {
            Self::Float => "float",
            Self::Vec2 => "vec2",
            Self::Vec3 => "vec3",
            Self::Vec4 => "vec4",
            Self::Mat3 => "mat3",
        }
    }

    /// Its alignment and size in a std140 block; a matrix is three columns
    /// each laid out as a vec4.
    pub fn std140(self) -> (u32, u32) {
        match self {
            Self::Float => (4, 4),
            Self::Vec2 => (8, 8),
            Self::Vec3 => (16, 12),
            Self::Vec4 => (16, 16),
            Self::Mat3 => (16, 48),
        }
    }
}

/// A uniform of a carried-over shader, where it is in the uniform block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uniform {
    pub ty: Ty,
    pub name: String,
    pub offset: u32,
    /// How many there are, for an array: only of vec4, whose stride in a
    /// std140 block is its size.
    pub length: Option<u32>,
}

/// Why a shader was not built.
#[derive(Debug, thiserror::Error)]
pub enum ShaderError {
    #[error("reading {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{file} is in none of {dirs:?}")]
    Missing { file: String, dirs: Vec<PathBuf> },
    #[error("writing {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("running {program} for {what}: {source}")]
    Run {
        program: String,
        what: String,
        #[source]
        source: std::io::Error,
    },
    /// The tool's own messages, as it printed them.
    #[error("{what}:\n{said}")]
    Refused { what: String, said: String },
    #[error("{path} preprocessed is not UTF-8")]
    NotText { path: PathBuf },
    /// A declaration [`translate`] does not carry over, with its line.
    #[error("{what}: {line}")]
    NotCarried { what: &'static str, line: String },
    #[error("carrying {program} over to Vulkan: {source}")]
    Carrying {
        program: String,
        #[source]
        source: Box<ShaderError>,
    },
}

/// A GLES shader as Vulkan takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translated {
    pub source: String,
    pub uniforms: Vec<Uniform>,
    /// Of the uniform block, a whole number of vec4s.
    pub size: u32,
}

fn run(command: &mut Command, what: &str) -> Result<Vec<u8>, ShaderError> {
    let output = command.output().map_err(|source| ShaderError::Run {
        program: command.get_program().to_string_lossy().into_owned(),
        what: what.to_owned(),
        source,
    })?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(ShaderError::Refused {
            what: what.to_owned(),
            said: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        })
    }
}

fn written(source: &str, stage: Stage, name: &str, dir: &Path) -> Result<PathBuf, ShaderError> {
    fs::create_dir_all(dir).map_err(|source| ShaderError::Write {
        path: dir.to_owned(),
        source,
    })?;
    let path = dir.join(format!("{name}.{}", stage.extension()));
    fs::write(&path, source).map_err(|source| ShaderError::Write {
        path: path.clone(),
        source,
    })?;
    Ok(path)
}

/// `source` compiled for Vulkan 1.3 and validated: the SPIR-V file, left
/// in `dir` beside the source, where the compiler's messages point.
///
/// # Errors
/// The compiler's or the validator's messages, when either refuses it, or
/// when either is not installed.
pub fn compile(source: &str, stage: Stage, name: &str, dir: &Path) -> Result<PathBuf, ShaderError> {
    let path = written(source, stage, name, dir)?;
    let binary = path.with_extension(format!("{}.spv", stage.extension()));
    run(
        Command::new("glslangValidator")
            .args(["-V", "--target-env", "vulkan1.3", "-o"])
            .arg(&binary)
            .arg(&path),
        &format!("compiling {}", path.display()),
    )?;
    run(
        Command::new("spirv-val")
            .args(["--target-env", "vulkan1.3"])
            .arg(&binary),
        &format!("validating {}", binary.display()),
    )?;
    Ok(binary)
}

/// `source` with its preprocessor directives carried out, as the compiler
/// would read it.
///
/// # Errors
/// The preprocessor's messages.
pub fn preprocess(
    source: &str,
    stage: Stage,
    name: &str,
    dir: &Path,
) -> Result<String, ShaderError> {
    let path = written(source, stage, name, dir)?;
    let output = run(
        Command::new("glslangValidator").arg("-E").arg(&path),
        &format!("preprocessing {}", path.display()),
    )?;
    String::from_utf8(output).map_err(|_| ShaderError::NotText { path })
}

fn renamed(line: &str, rename: impl Fn(&str) -> Option<&'static str>) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find(|c: char| c.is_ascii_alphabetic() || c == '_') {
        let (before, from) = rest.split_at(start);
        // A digit run before it makes it part of a number, as in 1e5.
        let in_number = before.ends_with(|c: char| c.is_ascii_digit() || c == '.');
        let end = from
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(from.len());
        let (word, after) = from.split_at(end);
        out.push_str(before);
        match rename(word) {
            Some(new) if !in_number => out.push_str(new),
            _ => out.push_str(word),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A preprocessed GLES 100 fragment shader as a Vulkan one: the texture at
/// `TEXTURE_BINDING`, alpha and tint from the push constants, every other
/// uniform in a std140 block at `PARAMS_BINDING`.
///
/// # Errors
/// When the shader declares something this does not carry over: an array
/// of anything but vec4, several on one line, a uniform of another type,
/// an extension.
pub fn translate(preprocessed: &str) -> Result<Translated, ShaderError> {
    let refused = |what, line: &str| ShaderError::NotCarried {
        what,
        line: line.to_owned(),
    };
    let mut uniforms = Vec::new();
    let mut offset = 0u32;
    let mut body = String::new();
    for line in preprocessed.lines() {
        let words: Vec<&str> = line
            .trim()
            .trim_end_matches(';')
            .split_whitespace()
            .collect();
        match words.as_slice() {
            // The interface declares these.
            ["#version", "100"]
            | ["varying", "vec2", "v_coords"]
            | [
                "uniform",
                "float",
                "alpha" | "tint" | "simple_corners" | "dither_step",
            ] => continue,
            ["uniform", "sampler2D", "tex"] => {
                let _ = writeln!(
                    body,
                    "layout(set = 0, binding = {TEXTURE_BINDING}) uniform sampler2D tex;"
                );
                continue;
            }
            ["uniform", ty, declared] if line.trim().ends_with(';') => {
                let ty = Ty::parse(ty)
                    .ok_or_else(|| refused("a uniform of a type not carried over", line))?;
                let (name, length) = match declared.split_once('[') {
                    Some((name, rest)) => {
                        let length = rest
                            .strip_suffix(']')
                            .and_then(|length| length.parse::<u32>().ok())
                            .filter(|&length| length > 0 && ty == Ty::Vec4)
                            .ok_or_else(|| refused("an array this does not carry over", line))?;
                        (name, Some(length))
                    }
                    None => (*declared, None),
                };
                if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    return Err(refused("a uniform this does not carry over", line));
                }
                let (align, size) = ty.std140();
                offset = offset.next_multiple_of(align);
                uniforms.push(Uniform {
                    ty,
                    name: name.to_owned(),
                    offset,
                    length,
                });
                offset += size * length.unwrap_or(1);
                continue;
            }
            ["uniform", ..] => return Err(refused("a uniform this does not carry over", line)),
            [directive, ..] if directive.starts_with("#extension") => {
                return Err(refused("an extension", line));
            }
            _ => {}
        }
        body.push_str(&renamed(line, |word| match word {
            "texture2D" => Some("texture"),
            "gl_FragColor" => Some("frag_color"),
            _ => None,
        }));
        body.push('\n');
    }
    let mut source = format!("#version 450\n{FRAGMENT_INTERFACE}");
    if !uniforms.is_empty() {
        let _ = writeln!(
            source,
            "layout(std140, set = 0, binding = {PARAMS_BINDING}) uniform Params {{"
        );
        for uniform in &uniforms {
            let length = uniform
                .length
                .map_or_else(String::new, |length| format!("[{length}]"));
            let _ = writeln!(
                source,
                "    layout(offset = {}) {} {}{length};",
                uniform.offset,
                uniform.ty.glsl(),
                uniform.name
            );
        }
        source.push_str("};\n");
    }
    source.push_str(&body);
    Ok(Translated {
        source,
        uniforms,
        size: offset.next_multiple_of(16),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniforms_are_laid_out_as_std140() {
        let translated = translate(
            "#version 100\nuniform float a;\nuniform vec3 b;\nuniform vec2 c;\nuniform mat3 d;\nuniform float e;\n",
        )
        .unwrap();
        let offsets: Vec<(&str, u32)> = translated
            .uniforms
            .iter()
            .map(|uniform| (uniform.name.as_str(), uniform.offset))
            .collect();
        assert_eq!(
            offsets,
            [("a", 0), ("b", 16), ("c", 32), ("d", 48), ("e", 96)]
        );
        assert_eq!(translated.size, 112);
    }

    #[test]
    fn the_standard_inputs_come_from_the_interface() {
        let translated = translate(
            "#version 100\nprecision highp float;\nuniform sampler2D tex;\nuniform float alpha;\nvarying vec2 v_coords;\nvoid main() { gl_FragColor = texture2D(tex, v_coords) * alpha; }\n",
        )
        .unwrap();
        assert!(translated.uniforms.is_empty());
        assert!(
            translated
                .source
                .contains("binding = 0) uniform sampler2D tex;")
        );
        assert!(
            translated
                .source
                .contains("frag_color = texture(tex, v_coords) * alpha;")
        );
        assert!(!translated.source.contains("varying"));
        assert!(!translated.source.contains("uniform float alpha"));
    }

    #[test]
    fn only_whole_identifiers_are_renamed() {
        let line = renamed("my_texture2D(texture2D(t), 1e5) gl_FragColorx", |word| {
            (word == "texture2D").then_some("texture")
        });
        assert_eq!(line, "my_texture2D(texture(t), 1e5) gl_FragColorx");
    }

    #[test]
    fn an_array_of_vec4_takes_a_vec4_each() {
        let translated =
            translate("#version 100\nuniform float a;\nuniform vec4 lines[3];\nuniform float b;\n")
                .unwrap();
        let laid: Vec<(&str, u32, Option<u32>)> = translated
            .uniforms
            .iter()
            .map(|uniform| (uniform.name.as_str(), uniform.offset, uniform.length))
            .collect();
        assert_eq!(
            laid,
            [("a", 0, None), ("lines", 16, Some(3)), ("b", 64, None)]
        );
        assert!(
            translated
                .source
                .contains("layout(offset = 16) vec4 lines[3];")
        );
        assert_eq!(translated.size, 80);
    }

    #[test]
    fn an_array_of_anything_else_is_refused() {
        assert!(translate("uniform float weights[4];\n").is_err());
        assert!(translate("uniform vec4 colors[];\n").is_err());
    }
}
