// Compiled from src/shaders by tests/programs.rs, fingerprint 2951c8591c216a28.

pub mod rounded_texture {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "rounded_texture",
        spirv: include_bytes!("rounded_texture.frag.spv"),
        sampled: true,
        params: 96,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub to_shape: [[f32; 3]; 3],
        pub shape_size: [f32; 2],
        pub radii: [f32; 4],
        pub fade: [f32; 4],
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 96;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put_mat3(block, 0, &self.to_shape);
            meridian_vulkan::put(block, 48, &self.shape_size);
            meridian_vulkan::put(block, 64, &self.radii);
            meridian_vulkan::put(block, 80, &self.fade);
        }
    }
}

pub mod rounded_texture_converted {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "rounded_texture_converted",
        spirv: include_bytes!("rounded_texture_converted.frag.spv"),
        sampled: true,
        params: 192,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub to_shape: [[f32; 3]; 3],
        pub shape_size: [f32; 2],
        pub radii: [f32; 4],
        pub fade: [f32; 4],
        pub tf: f32,
        pub tf_power: f32,
        pub source_lum: [f32; 3],
        pub output_lum: [f32; 3],
        pub to_output: [[f32; 3]; 3],
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 192;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put_mat3(block, 0, &self.to_shape);
            meridian_vulkan::put(block, 48, &self.shape_size);
            meridian_vulkan::put(block, 64, &self.radii);
            meridian_vulkan::put(block, 80, &self.fade);
            meridian_vulkan::put(block, 96, &[self.tf]);
            meridian_vulkan::put(block, 100, &[self.tf_power]);
            meridian_vulkan::put(block, 112, &self.source_lum);
            meridian_vulkan::put(block, 128, &self.output_lum);
            meridian_vulkan::put_mat3(block, 144, &self.to_output);
        }
    }
}

pub mod rounded_rect {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "rounded_rect",
        spirv: include_bytes!("rounded_rect.frag.spv"),
        sampled: false,
        params: 112,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub color: [f32; 4],
        pub bottom: [f32; 4],
        pub direction: [f32; 2],
        pub shape_size: [f32; 2],
        pub radii: [f32; 4],
        pub hollow: f32,
        pub inset: [f32; 4],
        pub inner_radii: [f32; 4],
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 112;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.color);
            meridian_vulkan::put(block, 16, &self.bottom);
            meridian_vulkan::put(block, 32, &self.direction);
            meridian_vulkan::put(block, 40, &self.shape_size);
            meridian_vulkan::put(block, 48, &self.radii);
            meridian_vulkan::put(block, 64, &[self.hollow]);
            meridian_vulkan::put(block, 80, &self.inset);
            meridian_vulkan::put(block, 96, &self.inner_radii);
        }
    }
}

pub mod box_shadow {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "box_shadow",
        spirv: include_bytes!("box_shadow.frag.spv"),
        sampled: false,
        params: 112,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub color: [f32; 4],
        pub area: [f32; 2],
        pub shape_origin: [f32; 2],
        pub shape_size: [f32; 2],
        pub shape_radii: [f32; 4],
        pub cast_origin: [f32; 2],
        pub cast_size: [f32; 2],
        pub cast_radii: [f32; 4],
        pub deviation: [f32; 2],
        pub inset: f32,
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 112;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.color);
            meridian_vulkan::put(block, 16, &self.area);
            meridian_vulkan::put(block, 24, &self.shape_origin);
            meridian_vulkan::put(block, 32, &self.shape_size);
            meridian_vulkan::put(block, 48, &self.shape_radii);
            meridian_vulkan::put(block, 64, &self.cast_origin);
            meridian_vulkan::put(block, 72, &self.cast_size);
            meridian_vulkan::put(block, 80, &self.cast_radii);
            meridian_vulkan::put(block, 96, &self.deviation);
            meridian_vulkan::put(block, 104, &[self.inset]);
        }
    }
}

