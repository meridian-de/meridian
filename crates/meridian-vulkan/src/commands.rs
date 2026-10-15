//! Commands recorded and run on a queue, and what a run uses kept alive
//! until the GPU is done with it.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{
    any::Any,
    cell::{Cell, RefCell},
    os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd},
    sync::{Arc, PoisonError},
    time::Duration,
};

use ash::vk;

use crate::{Called, Device, Queue, VulkanError};

/// A binary semaphore, signaled by one run and waited for by another, or
/// by whoever its sync file is handed to.
pub struct Semaphore {
    device: Arc<Device>,
    pub semaphore: vk::Semaphore,
    spare: bool,
}

impl Semaphore {
    /// One that can be handed out as a sync file once a run signals it.
    ///
    /// # Errors
    /// When the GPU cannot make it.
    pub fn exportable(device: &Arc<Device>) -> Result<Self, VulkanError> {
        let mut export = vk::ExportSemaphoreCreateInfo::default()
            .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut export);
        // SAFETY: the info is valid for the call.
        let semaphore =
            unsafe { device.device.create_semaphore(&info, None) }.called("making a semaphore")?;
        Ok(Self {
            device: Arc::clone(device),
            semaphore,
            spare: false,
        })
    }

    /// One the GPU waits on that signals with `sync_file`.
    ///
    /// # Errors
    /// When the GPU does not take the sync file.
    pub fn from_sync_file(device: &Arc<Device>, sync_file: OwnedFd) -> Result<Self, VulkanError> {
        let spare = device
            .spare_semaphores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        let semaphore = match spare {
            Some(semaphore) => semaphore,
            // SAFETY: the info is valid for the call.
            None => unsafe {
                device
                    .device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            }
            .called("making a semaphore")?,
        };
        let made = Self {
            device: Arc::clone(device),
            semaphore,
            spare: true,
        };
        let fd = sync_file.as_raw_fd();
        // Sync files are only ever imported temporarily: the payload goes
        // with the first wait.
        let info = vk::ImportSemaphoreFdInfoKHR::default()
            .semaphore(semaphore)
            .flags(vk::SemaphoreImportFlags::TEMPORARY)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD)
            .fd(fd);
        // SAFETY: the info is valid for the call; Vulkan owns the
        // descriptor once the import succeeds, and only then.
        unsafe { device.semaphore_fd.import_semaphore_fd(&info) }
            .called("waiting for a sync file")?;
        let _ = sync_file.into_raw_fd();
        Ok(made)
    }

    /// The sync file of the run that signals this, which it was just
    /// submitted to. Taking it unsignals the semaphore.
    ///
    /// # Errors
    /// When the GPU cannot export it.
    pub fn export_sync_file(&self) -> Result<OwnedFd, VulkanError> {
        let info = vk::SemaphoreGetFdInfoKHR::default()
            .semaphore(self.semaphore)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        // SAFETY: a signal of this semaphore was submitted, as SYNC_FD
        // export asks.
        let fd = unsafe { self.device.semaphore_fd.get_semaphore_fd(&info) }
            .called("handing out a sync file")?;
        // SAFETY: the descriptor is new, and the caller's alone.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    pub fn wait_info(&self, stage: vk::PipelineStageFlags2) -> vk::SemaphoreSubmitInfo<'static> {
        vk::SemaphoreSubmitInfo::default()
            .semaphore(self.semaphore)
            .stage_mask(stage)
    }
}

impl Drop for Semaphore {
    fn drop(&mut self) {
        if self.spare {
            self.device
                .spare_semaphores
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(self.semaphore);
            return;
        }
        // SAFETY: no run that uses it is still running: runs keep what they
        // use until they end.
        unsafe { self.device.device.destroy_semaphore(self.semaphore, None) };
    }
}

/// One command buffer, run on a queue and waited for before it is recorded
/// again.
pub struct Commands {
    device: Arc<Device>,
    queue: Queue,
    pool: vk::CommandPool,
    pub buffer: vk::CommandBuffer,
    fence: vk::Fence,
    running: Cell<bool>,
    /// What the run uses, kept alive until it ends.
    kept: RefCell<Vec<Box<dyn Any>>>,
    timer: Option<vk::QueryPool>,
    timed: Cell<bool>,
}

