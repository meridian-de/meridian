//! Pictures drawn on the CPU, as text is: put on the GPU the first time
//! they are drawn, and kept there for as long as they are.

use std::{cell::RefCell, rc::Rc};

use meridian_vulkan::{Renderer, Texture, VulkanError};

use super::Id;
use crate::geometry::{Buffer, Logical, Size, Transform};

/// A picture of straight rows of pixels, `scale` of them to each logical
/// pixel. A changed picture is a new one.
#[derive(Debug, Clone)]
pub struct Pixels(Rc<Picture>);

#[derive(Debug)]
struct Picture {
    id: Id,
    data: Box<[u8]>,
    fourcc: u32,
    size: Size<i32, Buffer>,
    scale: i32,
    texture: RefCell<Option<Texture>>,
}

impl Pixels {
    /// Rows of `size.w` pixels of `fourcc`, packed.
    pub fn new(data: impl Into<Box<[u8]>>, fourcc: u32, size: (i32, i32), scale: i32) -> Self {
        Self(Rc::new(Picture {
            id: Id::new(),
            data: data.into(),
            fourcc,
            size: Size::from(size),
            scale: scale.max(1),
            texture: RefCell::new(None),
        }))
    }

    /// What it is drawn by.
    pub fn id(&self) -> Id {
        self.0.id
    }

    pub fn size(&self) -> Size<i32, Buffer> {
        self.0.size
    }

    pub fn logical_size(&self) -> Size<i32, Logical> {
        self.0.size.to_logical(self.0.scale, Transform::Normal)
    }

    /// Drops any cached GPU texture so it is uploaded again on the next draw.
    pub fn drop_texture(&self) {
        *self.0.texture.borrow_mut() = None;
    }

    /// The picture on the GPU, put there the first time.
    ///
    /// # Errors
    /// When the GPU does not take its format, or has no memory for it.
    pub fn texture(&self, renderer: &mut Renderer) -> Result<Texture, VulkanError> {
        if let Some(texture) = &*self.0.texture.borrow()
            && texture.on(renderer.device())
        {
            return Ok(texture.clone());
        }
        let Picture {
            data, fourcc, size, ..
        } = &*self.0;
        let (width, height) = (size.w.max(0).cast_unsigned(), size.h.max(0).cast_unsigned());
        let stride = data.len() / (height as usize).max(1);
        let texture = renderer.import_memory(data, *fourcc, (width, height), stride, false)?;
        *self.0.texture.borrow_mut() = Some(texture.clone());
        Ok(texture)
    }
}