pub mod premultiply {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "premultiply",
        spirv: include_bytes!("premultiply.frag.spv"),
        sampled: true,
        params: 0,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 0;

        fn write(&self, block: &mut [u8]) {
            let _ = block;
        }
    }
}

pub mod symbolic {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "symbolic",
        spirv: include_bytes!("symbolic.frag.spv"),
        sampled: true,
        params: 16,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub color: [f32; 4],
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 16;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.color);
        }
    }
}

pub mod spinner {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "spinner",
        spirv: include_bytes!("spinner.frag.spv"),
        sampled: false,
        params: 48,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub color: [f32; 4],
        pub shape_size: [f32; 2],
        pub radius: f32,
        pub width: f32,
        pub arc: [f32; 2],
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 48;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.color);
            meridian_vulkan::put(block, 16, &self.shape_size);
            meridian_vulkan::put(block, 24, &[self.radius]);
            meridian_vulkan::put(block, 28, &[self.width]);
            meridian_vulkan::put(block, 32, &self.arc);
        }
    }
}

pub mod raster_16 {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "raster_16",
        spirv: include_bytes!("raster_16.frag.spv"),
        sampled: false,
        params: 288,
    };

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Params {
        pub origin: [f32; 2],
        pub size: [f32; 2],
        pub count: f32,
        pub lines: [[f32; 4]; 16],
    }

    impl Default for Params {
        fn default() -> Self {
            Self {
                origin: [0.0; 2],
                size: [0.0; 2],
                count: 0.0,
                lines: [[0.0; 4]; 16],
            }
        }
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 288;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.origin);
            meridian_vulkan::put(block, 8, &self.size);
            meridian_vulkan::put(block, 16, &[self.count]);
            for (at, value) in self.lines.iter().enumerate() { meridian_vulkan::put(block, 32 + at * 16, value); }
        }
    }
}

pub mod raster_64 {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "raster_64",
        spirv: include_bytes!("raster_64.frag.spv"),
        sampled: false,
        params: 1056,
    };

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Params {
        pub origin: [f32; 2],
        pub size: [f32; 2],
        pub count: f32,
        pub lines: [[f32; 4]; 64],
    }

    impl Default for Params {
        fn default() -> Self {
            Self {
                origin: [0.0; 2],
                size: [0.0; 2],
                count: 0.0,
                lines: [[0.0; 4]; 64],
            }
        }
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 1056;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.origin);
            meridian_vulkan::put(block, 8, &self.size);
            meridian_vulkan::put(block, 16, &[self.count]);
            for (at, value) in self.lines.iter().enumerate() { meridian_vulkan::put(block, 32 + at * 16, value); }
        }
    }
}

pub mod raster_256 {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "raster_256",
        spirv: include_bytes!("raster_256.frag.spv"),
        sampled: false,
        params: 4128,
    };

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Params {
        pub origin: [f32; 2],
        pub size: [f32; 2],
        pub count: f32,
        pub lines: [[f32; 4]; 256],
    }

    impl Default for Params {
        fn default() -> Self {
            Self {
                origin: [0.0; 2],
                size: [0.0; 2],
                count: 0.0,
                lines: [[0.0; 4]; 256],
            }
        }
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 4128;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.origin);
            meridian_vulkan::put(block, 8, &self.size);
            meridian_vulkan::put(block, 16, &[self.count]);
            for (at, value) in self.lines.iter().enumerate() { meridian_vulkan::put(block, 32 + at * 16, value); }
        }
    }
}

pub mod covered {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "covered",
        spirv: include_bytes!("covered.frag.spv"),
        sampled: true,
        params: 0,
    };

}

pub mod covered_even_odd {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "covered_even_odd",
        spirv: include_bytes!("covered_even_odd.frag.spv"),
        sampled: true,
        params: 0,
    };

}