impl Commands {
    /// # Errors
    /// When the GPU cannot make them.
    pub fn new(device: &Arc<Device>, queue: Queue) -> Result<Self, VulkanError> {
        let raw = &device.device;
        let info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(queue.family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        // SAFETY: the info is valid for the call.
        let pool =
            unsafe { raw.create_command_pool(&info, None) }.called("making a command pool")?;
        let destroy_pool = |error| {
            // SAFETY: nothing was allocated from it that is in use.
            unsafe { raw.destroy_command_pool(pool, None) };
            error
        };
        // SAFETY: the info is valid for the call.
        let buffer = unsafe {
            raw.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1),
            )
        }
        .called("making a command buffer")
        .map_err(destroy_pool)?[0];
        // SAFETY: the info is valid for the call.
        let fence = unsafe { raw.create_fence(&vk::FenceCreateInfo::default(), None) }
            .called("making a fence")
            .map_err(destroy_pool)?;
        let timer = device.timestamp_period.and_then(|_| {
            let info = vk::QueryPoolCreateInfo::default()
                .query_type(vk::QueryType::TIMESTAMP)
                .query_count(2);
            // SAFETY: the info is valid for the call.
            unsafe { raw.create_query_pool(&info, None) }.ok()
        });
        Ok(Self {
            device: Arc::clone(device),
            queue,
            pool,
            buffer,
            fence,
            running: Cell::new(false),
            kept: RefCell::default(),
            timer,
            timed: Cell::new(false),
        })
    }

    /// Starts recording anew, after the last run ended.
    ///
    /// # Errors
    /// When the GPU fails.
    pub fn begin(&self) -> Result<vk::CommandBuffer, VulkanError> {
        self.wait(None)?;
        let raw = &self.device.device;
        // SAFETY: the buffer is not running: the last run was waited for.
        unsafe {
            raw.reset_command_buffer(self.buffer, vk::CommandBufferResetFlags::empty())
                .called("resetting commands")?;
            raw.begin_command_buffer(
                self.buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
            .called("recording commands")?;
            if let Some(timer) = self.timer {
                raw.cmd_reset_query_pool(self.buffer, timer, 0, 2);
                raw.cmd_write_timestamp2(self.buffer, vk::PipelineStageFlags2::NONE, timer, 0);
            }
        }
        self.timed.set(false);
        Ok(self.buffer)
    }

    /// Keeps `value` alive until the run being recorded ends.
    pub fn keep(&self, value: impl Any) {
        self.kept.borrow_mut().push(Box::new(value));
    }

    /// Runs what was recorded, after `wait` and before `signal`.
    ///
    /// # Errors
    /// When the GPU fails.
    pub fn submit(
        &self,
        wait: &[vk::SemaphoreSubmitInfo<'_>],
        signal: &[vk::SemaphoreSubmitInfo<'_>],
    ) -> Result<(), VulkanError> {
        let raw = &self.device.device;
        let buffers = [vk::CommandBufferSubmitInfo::default().command_buffer(self.buffer)];
        let submit = vk::SubmitInfo2::default()
            .command_buffer_infos(&buffers)
            .wait_semaphore_infos(wait)
            .signal_semaphore_infos(signal);
        // SAFETY: the recording is done and the queue is the pool's family's.
        unsafe {
            if let Some(timer) = self.timer {
                raw.cmd_write_timestamp2(
                    self.buffer,
                    vk::PipelineStageFlags2::ALL_COMMANDS,
                    timer,
                    1,
                );
            }
            raw.end_command_buffer(self.buffer)
                .called("recording commands")?;
            raw.queue_submit2(self.queue.queue, std::slice::from_ref(&submit), self.fence)
                .called("running commands")?;
        }
        self.running.set(true);
        self.timed.set(self.timer.is_some());
        Ok(())
    }

    /// How long the GPU took over the last run, once and only once it has
    /// ended; none where the queue keeps no time.
    pub fn gpu_time(&self) -> Option<Duration> {
        let (Some(timer), Some(period)) = (self.timer, self.device.timestamp_period) else {
            return None;
        };
        if !self.timed.get() || !self.done().unwrap_or(false) {
            return None;
        }
        self.timed.set(false);
        let mut ticks = [0u64; 2];
        // SAFETY: the run that wrote both timestamps ended.
        unsafe {
            self.device.device.get_query_pool_results(
                timer,
                0,
                &mut ticks,
                vk::QueryResultFlags::TYPE_64,
            )
        }
        .ok()?;
        let nanos = ticks[1].saturating_sub(ticks[0]) as f64 * f64::from(period);
        Some(Duration::from_nanos(nanos as u64))
    }

    /// Whether the last run ended, without waiting; what it used is let go
    /// of if so.
    ///
    /// # Errors
    /// When the GPU is lost.
    pub fn done(&self) -> Result<bool, VulkanError> {
        if !self.running.get() {
            return Ok(true);
        }
        // SAFETY: the fence is this one's.
        let signalled = unsafe { self.device.device.get_fence_status(self.fence) }
            .called("asking whether the GPU is done")?;
        if signalled {
            self.ended()?;
        }
        Ok(signalled)
    }

    /// Waits for the last run to end, `timeout` at most, none for as long
    /// as it takes.
    ///
    /// # Errors
    /// When the GPU fails, or does not end the run in time.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<(), VulkanError> {
        if !self.running.get() {
            return Ok(());
        }
        let nanos = timeout.map_or(u64::MAX, |timeout| {
            u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX)
        });
        // SAFETY: the fence is this one's.
        unsafe {
            self.device
                .device
                .wait_for_fences(&[self.fence], true, nanos)
        }
        .called("waiting for the GPU")?;
        self.ended()
    }

    fn ended(&self) -> Result<(), VulkanError> {
        self.running.set(false);
        self.kept.borrow_mut().clear();
        // SAFETY: the fence is signaled and no run is pending on it.
        unsafe { self.device.device.reset_fences(&[self.fence]) }.called("waiting for the GPU")
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        // What a hung GPU never finishes is left to it rather than freed
        // under it.
        if self.wait(Some(Duration::from_secs(1))).is_err() {
            std::mem::forget(std::mem::take(self.kept.get_mut()));
            return;
        }
        let raw = &self.device.device;
        // SAFETY: the last run ended.
        unsafe {
            raw.destroy_fence(self.fence, None);
            raw.destroy_command_pool(self.pool, None);
            if let Some(timer) = self.timer {
                raw.destroy_query_pool(timer, None);
            }
        }
    }
}
