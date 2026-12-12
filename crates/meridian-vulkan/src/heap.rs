//! Memory of the GPU's own for its images, in blocks images are bound into
//! at offsets. Memory the kernel hands out it clears first, which on a
//! tablet takes a millisecond for each two megabytes and holds back what the
//! GPU is handed meanwhile, even from another thread: an image bound into a
//! block already made costs microseconds. A block nothing is bound into any
//! more is kept a while for the images after it, as a picture drawn each
//! time a view opens comes again when it next opens, and freed after.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Instant,
};

use ash::vk;

use crate::{Device, VulkanError, image::SPARE_FOR};

/// The least a block is made, for small images to share one. A block is
/// never made larger than the image it is made for needs: the kernel clears
/// all of it at once, and room made ahead of need is cleared before it is
/// needed, if it ever is (a 64 MB block took 27 ms on the tablet).
const SMALLEST_BLOCK: u64 = 4 << 20;
// Keep at most 1/128 of device-local memory in reserved spare blocks so
// low-VRAM GPUs stay lean.
const MAX_RESERVE_SHARE: u64 = 128;
// Keeps headroom above the compositor's 20 MiB warm shared reserve while
// capping emptied blocks accumulated across resizes and route transitions.
const MAX_SPARE_HEAP_BYTES: u64 = 24 << 20;

pub(crate) struct Heap {
    device: Arc<Device>,
    blocks: Mutex<Blocks>,
}

#[derive(Default)]
struct Blocks {
    blocks: Vec<Block>,
    made: u64,
    reserve: Option<(u32, u64)>,
}

impl Blocks {
    fn shared_free_bytes(&self, kind: u32) -> u64 {
        self.blocks
            .iter()
            .filter(|block| !block.dedicated && block.shared && block.kind == kind)
            .map(|block| block.free.total())
            .fold(0u64, u64::saturating_add)
    }
}

struct Block {
    id: u64,
    memory: vk::DeviceMemory,
    size: u64,
    kind: u32,
    dedicated: bool,
    shared: bool,
    free: Ranges,
    emptied: Option<Instant>,
}

pub(crate) struct Bound {
    heap: Arc<Heap>,
    block: u64,
    pub(crate) memory: vk::DeviceMemory,
    pub(crate) offset: u64,
    pub(crate) size: u64,
}

impl Heap {
    pub(crate) fn new(device: &Arc<Device>) -> Self {
        Self {
            device: Arc::clone(device),
            blocks: Mutex::default(),
        }
    }

    /// Room for an image that has `requirements`, in memory of its own when
    /// it is `dedicated`.
    ///
    /// # Errors
    /// When the GPU has no such memory, or no more of it.
    pub(crate) fn bind(
        self: &Arc<Self>,
        requirements: vk::MemoryRequirements,
        dedicated: Option<vk::Image>,
    ) -> Result<Bound, VulkanError> {
        self.device.ensure_alive("allocating image memory")?;
        let flags = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        let kind = self
            .device
            .memory_type(requirements.memory_type_bits, flags)
            .ok_or(VulkanError::NoMemory("an image"))?;
        let mut blocks = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
        let (size, align) = (requirements.size, requirements.alignment.max(1));
        let shared = size < SMALLEST_BLOCK;
        let found = dedicated.is_none().then(|| {
            blocks
                .blocks
                .iter_mut()
                .filter(|block| block.kind == kind && !block.dedicated && block.shared == shared)
                .filter_map(|block| {
                    let (offset, room) = block.free.fit(size, align)?;
                    if !shared && room > size.saturating_mul(2) {
                        return None;
                    }
                    Some(((offset, room), block))
                })
                .min_by_key(|((_, room), _)| *room)
        });
        if let Some(Some(((offset, _), block))) = found {
            block.free.take(offset, size);
            block.emptied = None;
            return Ok(self.bound(block, offset, size));
        }
        let made = match dedicated {
            Some(_) => size,
            None => size.max(SMALLEST_BLOCK),
        };
        let memory =
            self.allocate_block_memory(made, kind, dedicated, "allocating image memory")?;
        blocks.made += 1;
        let mut block = Block {
            id: blocks.made,
            memory,
            size: made,
            kind,
            dedicated: dedicated.is_some(),
            shared: dedicated.is_none() && shared,
            free: Ranges::new(made),
            emptied: None,
        };
        block.free.take(0, size);
        let bound = self.bound(&block, 0, size);
        blocks.blocks.push(block);
        Ok(bound)
    }