pub mod glyphs {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "glyphs",
        spirv: include_bytes!("glyphs.frag.spv"),
        sampled: true,
        params: 1072,
    };

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Params {
        pub color: [f32; 4],
        pub area: [f32; 2],
        pub page: [f32; 2],
        pub count: f32,
        pub places: [[f32; 4]; 32],
        pub sources: [[f32; 4]; 32],
    }

    impl Default for Params {
        fn default() -> Self {
            Self {
                color: [0.0; 4],
                area: [0.0; 2],
                page: [0.0; 2],
                count: 0.0,
                places: [[0.0; 4]; 32],
                sources: [[0.0; 4]; 32],
            }
        }
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 1072;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.color);
            meridian_vulkan::put(block, 16, &self.area);
            meridian_vulkan::put(block, 24, &self.page);
            meridian_vulkan::put(block, 32, &[self.count]);
            for (at, value) in self.places.iter().enumerate() { meridian_vulkan::put(block, 48 + at * 16, value); }
            for (at, value) in self.sources.iter().enumerate() { meridian_vulkan::put(block, 560 + at * 16, value); }
        }
    }
}

pub mod colr_fill {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "colr_fill",
        spirv: include_bytes!("colr_fill.frag.spv"),
        sampled: true,
        params: 880,
    };

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Params {
        pub area: [f32; 2],
        pub origin: [f32; 2],
        pub clipped: [f32; 2],
        pub clip_count: f32,
        pub clip_places: [[f32; 4]; 4],
        pub clip_sizes: [[f32; 4]; 4],
        pub kind: f32,
        pub extend: f32,
        pub across: [f32; 4],
        pub down: [f32; 4],
        pub geometry: [f32; 4],
        pub radii: [f32; 2],
        pub stop_count: f32,
        pub offsets: [[f32; 4]; 8],
        pub colors: [[f32; 4]; 32],
    }

    impl Default for Params {
        fn default() -> Self {
            Self {
                area: [0.0; 2],
                origin: [0.0; 2],
                clipped: [0.0; 2],
                clip_count: 0.0,
                clip_places: [[0.0; 4]; 4],
                clip_sizes: [[0.0; 4]; 4],
                kind: 0.0,
                extend: 0.0,
                across: [0.0; 4],
                down: [0.0; 4],
                geometry: [0.0; 4],
                radii: [0.0; 2],
                stop_count: 0.0,
                offsets: [[0.0; 4]; 8],
                colors: [[0.0; 4]; 32],
            }
        }
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 880;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.area);
            meridian_vulkan::put(block, 8, &self.origin);
            meridian_vulkan::put(block, 16, &self.clipped);
            meridian_vulkan::put(block, 24, &[self.clip_count]);
            for (at, value) in self.clip_places.iter().enumerate() { meridian_vulkan::put(block, 32 + at * 16, value); }
            for (at, value) in self.clip_sizes.iter().enumerate() { meridian_vulkan::put(block, 96 + at * 16, value); }
            meridian_vulkan::put(block, 160, &[self.kind]);
            meridian_vulkan::put(block, 164, &[self.extend]);
            meridian_vulkan::put(block, 176, &self.across);
            meridian_vulkan::put(block, 192, &self.down);
            meridian_vulkan::put(block, 208, &self.geometry);
            meridian_vulkan::put(block, 224, &self.radii);
            meridian_vulkan::put(block, 232, &[self.stop_count]);
            for (at, value) in self.offsets.iter().enumerate() { meridian_vulkan::put(block, 240 + at * 16, value); }
            for (at, value) in self.colors.iter().enumerate() { meridian_vulkan::put(block, 368 + at * 16, value); }
        }
    }
}

