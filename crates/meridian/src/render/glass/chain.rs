//! The blur itself: a picture halved again and again, then doubled back,
//! each pass spreading every texel over its neighbors, so that each halving
//! about doubles how far the blur reaches.

use meridian_vulkan::{Renderer, Texture, VulkanError};
use smithay::{
    backend::allocator::Fourcc,
    utils::{Physical, Size},
};

use crate::{
    renderer::{
        self,
        programs::{blur_down, blur_first, blur_up},
    },
    scene,
};

/// The textures a picture of one size is blurred through. They hold light,
/// in half floats: averaged as encoded, dark and light meeting make a
/// darker middle than the light they add up to, and eight bits band.
#[derive(Debug)]
pub struct Chain {
    levels: Vec<Texture>,
    whole: bool,
    spread: f32,
}

impl Chain {
    /// For pictures `size` large, halved `halvings` times, each pass
    /// spreading `spread` of its usual reach, the blur ending at their size
    /// when `whole`, at half of it otherwise.
    pub fn new(
        renderer: &mut Renderer,
        size: Size<i32, Physical>,
        halvings: u32,
        spread: f32,
        whole: bool,
    ) -> Result<Self, VulkanError> {
        let levels = (u32::from(!whole)..=halvings)
            .map(|level| {
                let size = halved(size, level);
                renderer::texture_of(renderer, Fourcc::Abgr16161616f, (size.w, size.h))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            levels,
            whole,
            spread,
        })
    }

    /// Blurs `picture`, encoded as drawn, into the first level.
    pub fn blur(&mut self, renderer: &mut Renderer, picture: &Texture) -> Result<(), VulkanError> {
        let mut from = picture.clone();
        let down = usize::from(self.whole);
        for (index, level) in self.levels[down..].iter().enumerate() {
            let shader = if index == 0 {
                &blur_first::SHADER
            } else {
                &blur_down::SHADER
            };
            pass(renderer, shader, &from, level, self.spread)?;
            from = level.clone();
        }
        let last = self.levels.len() - 1;
        for level in self.levels[..last].iter().rev() {
            pass(renderer, &blur_up::SHADER, &from, level, self.spread)?;
            from = level.clone();
        }
        Ok(())
    }

    /// The blur, in light.
    pub fn blurred(&self) -> &Texture {
        &self.levels[0]
    }
}

fn halved(size: Size<i32, Physical>, times: u32) -> Size<i32, Physical> {
    let (mut w, mut h) = (size.w.max(1), size.h.max(1));
    for _ in 0..times {
        (w, h) = ((w + 1) / 2, (h + 1) / 2);
    }
    (w, h).into()
}

fn pass(
    renderer: &mut Renderer,
    shader: &'static meridian_vulkan::Shader,
    from: &Texture,
    into: &Texture,
    spread: f32,
) -> Result<(), VulkanError> {
    let (width, height) = from.size();
    scene::pass(
        renderer,
        shader,
        &blur_first::Params {
            texel: [1.0 / width as f32, 1.0 / height as f32],
            spread,
        },
        Some(from),
        into,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halving_rounds_up_and_never_empties() {
        assert_eq!(halved((100, 30).into(), 2), (25, 8).into());
        assert_eq!(halved((5, 5).into(), 6), (1, 1).into());
        assert_eq!(halved((0, 7).into(), 0), (1, 7).into());
    }
}