    pub(crate) fn warm_shared_block(
        &self,
        memory_type_bits: u32,
        target_bytes: u64,
    ) -> Result<bool, VulkanError> {
        self.device.ensure_alive("warming image memory")?;
        let kind = self
            .device
            .memory_type(memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .ok_or(VulkanError::NoMemory("an image"))?;
        let cap = self.device.device_local_bytes() / MAX_RESERVE_SHARE;
        let effective = target_bytes.min(cap);
        let mut blocks = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
        if effective < SMALLEST_BLOCK {
            blocks.reserve = None;
            return Ok(false);
        }
        blocks.reserve = Some((kind, effective));
        if blocks.shared_free_bytes(kind) >= effective {
            return Ok(false);
        }
        let memory =
            self.allocate_block_memory(SMALLEST_BLOCK, kind, None, "warming image memory")?;
        blocks.made += 1;
        let id = blocks.made;
        blocks.blocks.push(Block {
            id,
            memory,
            size: SMALLEST_BLOCK,
            kind,
            dedicated: false,
            shared: true,
            free: Ranges::new(SMALLEST_BLOCK),
            emptied: Some(Instant::now()),
        });
        Ok(true)
    }

    fn allocate_block_memory(
        &self,
        size: u64,
        kind: u32,
        dedicated: Option<vk::Image>,
        what: &'static str,
    ) -> Result<vk::DeviceMemory, VulkanError> {
        let mut info = vk::MemoryAllocateInfo::default()
            .allocation_size(size)
            .memory_type_index(kind);
        let mut own =
            dedicated.map(|image| vk::MemoryDedicatedAllocateInfo::default().image(image));
        if let Some(own) = &mut own {
            info = info.push_next(own);
        }
        // SAFETY: the info and any chained dedicated-allocation info live through the call.
        unsafe { self.device.device.allocate_memory(&info, None) }.map_err(|error| {
            if error == vk::Result::ERROR_DEVICE_LOST {
                self.device.mark_lost();
                VulkanError::Call(what, error)
            } else {
                VulkanError::NoMemory("an image")
            }
        })
    }

    fn bound(self: &Arc<Self>, block: &Block, offset: u64, size: u64) -> Bound {
        Bound {
            heap: Arc::clone(self),
            block: block.id,
            memory: block.memory,
            offset,
            size,
        }
    }

    pub(crate) fn unused(&self) -> u64 {
        let blocks = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
        blocks.blocks.iter().map(|block| block.free.total()).sum()
    }

    pub(crate) fn until(&self) -> Option<Instant> {
        let blocks = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
        let reserve = blocks
            .reserve
            .map(|(kind, bytes)| (kind, bytes, blocks.shared_free_bytes(kind)));
        blocks
            .blocks
            .iter()
            .filter_map(|block| {
                let emptied = block.emptied?;
                if let Some((kind, bytes, free)) = reserve
                    && !block.dedicated
                    && block.shared
                    && block.kind == kind
                    && free.saturating_sub(block.size) < bytes
                {
                    return None;
                }
                Some(emptied)
            })
            .min()
            .map(|emptied| emptied + SPARE_FOR)
    }

    pub(crate) fn let_go(&self, now: Instant) {
        let mut blocks = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
        let mut reserve = blocks
            .reserve
            .map(|(kind, bytes)| (kind, bytes, blocks.shared_free_bytes(kind)));
        let mut expired: Vec<(usize, Instant)> = blocks
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(at, block)| {
                let emptied = block.emptied?;
                (now.saturating_duration_since(emptied) >= SPARE_FOR).then_some((at, emptied))
            })
            .collect();
        if expired.is_empty() {
            return;
        }
        expired.sort_by_key(|&(_, emptied)| emptied);
        let mut drop_flags = vec![false; blocks.blocks.len()];
        for (at, _) in expired {
            if can_drop_block(&blocks.blocks[at], &mut reserve) {
                drop_flags[at] = true;
            }
        }
        self.free_flagged_blocks(&mut blocks.blocks, &drop_flags);
    }

    fn trim_empty(&self, blocks: &mut Blocks) {
        let mut reserve = blocks
            .reserve
            .map(|(kind, bytes)| (kind, bytes, blocks.shared_free_bytes(kind)));
        let cap = reserve.map_or(MAX_SPARE_HEAP_BYTES, |(_, bytes, _)| {
            MAX_SPARE_HEAP_BYTES.max(bytes)
        });
        let mut empty_bytes: u64 = blocks
            .blocks
            .iter()
            .filter(|block| block.emptied.is_some())
            .map(|block| block.size)
            .fold(0, u64::saturating_add);
        if empty_bytes <= cap {
            return;
        }
        let mut emptied: Vec<(usize, bool, Instant)> = blocks
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(at, block)| Some((at, block.shared, block.emptied?)))
            .collect();
        // Free non-shared oversized blocks before warm shared blocks, oldest first.
        emptied.sort_by_key(|&(_, shared, when)| (shared, when));
        let mut drop_flags = vec![false; blocks.blocks.len()];
        for (at, _, _) in emptied {
            if empty_bytes <= cap {
                break;
            }
            if can_drop_block(&blocks.blocks[at], &mut reserve) {
                empty_bytes = empty_bytes.saturating_sub(blocks.blocks[at].size);
                drop_flags[at] = true;
            }
        }
        self.free_flagged_blocks(&mut blocks.blocks, &drop_flags);
    }

    fn free_flagged_blocks(&self, blocks: &mut Vec<Block>, drop_flags: &[bool]) {
        let device = &self.device.device;
        let mut index = 0;
        blocks.retain(|block| {
            let drop_it = drop_flags[index];
            index += 1;
            if drop_it {
                // SAFETY: nothing is bound into it any more.
                unsafe { device.free_memory(block.memory, None) };
            }
            !drop_it
        });
    }

    pub(crate) fn let_go_of_empty(&self) {
        let mut blocks = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
        let device = &self.device.device;
        blocks.blocks.retain(|block| {
            let empty = block.free.whole(block.size);
            if empty {
                // SAFETY: nothing is bound into it any more.
                unsafe { device.free_memory(block.memory, None) };
            }
            !empty
        });
    }

    fn give_back(&self, bound: &Bound) {
        let mut blocks = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(at) = blocks
            .blocks
            .iter()
            .position(|block| block.id == bound.block)
        else {
            return;
        };
        let block = &mut blocks.blocks[at];
        block.free.give(bound.offset, bound.size);
        if !block.free.whole(block.size) {
            return;
        }
        // A block made for one image takes no other.
        if block.dedicated {
            let block = blocks.blocks.remove(at);
            // SAFETY: nothing is bound into it any more.
            unsafe { self.device.device.free_memory(block.memory, None) };
        } else {
            block.emptied = Some(Instant::now());
            self.trim_empty(&mut blocks);
        }
    }
}