pub mod colr_merge {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "colr_merge",
        spirv: include_bytes!("colr_merge.frag.spv"),
        sampled: true,
        params: 192,
    };

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Params {
        pub area: [f32; 2],
        pub origin: [f32; 2],
        pub size: [f32; 2],
        pub source: [f32; 2],
        pub backdrop: [f32; 4],
        pub mode: f32,
        pub clip_count: f32,
        pub clip_places: [[f32; 4]; 4],
        pub clip_sizes: [[f32; 4]; 4],
    }

    impl Default for Params {
        fn default() -> Self {
            Self {
                area: [0.0; 2],
                origin: [0.0; 2],
                size: [0.0; 2],
                source: [0.0; 2],
                backdrop: [0.0; 4],
                mode: 0.0,
                clip_count: 0.0,
                clip_places: [[0.0; 4]; 4],
                clip_sizes: [[0.0; 4]; 4],
            }
        }
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 192;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.area);
            meridian_vulkan::put(block, 8, &self.origin);
            meridian_vulkan::put(block, 16, &self.size);
            meridian_vulkan::put(block, 24, &self.source);
            meridian_vulkan::put(block, 32, &self.backdrop);
            meridian_vulkan::put(block, 48, &[self.mode]);
            meridian_vulkan::put(block, 52, &[self.clip_count]);
            for (at, value) in self.clip_places.iter().enumerate() { meridian_vulkan::put(block, 64 + at * 16, value); }
            for (at, value) in self.clip_sizes.iter().enumerate() { meridian_vulkan::put(block, 128 + at * 16, value); }
        }
    }
}

pub mod masked {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "masked",
        spirv: include_bytes!("masked.frag.spv"),
        sampled: true,
        params: 16,
    };

}

pub mod palette {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "palette",
        spirv: include_bytes!("palette.frag.spv"),
        sampled: true,
        params: 64,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub foreground: [f32; 4],
        pub success: [f32; 4],
        pub warning: [f32; 4],
        pub error: [f32; 4],
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 64;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.foreground);
            meridian_vulkan::put(block, 16, &self.success);
            meridian_vulkan::put(block, 32, &self.warning);
            meridian_vulkan::put(block, 48, &self.error);
        }
    }
}

pub mod blocks {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "blocks",
        spirv: include_bytes!("blocks.frag.spv"),
        sampled: true,
        params: 32,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub size: [f32; 2],
        pub origin: [f32; 2],
        pub block: f32,
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 32;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.size);
            meridian_vulkan::put(block, 8, &self.origin);
            meridian_vulkan::put(block, 16, &[self.block]);
        }
    }
}

pub mod halved {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "halved",
        spirv: include_bytes!("halved.frag.spv"),
        sampled: true,
        params: 0,
    };

}

pub mod halved_first {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "halved_first",
        spirv: include_bytes!("halved_first.frag.spv"),
        sampled: true,
        params: 0,
    };

}

pub mod gaussian {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "gaussian",
        spirv: include_bytes!("gaussian.frag.spv"),
        sampled: true,
        params: 32,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub texel: [f32; 2],
        pub axis: [f32; 2],
        pub deviation: f32,
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 32;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.texel);
            meridian_vulkan::put(block, 8, &self.axis);
            meridian_vulkan::put(block, 16, &[self.deviation]);
        }
    }
}

pub mod gaussian_first {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "gaussian_first",
        spirv: include_bytes!("gaussian_first.frag.spv"),
        sampled: true,
        params: 32,
    };

}

pub mod filtered {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "filtered",
        spirv: include_bytes!("filtered.frag.spv"),
        sampled: true,
        params: 16,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub brightness: f32,
        pub saturation: f32,
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 16;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &[self.brightness]);
            meridian_vulkan::put(block, 4, &[self.saturation]);
        }
    }
}

pub mod filtered_light {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "filtered_light",
        spirv: include_bytes!("filtered_light.frag.spv"),
        sampled: true,
        params: 16,
    };

}

pub mod blur_first {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "blur_first",
        spirv: include_bytes!("blur_first.frag.spv"),
        sampled: true,
        params: 16,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub texel: [f32; 2],
        pub spread: f32,
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 16;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.texel);
            meridian_vulkan::put(block, 8, &[self.spread]);
        }
    }
}

