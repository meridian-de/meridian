//! Commands recorded and run on a queue, and what a run uses kept alive
//! until the GPU is done with it.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{
    any::Any,
    cell::{Cell, RefCell},
    os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd},
    sync::{
        Arc, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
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

/// One timeline semaphore that every run signals as it ends, each with the
/// next value: whether a run ended is one comparison with the value last
/// read, and reading it once tells for every run.
pub struct Timeline {
    device: Arc<Device>,
    semaphore: vk::Semaphore,
    last: AtomicU64,
    reached: AtomicU64,
}

impl Timeline {
    /// # Errors
    /// When the GPU cannot make it.
    pub fn new(device: &Arc<Device>) -> Result<Arc<Self>, VulkanError> {
        let mut timeline = vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(vk::SemaphoreType::TIMELINE)
            .initial_value(0);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut timeline);
        // SAFETY: the info is valid for the call.
        let semaphore =
            unsafe { device.device.create_semaphore(&info, None) }.called("making a timeline")?;
        Ok(Arc::new(Self {
            device: Arc::clone(device),
            semaphore,
            last: AtomicU64::new(0),
            reached: AtomicU64::new(0),
        }))
    }

    fn next(&self) -> u64 {
        self.last.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub(crate) fn upcoming(&self) -> u64 {
        self.last.load(Ordering::Relaxed) + 1
    }

    pub(crate) fn submitted(&self, value: u64) -> bool {
        self.last.load(Ordering::Relaxed) >= value
    }

    /// Whether the GPU reached `value` by the time it was last read.
    pub fn known_reached(&self, value: u64) -> bool {
        self.reached.load(Ordering::Relaxed) >= value
    }

    /// Reads how far the GPU got.
    ///
    /// # Errors
    /// When the GPU is lost.
    pub fn read(&self) -> Result<(), VulkanError> {
        // SAFETY: the semaphore is this one's, and a timeline.
        let value = unsafe {
            self.device
                .device
                .get_semaphore_counter_value(self.semaphore)
        }
        .called("asking whether the GPU is done")?;
        self.reached.fetch_max(value, Ordering::Relaxed);
        Ok(())
    }

    pub(crate) fn reached(&self, value: u64) -> Result<bool, VulkanError> {
        if !self.known_reached(value) {
            self.read()?;
        }
        Ok(self.known_reached(value))
    }

    pub(crate) fn wait(&self, value: u64, nanos: u64) -> Result<(), VulkanError> {
        if self.known_reached(value) {
            return Ok(());
        }
        let semaphores = [self.semaphore];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        // SAFETY: the info is valid for the call.
        unsafe { self.device.device.wait_semaphores(&info, nanos) }
            .called("waiting for the GPU")?;
        self.reached.fetch_max(value, Ordering::Relaxed);
        Ok(())
    }
}

impl Drop for Timeline {
    fn drop(&mut self) {
        // SAFETY: every run that signals it holds it, so none is running.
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
    timeline: Arc<Timeline>,
    ticket: Cell<Option<u64>>,
    /// What the run uses, kept alive until it ends.
    kept: RefCell<Vec<Box<dyn Any>>>,
    timer: Option<vk::QueryPool>,
    timed: Cell<bool>,
}

impl Commands {
    /// Commands whose runs signal `timeline` as they end.
    ///
    /// # Errors
    /// When the GPU cannot make them.
    pub fn new(
        device: &Arc<Device>,
        queue: Queue,
        timeline: &Arc<Timeline>,
    ) -> Result<Self, VulkanError> {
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
            timeline: Arc::clone(timeline),
            ticket: Cell::new(None),
            kept: RefCell::default(),
            timer,
            timed: Cell::new(false),
        })
    }

    /// The value the timeline reaches as the last run ends; none when
    /// nothing runs.
    pub fn ticket(&self) -> Option<u64> {
        self.ticket.get()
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
        let ticket = self.timeline.next();
        let signal: Vec<_> = signal
            .iter()
            .copied()
            .chain([vk::SemaphoreSubmitInfo::default()
                .semaphore(self.timeline.semaphore)
                .value(ticket)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)])
            .collect();
        let buffers = [vk::CommandBufferSubmitInfo::default().command_buffer(self.buffer)];
        let submit = vk::SubmitInfo2::default()
            .command_buffer_infos(&buffers)
            .wait_semaphore_infos(wait)
            .signal_semaphore_infos(&signal);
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
            raw.queue_submit2(
                self.queue.queue,
                std::slice::from_ref(&submit),
                vk::Fence::null(),
            )
            .called("running commands")?;
        }
        self.ticket.set(Some(ticket));
        self.timed.set(self.timer.is_some());
        Ok(())
    }

    /// How long the GPU took over the last run, once and only once it is
    /// known to have ended; none where the queue keeps no time.
    pub fn gpu_time(&self) -> Option<Duration> {
        let (Some(timer), Some(period)) = (self.timer, self.device.timestamp_period) else {
            return None;
        };
        if !self.timed.get() || !self.known_done() {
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
        let Some(ticket) = self.ticket.get() else {
            return Ok(true);
        };
        let ended = self.timeline.reached(ticket)?;
        if ended {
            self.ended();
        }
        Ok(ended)
    }

    /// Whether the last run ended by the time the timeline was last read;
    /// what it used is let go of if so.
    pub fn known_done(&self) -> bool {
        let ended = self
            .ticket
            .get()
            .is_none_or(|ticket| self.timeline.known_reached(ticket));
        if ended {
            self.ended();
        }
        ended
    }

    /// Waits for the last run to end, `timeout` at most, none for as long
    /// as it takes.
    ///
    /// # Errors
    /// When the GPU fails, or does not end the run in time.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<(), VulkanError> {
        let Some(ticket) = self.ticket.get() else {
            return Ok(());
        };
        let nanos = timeout.map_or(u64::MAX, |timeout| {
            u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX)
        });
        self.timeline.wait(ticket, nanos)?;
        self.ended();
        Ok(())
    }

    fn ended(&self) {
        self.ticket.set(None);
        self.kept.borrow_mut().clear();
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
            raw.destroy_command_pool(self.pool, None);
            if let Some(timer) = self.timer {
                raw.destroy_query_pool(timer, None);
            }
        }
    }
}
