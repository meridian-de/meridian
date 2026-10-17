//! Images in memory that textures are filled from, row by row.

use crate::VulkanError;

/// A row of a texture's staging, to fill with the image's bytes from
/// `offset` on.
#[derive(Debug)]
pub struct Row<'a> {
    pub offset: usize,
    pub bytes: &'a mut [u8],
}

/// An image in memory, as its bytes or as a file holding them.
pub trait Pixels {
    /// Fills every row, the rows in no particular order.
    ///
    /// # Errors
    /// When the image ends before a row does, or cannot be read.
    fn read(&mut self, rows: &mut [Row<'_>]) -> Result<(), VulkanError>;
}

impl Pixels for &[u8] {
    fn read(&mut self, rows: &mut [Row<'_>]) -> Result<(), VulkanError> {
        for row in rows {
            let source = row
                .offset
                .checked_add(row.bytes.len())
                .and_then(|end| self.get(row.offset..end))
                .ok_or(VulkanError::Misuse("the pixels are fewer than the texture"))?;
            row.bytes.copy_from_slice(source);
        }
        Ok(())
    }
}