fn can_drop_block(block: &Block, reserve: &mut Option<(u32, u64, u64)>) -> bool {
    if let Some((kind, bytes, free)) = reserve
        && !block.dedicated
        && block.shared
        && block.kind == *kind
    {
        if free.saturating_sub(block.size) < *bytes {
            return false;
        }
        *free = free.saturating_sub(block.size);
    }
    true
}

impl Drop for Heap {
    fn drop(&mut self) {
        let blocks = self
            .blocks
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        for block in &blocks.blocks {
            // SAFETY: every image bound into it went before the heap did,
            // each holding the heap.
            unsafe { self.device.device.free_memory(block.memory, None) };
        }
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        self.heap.give_back(self);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Ranges(Vec<(u64, u64)>);

impl Ranges {
    fn new(size: u64) -> Self {
        Self(vec![(0, size)])
    }

    /// Where `size` bytes aligned to `align` go in the free range that
    /// leaves the least room over, and how large that range is.
    fn fit(&self, size: u64, align: u64) -> Option<(u64, u64)> {
        self.0
            .iter()
            .filter_map(|&(start, end)| {
                let at = start.next_multiple_of(align);
                (at.checked_add(size)? <= end).then_some((at, end - start))
            })
            .min_by_key(|&(_, room)| room)
    }

    fn take(&mut self, at: u64, size: u64) {
        let Some(index) = self
            .0
            .iter()
            .position(|&(start, end)| start <= at && at + size <= end)
        else {
            return;
        };
        let (start, end) = self.0.remove(index);
        let rest = [(start, at), (at + size, end)];
        for (offset, piece) in rest.into_iter().filter(|(s, e)| s < e).enumerate() {
            self.0.insert(index + offset, piece);
        }
    }

    fn give(&mut self, at: u64, size: u64) {
        let index = self.0.partition_point(|&(start, _)| start < at);
        self.0.insert(index, (at, at + size));
        if index + 1 < self.0.len() && self.0[index].1 == self.0[index + 1].0 {
            self.0[index].1 = self.0.remove(index + 1).1;
        }
        if index > 0 && self.0[index - 1].1 == self.0[index].0 {
            self.0[index - 1].1 = self.0.remove(index).1;
        }
    }

    fn whole(&self, size: u64) -> bool {
        self.0 == [(0, size)]
    }

    fn total(&self) -> u64 {
        self.0.iter().map(|(start, end)| end - start).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::Ranges;

    #[test]
    fn what_is_taken_is_aligned_and_given_back_joins_its_neighbours() {
        let mut free = Ranges::new(100);
        let (first, _) = free.fit(10, 1).unwrap();
        free.take(first, 10);
        let (second, _) = free.fit(20, 16).unwrap();
        assert_eq!((first, second), (0, 16));
        free.take(second, 20);
        assert_eq!(free.0, [(10, 16), (36, 100)]);
        free.give(first, 10);
        assert_eq!(free.0, [(0, 16), (36, 100)]);
        free.give(second, 20);
        assert!(free.whole(100));
    }

    #[test]
    fn the_tightest_range_is_chosen_and_too_large_fits_none() {
        let mut free = Ranges::new(100);
        free.take(10, 20);
        free.take(40, 50);
        // Free now: 0..10, 30..40, 90..100.
        assert_eq!(free.fit(8, 1), Some((0, 10)));
        free.take(30, 2);
        assert_eq!(free.fit(8, 1), Some((32, 8)));
        assert_eq!(free.fit(11, 1), None);
        assert_eq!(free.total(), 28);
    }
}
