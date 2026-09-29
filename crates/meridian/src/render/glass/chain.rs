//! The blur itself: a picture halved again and again, then doubled back,
//! each pass spreading every texel over its neighbors, so that each halving
//! about doubles how far the blur reaches.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Frame, Offscreen, Renderer, Texture,
            gles::{GlesError, GlesRenderer, GlesTexProgram, GlesTexture, Uniform},
        },
    },
    utils::{Physical, Rectangle, Size, Transform},
};

use super::GlassShaders;

/// The textures a picture of one size is blurred through. They hold light,
/// in half floats: averaged as encoded, dark and light meeting make a
/// darker middle than the light they add up to, and eight bits band.
#[derive(Debug)]
pub struct Chain {
    levels: Vec<GlesTexture>,
    whole: bool,
    spread: f32,
}

impl Chain {
    /// For pictures `size` large, halved `halvings` times, each pass
    /// spreading `spread` of its usual reach, the blur ending at their size
    /// when `whole`, at half of it otherwise.
    pub fn new(
        renderer: &mut GlesRenderer,
        size: Size<i32, Physical>,
        halvings: u32,
        spread: f32,
        whole: bool,
    ) -> Result<Self, GlesError> {
        let levels = (u32::from(!whole)..=halvings)
            .map(|level| {
                let size = halved(size, level);
                renderer.create_buffer(Fourcc::Abgr16161616f, (size.w, size.h).into())
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            levels,
            whole,
            spread,
        })
    }

    /// Blurs `picture`, encoded as drawn, into the first level.
    pub fn blur(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: &GlassShaders,
        picture: &GlesTexture,
    ) -> Result<(), GlesError> {
        let mut from = picture.clone();
        let down = usize::from(self.whole);
        for (index, level) in self.levels[down..].iter_mut().enumerate() {
            let program = if index == 0 {
                &shaders.first
            } else {
                &shaders.down
            };
            pass(renderer, program, &from, level, self.spread)?;
            from = level.clone();
        }
        let last = self.levels.len() - 1;
        for level in self.levels[..last].iter_mut().rev() {
            pass(renderer, &shaders.up, &from, level, self.spread)?;
            from = level.clone();
        }
        Ok(())
    }

    /// The blur, in light.
    pub fn blurred(&self) -> &GlesTexture {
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
    renderer: &mut GlesRenderer,
    program: &GlesTexProgram,
    from: &GlesTexture,
    into: &mut GlesTexture,
    spread: f32,
) -> Result<(), GlesError> {
    let source = from.size();
    let size = into.size();
    let whole = Rectangle::from_size(Size::<i32, Physical>::from((size.w, size.h)));
    let mut target = renderer.bind(into)?;
    let mut frame = renderer.render(&mut target, whole.size, Transform::Normal)?;
    frame.clear(Color32F::TRANSPARENT, &[whole])?;
    frame.render_texture_from_to(
        from,
        Rectangle::from_size(source.to_f64()),
        whole,
        &[whole],
        &[],
        Transform::Normal,
        1.0,
        Some(program),
        &[
            Uniform::new("texel", (1.0 / source.w as f32, 1.0 / source.h as f32)),
            Uniform::new("spread", spread),
        ],
    )?;
    let _ = frame.finish()?;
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
