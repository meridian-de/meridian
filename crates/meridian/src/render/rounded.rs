//! Shapes with rounded corners: client surfaces cut to a window's corners,
//! textures, and rectangles of one color, all smooth at the edge.

use glam::{Affine2, Mat3, Vec2};
use smithay::{
    backend::renderer::{
        Texture,
        element::{
            Element, Id, Kind, RenderElement, UnderlyingStorage,
            surface::{WaylandSurfaceRenderElement, WaylandSurfaceTexture},
            texture::TextureRenderElement,
        },
        gles::{
            GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, GlesTexture,
            Uniform, UniformName, UniformType, UniformValue,
        },
        utils::{CommitCounter, DamageSet, OpaqueRegions},
    },
    utils::{Buffer, Logical, Physical, Rectangle, Scale, Size, Transform, user_data::UserDataMap},
};

use super::spliced;
use crate::color::Conversion;

/// The programs the elements here draw with, compiled once per renderer.
#[derive(Debug, Clone)]
pub struct Shaders {
    texture: GlesTexProgram,
    converted: GlesTexProgram,
    rect: GlesPixelProgram,
}

impl Shaders {
    /// The texture program that converts colors, for what smithay draws.
    pub fn converted(&self) -> &GlesTexProgram {
        &self.converted
    }

    /// # Errors
    /// When the GPU driver refuses a shader.
    pub fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let shape = [
            UniformName::new("shape_size", UniformType::_2f),
            UniformName::new("radii", UniformType::_4f),
        ];
        let rounded = [
            UniformName::new("to_shape", UniformType::Matrix3x3),
            shape[0].clone(),
            shape[1].clone(),
        ];
        let source = spliced(include_str!("shaders/rounded_texture.frag"));
        let texture = renderer.compile_custom_texture_shader(&source, &rounded)?;
        let converted = renderer.compile_custom_texture_shader(
            source.replace("//_DEFINES_", "#define CONVERT\n//_DEFINES_"),
            &[
                rounded.as_slice(),
                &[
                    UniformName::new("tf", UniformType::_1f),
                    UniformName::new("tf_power", UniformType::_1f),
                    UniformName::new("source_lum", UniformType::_3f),
                    UniformName::new("output_lum", UniformType::_3f),
                    UniformName::new("to_output", UniformType::Matrix3x3),
                ],
            ]
            .concat(),
        )?;
        let rect = renderer.compile_custom_pixel_shader(
            spliced(include_str!("shaders/rounded_rect.frag")),
            &[
                UniformName::new("color", UniformType::_4f),
                shape[0].clone(),
                shape[1].clone(),
                UniformName::new("hollow", UniformType::_1f),
                UniformName::new("inset", UniformType::_4f),
                UniformName::new("inner_radii", UniformType::_4f),
            ],
        )?;
        Ok(Self {
            texture,
            converted,
            rect,
        })
    }
}

/// How far each corner is rounded.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Radii {
    pub top_left: f64,
    pub top_right: f64,
    pub bottom_right: f64,
    pub bottom_left: f64,
}

impl Radii {
    pub fn all(radius: f64) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    pub fn bottom(radius: f64) -> Self {
        Self {
            bottom_right: radius,
            bottom_left: radius,
            ..Self::default()
        }
    }

    pub fn scaled(self, scale: f64) -> Self {
        Self {
            top_left: self.top_left * scale,
            top_right: self.top_right * scale,
            bottom_right: self.bottom_right * scale,
            bottom_left: self.bottom_left * scale,
        }
    }

    fn is_square(&self) -> bool {
        self.largest() <= 0.0
    }

    fn largest(&self) -> f64 {
        self.top_left
            .max(self.top_right)
            .max(self.bottom_right)
            .max(self.bottom_left)
    }

    fn uniform(&self) -> [f32; 4] {
        [
            self.top_left as f32,
            self.top_right as f32,
            self.bottom_right as f32,
            self.bottom_left as f32,
        ]
    }

