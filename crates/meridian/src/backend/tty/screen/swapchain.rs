use meridian_kms::{Commit, Device, Format, MOD_INVALID, Request, Swapchain};
use meridian_vulkan::{self as vulkan, Texture};
use tracing::warn;

use super::{super::super::gpu::Gpu, Screen, XR24, renders};
use crate::{
    geometry::{Physical, Rectangle},
    outputs::Output,
};

impl Screen {
    /// Re-imports existing KMS swapchain buffers on a recreated `gpu`, or
    /// builds a fresh swapchain when switching to software or when re-import fails.
    pub fn rebind_gpu(
        &mut self,
        device: &Device,
        gpu: &mut Gpu,
        fourccs: &[u32],
        active: bool,
    ) -> anyhow::Result<()> {
        self.rebind_cursor_gpu(gpu);
        if gpu.node().is_some()
            && let Some(swapchain) = &self.swapchain
            && !swapchain.is_in_memory()
            && let Ok(targets) = import_all(gpu, swapchain)
        {
            self.targets = targets;
            self.damage.reset();
            self.frames.forget();
            return Ok(());
        }
        if self.wanted.mode.is_none() {
            return Ok(());
        }
        self.refused.clear();
        self.make_swapchain(device, gpu, fourccs, active)
    }

    /// Makes the swapchain its frames are drawn into, at the mode wanted, in
    /// the first of `fourccs` that the plane shows, the GPU draws into, and,
    /// while the card is Meridian's to ask, the card takes in a commit.
    ///
    /// # Errors
    /// When no format of them gives buffers that can be drawn and shown.
    pub fn make_swapchain(
        &mut self,
        device: &Device,
        gpu: &mut Gpu,
        fourccs: &[u32],
        ask: bool,
    ) -> anyhow::Result<()> {
        let mode = self
            .wanted
            .mode
            .ok_or_else(|| anyhow::anyhow!("{} is off", self.output.name()))?;
        let (width, height) = mode.size();
        let size = (u32::from(width), u32::from(height));
        if gpu.node().is_none() {
            return self.make_memory_swapchain(device, gpu, size, ask);
        }
        let drawn = gpu.render_formats();
        let mut last = None;
        for &fourcc in fourccs {
            let shared: Vec<u64> = self
                .plane
                .formats
                .iter()
                .filter(|format| {
                    format.fourcc == fourcc
                        && format.modifier != MOD_INVALID
                        && !self.refused.contains(format)
                        && renders(&drawn, **format)
                })
                .map(|format| format.modifier)
                .collect();
            let implicit = Format {
                fourcc,
                modifier: MOD_INVALID,
            };
            let tries = [
                (!shared.is_empty()).then_some(Some(shared.as_slice())),
                (self.plane.takes(implicit) && !self.refused.contains(&implicit)).then_some(None),
            ];
            for modifiers in tries.into_iter().flatten() {
                let swapchain = match Swapchain::new(device, size, fourcc, modifiers) {
                    Ok(swapchain) => swapchain,
                    Err(error) => {
                        last = Some(anyhow::Error::new(error));
                        continue;
                    }
                };
                let targets = match import_all(gpu, &swapchain) {
                    Ok(targets) => targets,
                    Err(error) => {
                        self.refused.push(swapchain.format());
                        last = Some(error);
                        continue;
                    }
                };
                if ask && !self.takes(device, &swapchain) {
                    self.refused.push(swapchain.format());
                    last = Some(anyhow::anyhow!(
                        "the card would not show {:?}",
                        swapchain.format()
                    ));
                    continue;
                }
                self.retired = self.swapchain.replace(swapchain).or(self.retired.take());
                self.ahead = None;
                self.targets = targets;
                self.frames.forget();
                self.damage.reset();
                self.proven = false;
                self.layout_proven = false;
                return Ok(());
            }
        }
        Err(last.unwrap_or_else(|| {
            anyhow::anyhow!("{} has no format to be shown in", self.output.name())
        }))
    }

    fn make_memory_swapchain(
        &mut self,
        device: &Device,
        gpu: &mut Gpu,
        size: (u32, u32),
        ask: bool,
    ) -> anyhow::Result<()> {
        let swapchain = Swapchain::in_memory(device, size)?;
        if ask && !self.takes(device, &swapchain) {
            anyhow::bail!("the card would not show buffers in memory");
        }
        let targets = (0..swapchain.len())
            .map(|_| {
                gpu.renderer
                    .create_texture(XR24, size, "display drawn in software")
                    .map(Some)
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.retired = self.swapchain.replace(swapchain).or(self.retired.take());
        self.ahead = None;
        self.targets = targets;
        self.frames.forget();
        self.damage.reset();
        self.proven = false;
        self.layout_proven = false;
        Ok(())
    }

    fn takes(&self, device: &Device, swapchain: &Swapchain) -> bool {
        let mut request = Request::new();
        let (width, height) = swapchain.size();
        let first = (
            swapchain.slot(0).framebuffer(),
            [0, 0, u64::from(width) << 16, u64::from(height) << 16],
        );
        let Ok(_blobs) = self.build(&mut request, device, Some(first), None, None) else {
            return false;
        };
        device.test(
            &request,
            Commit {
                modeset: true,
                ..Commit::default()
            },
        )
    }
}

pub(super) fn import_all(
    gpu: &mut Gpu,
    swapchain: &Swapchain,
) -> anyhow::Result<Vec<Option<Texture>>> {
    let format = swapchain.format();
    let (width, height) = swapchain.size();
    (0..swapchain.len())
        .map(|index| {
            let planes = swapchain.slot(index).planes()?;
            let borrowed: Vec<vulkan::Plane<'_>> = planes
                .iter()
                .map(|plane| vulkan::Plane {
                    fd: std::os::fd::AsFd::as_fd(&plane.fd),
                    offset: plane.offset,
                    stride: plane.stride,
                })
                .collect();
            let texture = gpu.renderer.import_dmabuf(
                &vulkan::Dmabuf {
                    width,
                    height,
                    fourcc: format.fourcc,
                    modifier: format.modifier,
                    planes: &borrowed,
                    encoding: vulkan::Encoding::default(),
                },
                false,
                true,
            )?;
            Ok(Some(texture))
        })
        .collect()
}

pub(super) fn copied(
    swapchain: Option<&mut Swapchain>,
    output: &Output,
    gpu: &mut Gpu,
    target: &Texture,
    slot: usize,
    damage: &[Rectangle<i32, Physical>],
) -> bool {
    let Some(swapchain) = swapchain.filter(|swapchain| swapchain.is_in_memory()) else {
        return true;
    };
    copy_out(gpu, target, swapchain, slot, damage)
        .inspect_err(|error| {
            if !gpu.renderer.device_lost() {
                warn!("{} could not be handed its frame: {error:#}", output.name());
            }
        })
        .is_ok()
}

fn copy_out(
    gpu: &mut Gpu,
    target: &Texture,
    swapchain: &mut Swapchain,
    slot: usize,
    damage: &[Rectangle<i32, Physical>],
) -> anyhow::Result<()> {
    let Some(bounds) = damage.iter().copied().reduce(Rectangle::merge) else {
        return Ok(());
    };
    let image = crate::renderer::read(&mut gpu.renderer, target, bounds)?;
    // RGBA as read back to the little-endian XRGB words of the buffer.
    let pixels: Vec<u8> = image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], u8::MAX])
        .collect();
    let at = (
        bounds.loc.x.max(0).cast_unsigned(),
        bounds.loc.y.max(0).cast_unsigned(),
    );
    swapchain.write(slot, at, image.width, &pixels)?;
    Ok(())
}