pub mod blur_down {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "blur_down",
        spirv: include_bytes!("blur_down.frag.spv"),
        sampled: true,
        params: 16,
    };

}

pub mod blur_up {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "blur_up",
        spirv: include_bytes!("blur_up.frag.spv"),
        sampled: true,
        params: 16,
    };

}

pub mod glass {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "glass",
        spirv: include_bytes!("glass.frag.spv"),
        sampled: true,
        params: 112,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub blur_size: [f32; 2],
        pub shape_origin: [f32; 2],
        pub shape_size: [f32; 2],
        pub radii: [f32; 4],
        pub fade: f32,
        pub contrast: f32,
        pub clarity: f32,
        pub white: f32,
        pub bezel: f32,
        pub bend: f32,
        pub bends_outward: f32,
        pub runs_on: [f32; 4],
        pub upright: f32,
        pub scale: f32,
        pub rimmed: f32,
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 112;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put(block, 0, &self.blur_size);
            meridian_vulkan::put(block, 8, &self.shape_origin);
            meridian_vulkan::put(block, 16, &self.shape_size);
            meridian_vulkan::put(block, 32, &self.radii);
            meridian_vulkan::put(block, 48, &[self.fade]);
            meridian_vulkan::put(block, 52, &[self.contrast]);
            meridian_vulkan::put(block, 56, &[self.clarity]);
            meridian_vulkan::put(block, 60, &[self.white]);
            meridian_vulkan::put(block, 64, &[self.bezel]);
            meridian_vulkan::put(block, 68, &[self.bend]);
            meridian_vulkan::put(block, 72, &[self.bends_outward]);
            meridian_vulkan::put(block, 80, &self.runs_on);
            meridian_vulkan::put(block, 96, &[self.upright]);
            meridian_vulkan::put(block, 100, &[self.scale]);
            meridian_vulkan::put(block, 104, &[self.rimmed]);
        }
    }
}

pub mod glass_inside {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "glass_inside",
        spirv: include_bytes!("glass_inside.frag.spv"),
        sampled: true,
        params: 112,
    };

}

pub mod turned {
    pub const SHADER: meridian_vulkan::Shader = meridian_vulkan::Shader {
        name: "turned",
        spirv: include_bytes!("turned.frag.spv"),
        sampled: true,
        params: 80,
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Params {
        pub turn: [[f32; 3]; 3],
        pub bounds: [f32; 4],
        pub size: [f32; 2],
    }

    impl meridian_vulkan::Params for Params {
        const SIZE: usize = 80;

        fn write(&self, block: &mut [u8]) {
            meridian_vulkan::put_mat3(block, 0, &self.turn);
            meridian_vulkan::put(block, 48, &self.bounds);
            meridian_vulkan::put(block, 64, &self.size);
        }
    }
}

/// Every shader, to make known to the renderer.
pub const ALL: [&meridian_vulkan::Shader; 30] = [&rounded_texture::SHADER, &rounded_texture_converted::SHADER, &rounded_rect::SHADER, &box_shadow::SHADER, &premultiply::SHADER, &symbolic::SHADER, &spinner::SHADER, &raster_16::SHADER, &raster_64::SHADER, &raster_256::SHADER, &covered::SHADER, &covered_even_odd::SHADER, &glyphs::SHADER, &colr_fill::SHADER, &colr_merge::SHADER, &masked::SHADER, &palette::SHADER, &blocks::SHADER, &halved::SHADER, &halved_first::SHADER, &gaussian::SHADER, &gaussian_first::SHADER, &filtered::SHADER, &filtered_light::SHADER, &blur_first::SHADER, &blur_down::SHADER, &blur_up::SHADER, &glass::SHADER, &glass_inside::SHADER, &turned::SHADER];