    fn corners(&self, shape: Rectangle<i32, Physical>) -> Vec<Rectangle<i32, Physical>> {
        let (x, y, w, h) = (shape.loc.x, shape.loc.y, shape.size.w, shape.size.h);
        // The shader takes no corner past half the shape's shorter side.
        let most = f64::from(w.min(h)) / 2.0;
        let square = |radius: f64, left: bool, top: bool| {
            let side = radius.min(most).ceil() as i32;
            (side > 0).then(|| {
                Rectangle::new(
                    (
                        if left { x } else { x + w - side },
                        if top { y } else { y + h - side },
                    )
                        .into(),
                    (side, side).into(),
                )
            })
        };
        [
            square(self.top_left, true, true),
            square(self.top_right, false, true),
            square(self.bottom_right, false, false),
            square(self.bottom_left, true, false),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// A client surface drawn only inside a rounded shape.
#[derive(Debug)]
pub struct RoundedSurface {
    inner: WaylandSurfaceRenderElement<GlesRenderer>,
    program: GlesTexProgram,
    conversion: Option<Conversion>,
    shape: Rectangle<f64, Physical>,
    radii: Radii,
    in_place: bool,
}

impl RoundedSurface {
    pub fn new(
        inner: WaylandSurfaceRenderElement<GlesRenderer>,
        shaders: &Shaders,
        shape: Rectangle<f64, Physical>,
        radii: Radii,
        in_place: bool,
        conversion: Option<Conversion>,
    ) -> Self {
        let program = if conversion.is_some() {
            &shaders.converted
        } else {
            &shaders.texture
        };
        Self {
            inner,
            program: program.clone(),
            conversion,
            shape,
            radii,
            in_place,
        }
    }

    fn rounded(&self) -> bool {
        !self.radii.is_square()
    }

    fn shaded(&self) -> bool {
        self.rounded() || self.conversion.is_some()
    }
}

impl Element for RoundedSurface {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        if !self.in_place {
            return OpaqueRegions::default();
        }
        let regions = self.inner.opaque_regions(scale);
        if !self.rounded() {
            return regions;
        }
        let origin = self.geometry(scale).loc;
        let mut shape = self.shape.to_i32_round();
        shape.loc -= origin;
        Rectangle::subtract_rects_many(regions, self.radii.corners(shape))
            .into_iter()
            .collect()
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl RenderElement<GlesRenderer> for RoundedSurface {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let WaylandSurfaceTexture::Texture(texture) = self.inner.texture() else {
            return self
                .inner
                .draw(frame, src, dst, damage, opaque_regions, cache);
        };
        if !self.shaded() {
            return self
                .inner
                .draw(frame, src, dst, damage, opaque_regions, cache);
        }
        let to_shape = texture_to_shape(src, dst, texture.size(), self.transform(), self.shape);
        let mut uniforms = vec![
            Uniform::new(
                "to_shape",
                UniformValue::Matrix3x3 {
                    matrices: vec![to_shape.to_cols_array()],
                    transpose: false,
                },
            ),
            Uniform::new(
                "shape_size",
                (self.shape.size.w as f32, self.shape.size.h as f32),
            ),
            Uniform::new("radii", self.radii.uniform()),
        ];
        if let Some(conversion) = &self.conversion {
            uniforms.extend(conversion_uniforms(conversion));
        }
        frame.override_default_tex_program(self.program.clone(), uniforms);
        let drawn = self
            .inner
            .draw(frame, src, dst, damage, opaque_regions, cache);
        frame.clear_tex_program_override();
        drawn
    }

    fn underlying_storage(&self, renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        // Scanned out directly, the corners would not be cut, nor the colors
        // converted.
        if self.shaded() {
            None
        } else {
            self.inner.underlying_storage(renderer)
        }
    }
}

fn texture_to_shape(
    src: Rectangle<f64, Buffer>,
    dst: Rectangle<i32, Physical>,
    texture: Size<i32, Buffer>,
    transform: Transform,
    shape: Rectangle<f64, Physical>,
) -> Mat3 {
    let turned = transform.transform_size(src.size);
    let (w, h) = (turned.w as f32, turned.h as f32);
    let to_texture = Affine2::from_scale(Vec2::new(1.0 / texture.w as f32, 1.0 / texture.h as f32))
        * Affine2::from_translation(Vec2::new(src.loc.x as f32, src.loc.y as f32))
        * Affine2::from_translation(match transform {
            Transform::Normal | Transform::Flipped90 => Vec2::ZERO,
            Transform::_90 => Vec2::new(0.0, w),
            Transform::_180 => Vec2::new(w, h),
            Transform::_270 => Vec2::new(h, 0.0),
            Transform::Flipped => Vec2::new(w, 0.0),
            Transform::Flipped180 => Vec2::new(0.0, h),
            Transform::Flipped270 => Vec2::new(h, w),
        })
        * transform.matrix()
        * Affine2::from_scale(Vec2::new(w / dst.size.w as f32, h / dst.size.h as f32));
    let offset = Vec2::new(
        (f64::from(dst.loc.x) - shape.loc.x) as f32,
        (f64::from(dst.loc.y) - shape.loc.y) as f32,
    );
    Mat3::from(Affine2::from_translation(offset) * to_texture.inverse())
}

/// A texture drawn only inside a rounded shape: where it is drawn.
#[derive(Debug)]
pub struct RoundedTexture {
    inner: TextureRenderElement<GlesTexture>,
    texture: GlesTexture,
    program: GlesTexProgram,
    conversion: Option<Conversion>,
    shape: Rectangle<f64, Physical>,
    radii: Radii,
}

impl RoundedTexture {
    pub fn new(
        inner: TextureRenderElement<GlesTexture>,
        texture: GlesTexture,
        shaders: &Shaders,
        shape: Rectangle<f64, Physical>,
        radii: Radii,
    ) -> Self {
        Self {
            inner,
            texture,
            program: shaders.texture.clone(),
            conversion: None,
            shape,
            radii,
        }
    }

    pub fn convert(&mut self, conversion: Conversion, shaders: &Shaders) {
        self.program = shaders.converted.clone();
        self.conversion = Some(conversion);
    }
}

impl Element for RoundedTexture {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl RenderElement<GlesRenderer> for RoundedTexture {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let to_shape =
            texture_to_shape(src, dst, self.texture.size(), self.transform(), self.shape);
        let mut uniforms = vec![
            Uniform::new(
                "to_shape",
                UniformValue::Matrix3x3 {
                    matrices: vec![to_shape.to_cols_array()],
                    transpose: false,
                },
            ),
            Uniform::new(
                "shape_size",
                (self.shape.size.w as f32, self.shape.size.h as f32),
            ),
            Uniform::new("radii", self.radii.uniform()),
        ];
        if let Some(conversion) = &self.conversion {
            uniforms.extend(conversion_uniforms(conversion));
        }
        frame.override_default_tex_program(self.program.clone(), uniforms);
        let drawn = RenderElement::<GlesRenderer>::draw(
            &self.inner,
            frame,
            src,
            dst,
            damage,
            opaque_regions,
            cache,
        );
        frame.clear_tex_program_override();
        drawn
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// What color.glsl's conversion takes.
pub fn conversion_uniforms(conversion: &Conversion) -> [Uniform<'static>; 5] {
    let [low, high, reference] = conversion.source;
    let [out_low, out_high, out_reference] = conversion.output;
    [
        Uniform::new("tf", conversion.transfer.0),
        Uniform::new("tf_power", conversion.transfer.1),
        Uniform::new("source_lum", (low, high, reference)),
        Uniform::new("output_lum", (out_low, out_high, out_reference)),
        Uniform::new(
            "to_output",
            UniformValue::Matrix3x3 {
                matrices: vec![conversion.matrix],
                transpose: false,
            },
        ),
    ]
}

/// The converting program's uniforms for a texture drawn whole: a shape no
/// point lies within cuts nothing.
pub fn unshaped_uniforms(conversion: &Conversion) -> Vec<Uniform<'static>> {
    let mut uniforms = vec![
        Uniform::new(
            "to_shape",
            UniformValue::Matrix3x3 {
                matrices: vec![Mat3::IDENTITY.to_cols_array()],
                transpose: false,
            },
        ),
        Uniform::new("shape_size", (-1.0_f32, -1.0_f32)),
        Uniform::new("radii", [0.0_f32; 4]),
    ];
    uniforms.extend(conversion_uniforms(conversion));
    uniforms
}

/// A rectangle of one color, with rounded corners.
#[derive(Debug, Clone)]
pub struct RoundedRect {
    id: Id,
    program: GlesPixelProgram,
    area: Rectangle<f64, Logical>,
    color: [f32; 4],
    radii: Radii,
    alpha: f32,
    hollow: Option<[f64; 4]>,
}

impl RoundedRect {
    pub fn recolor(&mut self, convert: impl Fn([f32; 4]) -> [f32; 4]) {
        self.color = convert(self.color);
    }

    /// The id is the caller's, kept from frame to frame so that only what
    /// changes is drawn again.
    pub fn new(
        id: Id,
        shaders: &Shaders,
        area: Rectangle<f64, Logical>,
        color: [f32; 4],
        radii: Radii,
        alpha: f32,
    ) -> Self {
        Self {
            id,
            program: shaders.rect.clone(),
            area,
            color,
            radii,
            alpha,
            hollow: None,
        }
    }

    /// Only what of it is left with itself moved in by `inset`, from the
    /// left, top, right and bottom, cut out: by 1 all round its rim, by 1
    /// at the top a shine along it.
    pub fn hollowed(self, inset: [f64; 4]) -> Self {
        Self {
            hollow: Some(inset),
            ..self
        }
    }
}

impl Element for RoundedRect {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        CommitCounter::default()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size((1.0, 1.0).into())
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.area.to_physical_precise_round(scale)
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for RoundedRect {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let scale = f64::from(dst.size.w) / self.area.size.w.max(1.0);
        let radii = self.radii.scaled(scale);
        let inset = self.hollow.unwrap_or_default().map(|by| by * scale);
        // Moved in all round, it is as much less round; moved along, as
        // round.
        let inner = Radii {
            top_left: (radii.top_left - inset[0].min(inset[1]).max(0.0)).max(0.0),
            top_right: (radii.top_right - inset[2].min(inset[1]).max(0.0)).max(0.0),
            bottom_right: (radii.bottom_right - inset[2].min(inset[3]).max(0.0)).max(0.0),
            bottom_left: (radii.bottom_left - inset[0].min(inset[3]).max(0.0)).max(0.0),
        };
        frame.render_pixel_shader_to(
            &self.program,
            src,
            dst,
            Size::from((1, 1)),
            Some(damage),
            self.alpha,
            &[
                Uniform::new("color", self.color),
                Uniform::new("shape_size", (dst.size.w as f32, dst.size.h as f32)),
                Uniform::new("radii", radii.uniform()),
                Uniform::new("hollow", f32::from(u8::from(self.hollow.is_some()))),
                Uniform::new("inset", inset.map(|by| by as f32)),
                Uniform::new("inner_radii", inner.uniform()),
            ],
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape_point(matrix: Mat3, u: f32, v: f32) -> (f32, f32) {
        let point = matrix * glam::Vec3::new(u, v, 1.0);
        (point.x, point.y)
    }

    #[test]
    fn texture_corners_land_on_the_drawn_box() {
        let matrix = texture_to_shape(
            Rectangle::from_size((100.0, 50.0).into()),
            Rectangle::new((10, 20).into(), (200, 100).into()),
            (100, 50).into(),
            Transform::Normal,
            Rectangle::new((10.0, 20.0).into(), (200.0, 100.0).into()),
        );
        assert_eq!(shape_point(matrix, 0.0, 0.0), (0.0, 0.0));
        assert_eq!(shape_point(matrix, 1.0, 1.0), (200.0, 100.0));
    }

    #[test]
    fn a_cropped_texture_is_placed_by_what_shows() {
        // The right half of the texture, drawn 30 pixels into the shape.
        let matrix = texture_to_shape(
            Rectangle::new((50.0, 0.0).into(), (50.0, 50.0).into()),
            Rectangle::new((30, 0).into(), (50, 50).into()),
            (100, 50).into(),
            Transform::Normal,
            Rectangle::from_size((80.0, 50.0).into()),
        );
        assert_eq!(shape_point(matrix, 0.5, 0.0), (30.0, 0.0));
        assert_eq!(shape_point(matrix, 1.0, 1.0), (80.0, 50.0));
    }

    #[test]
    fn a_flipped_texture_maps_its_left_edge_to_the_right() {
        let matrix = texture_to_shape(
            Rectangle::from_size((100.0, 50.0).into()),
            Rectangle::from_size((100, 50).into()),
            (100, 50).into(),
            Transform::Flipped,
            Rectangle::from_size((100.0, 50.0).into()),
        );
        assert_eq!(shape_point(matrix, 0.0, 0.0), (100.0, 0.0));
        assert_eq!(shape_point(matrix, 1.0, 1.0), (0.0, 50.0));
    }

    #[test]
    fn a_corner_is_cut_no_deeper_than_half_the_shape() {
        let corners = Radii::all(40.0).corners(Rectangle::from_size((100, 20).into()));
        assert_eq!(corners.len(), 4);
        assert!(corners.iter().all(|corner| corner.size == (10, 10).into()));
    }

    #[test]
    fn only_rounded_corners_are_cut_from_what_is_opaque() {
        let corners = Radii::bottom(15.0).corners(Rectangle::from_size((100, 80).into()));
        assert_eq!(
            corners,
            [
                Rectangle::new((85, 65).into(), (15, 15).into()),
                Rectangle::new((0, 65).into(), (15, 15).into()),
            ]
        );
    }
}
