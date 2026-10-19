//! Fragment shaders built with the program, and the parameters each takes.

/// A fragment shader drawing a quad, compiled at build time: its SPIR-V,
/// whether it samples a texture, and how large its uniform block is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shader {
    pub name: &'static str,
    pub spirv: &'static [u8],
    pub sampled: bool,
    /// None when it takes no parameters.
    pub params: usize,
}

/// A shader's parameters, written into its std140 uniform block.
pub trait Params {
    /// Of the block, a whole number of vec4s.
    const SIZE: usize;

    /// Writes the parameters into `block`, `SIZE` bytes.
    fn write(&self, block: &mut [u8]);
}

impl Params for () {
    const SIZE: usize = 0;

    fn write(&self, _: &mut [u8]) {}
}

/// Writes `values` at `offset` of a std140 block.
pub fn put(block: &mut [u8], offset: usize, values: &[f32]) {
    for (at, value) in values.iter().enumerate() {
        let start = offset + at * 4;
        block[start..start + 4].copy_from_slice(&value.to_ne_bytes());
    }
}

/// Writes a 3x3 matrix, columns first, at `offset`: each column takes a
/// vec4's room.
pub fn put_mat3(block: &mut [u8], offset: usize, columns: &[[f32; 3]; 3]) {
    for (at, column) in columns.iter().enumerate() {
        put(block, offset + at * 16, column);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_matrix_takes_a_vec4_per_column() {
        let mut block = [0u8; 48];
        put_mat3(
            &mut block,
            0,
            &[[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]],
        );
        let read = |at: usize| block[at..at + 4].to_vec();
        assert_eq!(read(8), 3.0f32.to_ne_bytes());
        assert_eq!(read(16), 4.0f32.to_ne_bytes());
        assert_eq!(read(40), 9.0f32.to_ne_bytes());
        assert_eq!(read(12), [0; 4], "the padding after a column");
    }
}
