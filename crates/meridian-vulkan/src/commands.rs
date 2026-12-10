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
        device.ensure_alive("making a semaphore")?;
        let mut export = vk::ExportSemaphoreCreateInfo::default()
            .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut export);
        // SAFETY: the info is valid for the call.
        let semaphore = unsafe { device.device.create_semaphore(&info, None) }
            .called_on(device, "making a semaphore")?;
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
        device.ensure_alive("waiting for a sync file")?;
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
            .called_on(device, "making a semaphore")?,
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
            .called_on(device, "waiting for a sync file")?;
        let _ = sync_file.into_raw_fd();
        Ok(made)
    }

    /// The sync file of the run that signals this, which it was just
    /// submitted to; none when the run has ended already, as the software
    /// device has it once it hands one out. Taking it unsignals the
    /// semaphore.
    ///
    /// # Errors
    /// When the GPU cannot export it.
    pub fn export_sync_file(&self) -> Result<Option<OwnedFd>, VulkanError> {
        self.device.ensure_alive("handing out a sync file")?;
        let info = vk::SemaphoreGetFdInfoKHR::default()
            .semaphore(self.semaphore)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        // SAFETY: a signal of this semaphore was submitted, as SYNC_FD
        // export asks.
        let fd = unsafe { self.device.semaphore_fd.get_semaphore_fd(&info) }
            .called_on(&self.device, "handing out a sync file")?;
        // SAFETY: the descriptor is new, and the caller's alone; -1 is
        // a payload already signaled.
        Ok((fd != -1).then(|| unsafe { OwnedFd::from_raw_fd(fd) }))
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
        device.ensure_alive("making a timeline")?;
        let mut timeline = vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(vk::SemaphoreType::TIMELINE)
            .initial_value(0);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut timeline);
        // SAFETY: the info is valid for the call.
        let semaphore = unsafe { device.device.create_semaphore(&info, None) }
            .called_on(device, "making a timeline")?;
        Ok(Arc::new(Self {
            device: Arc::clone(device),
            semaphore,
            last: AtomicU64::new(0),
            reached: AtomicU64::new(0),
        }))
    }

    fn next(&self) -> u64 {
        self.last.fetch_add(1, Ordering::Release) + 1
    }

    fn rollback(&self, ticket: u64) {
        let _ =
            self.last
                .compare_exchange(ticket, ticket - 1, Ordering::Release, Ordering::Relaxed);
    }

    pub(crate) fn upcoming(&self) -> u64 {
        self.last.load(Ordering::Acquire) + 1
    }

    pub(crate) fn submitted(&self, value: u64) -> bool {
        self.last.load(Ordering::Acquire) >= value
    }

    /// Whether the GPU reached `value` by the time it was last read.
    pub fn known_reached(&self, value: u64) -> bool {
        self.reached.load(Ordering::Acquire) >= value
    }

    /// Reads how far the GPU got.
    ///
    /// # Errors
    /// When the GPU is lost.
    pub fn read(&self) -> Result<(), VulkanError> {
        self.device.ensure_alive("asking whether the GPU is done")?;
        // SAFETY: the semaphore is this one's, and a timeline.
        let value = unsafe {
            self.device
                .device
                .get_semaphore_counter_value(self.semaphore)
        }
        .called_on(&self.device, "asking whether the GPU is done")?;
        self.reached.fetch_max(value, Ordering::Release);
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
        self.device.ensure_alive("waiting for the GPU")?;
        let semaphores = [self.semaphore];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        // SAFETY: the info is valid for the call.
        unsafe { self.device.device.wait_semaphores(&info, nanos) }
            .called_on(&self.device, "waiting for the GPU")?;
        self.reached.fetch_max(value, Ordering::Release);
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
    timed: Cell<Option<u64>>,
    marks: RefCell<Vec<Pass>>,
}

/// A pass marked in a run: the size of what it drew into, and the shader
/// that drew it, or what else it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pass {
    pub size: (u32, u32),
    pub what: &'static str,
}

/// The most passes of a run timed apart; those after are counted with the
/// run's end.
const MARKS: u32 = 62;
const END: u32 = MARKS + 1;

/// How long the GPU took over a run, and over each pass marked in it.
#[derive(Debug, Default)]
pub struct Took {
    pub run: Duration,
    pub passes: Vec<(Pass, Duration)>,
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
        device.ensure_alive("making a command pool")?;
        let raw = &device.device;
        let info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(queue.family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        // SAFETY: the info is valid for the call.
        let pool = unsafe { raw.create_command_pool(&info, None) }
            .called_on(device, "making a command pool")?;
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
        .called_on(device, "making a command buffer")
        .map_err(destroy_pool)?[0];
        let timer = device.timestamp_period.and_then(|_| {
            let info = vk::QueryPoolCreateInfo::default()
                .query_type(vk::QueryType::TIMESTAMP)
                .query_count(END + 1);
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
            timed: Cell::new(None),
            marks: RefCell::default(),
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
        self.device.ensure_alive("recording commands")?;
        self.wait(None)?;
        let raw = &self.device.device;
        // SAFETY: the buffer is not running: the last run was waited for.
        unsafe {
            raw.reset_command_buffer(self.buffer, vk::CommandBufferResetFlags::empty())
                .called_on(&self.device, "resetting commands")?;
            raw.begin_command_buffer(
                self.buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
            .called_on(&self.device, "recording commands")?;
            if let Some(timer) = self.timer {
                raw.cmd_reset_query_pool(self.buffer, timer, 0, END + 1);
                raw.cmd_write_timestamp2(self.buffer, vk::PipelineStageFlags2::NONE, timer, 0);
            }
        }
        self.timed.set(None);
        self.marks.borrow_mut().clear();
        Ok(self.buffer)
    }

    pub(crate) fn reset(&self) {
        if !self.device.is_lost() {
            // SAFETY: the buffer was never submitted, so resetting it returns
            // it to the initial state.
            let _ = unsafe {
                self.device
                    .device
                    .reset_command_buffer(self.buffer, vk::CommandBufferResetFlags::empty())
            };
        }
        self.timed.set(None);
        self.marks.borrow_mut().clear();
    }

    /// Marks the end of `pass`, for its time to be told apart from the rest
    /// of the run's.
    pub fn mark(&self, pass: Pass) {
        let Some(timer) = self.timer else {
            return;
        };
        let mut marks = self.marks.borrow_mut();
        let Ok(at) = u32::try_from(marks.len() + 1) else {
            return;
        };
        if at > MARKS {
            return;
        }
        // SAFETY: the buffer is recording, and the query was reset as it began.
        unsafe {
            self.device.device.cmd_write_timestamp2(
                self.buffer,
                vk::PipelineStageFlags2::ALL_COMMANDS,
                timer,
                at,
            );
        }
        marks.push(pass);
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
        self.submit_with(
            || {
                // SAFETY: the buffer is recording and the query was reset as it began.
                unsafe {
                    if let Some(timer) = self.timer {
                        raw.cmd_write_timestamp2(
                            self.buffer,
                            vk::PipelineStageFlags2::ALL_COMMANDS,
                            timer,
                            END,
                        );
                    }
                    raw.end_command_buffer(self.buffer)
                        .called_on(&self.device, "recording commands")
                }
            },
            |ticket| {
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
                // SAFETY: the recording ended above and the queue is the pool's family's.
                unsafe {
                    raw.queue_submit2(
                        self.queue.queue,
                        std::slice::from_ref(&submit),
                        vk::Fence::null(),
                    )
                }
                .called_on(&self.device, "running commands")
            },
        )
    }

    fn submit_with(
        &self,
        end: impl FnOnce() -> Result<(), VulkanError>,
        run: impl FnOnce(u64) -> Result<(), VulkanError>,
    ) -> Result<(), VulkanError> {
        self.device.ensure_alive("running commands")?;
        end()?;
        let _queue = self.device.lock_queue_for(self.queue.queue);
        let ticket = self.timeline.next();
        if let Err(error) = run(ticket) {
            self.timeline.rollback(ticket);
            return Err(error);
        }
        self.ticket.set(Some(ticket));
        self.timed.set(self.timer.is_some().then_some(ticket));
        Ok(())
    }

    /// How long the GPU took over the last run, with its timeline ticket,
    /// once and only once it is known to have ended; none where the queue
    /// keeps no time.
    pub fn gpu_time(&self) -> Option<(u64, Took)> {
        let (Some(timer), Some(period)) = (self.timer, self.device.timestamp_period) else {
            return None;
        };
        let ticket = self.timed.get()?;
        if !self.known_done() {
            return None;
        }
        self.timed.set(None);
        let marks = self.marks.borrow();
        let mut ticks = vec![0u64; marks.len() + 1];
        let mut end = [0u64];
        // SAFETY: the run that wrote these timestamps ended.
        unsafe {
            let raw = &self.device.device;
            raw.get_query_pool_results(timer, 0, &mut ticks, vk::QueryResultFlags::TYPE_64)
                .called_on(&self.device, "reading GPU timestamps")
                .ok()?;
            raw.get_query_pool_results(timer, END, &mut end, vk::QueryResultFlags::TYPE_64)
                .called_on(&self.device, "reading GPU timestamps")
                .ok()?;
        }
        let between = |from: u64, to: u64| {
            Duration::from_nanos((to.saturating_sub(from) as f64 * f64::from(period)) as u64)
        };
        Some((
            ticket,
            Took {
                run: between(ticks[0], end[0]),
                passes: marks
                    .iter()
                    .zip(ticks.windows(2))
                    .map(|(&pass, pair)| (pass, between(pair[0], pair[1])))
                    .collect(),
            },
        ))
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
        // Resources still referenced by a hung GPU stay leaked instead of freed
        // in flight. Once the logical device is lost, execution has stopped so kept
        // resources and pools are destroyed cleanly instead of leaking Device.
        if let Err(error) = self.wait(Some(Duration::from_secs(1)))
            && !error.is_device_lost()
            && !self.device.is_lost()
        {
            std::mem::forget(std::mem::take(self.kept.get_mut()));
            return;
        }
        self.kept.get_mut().clear();
        let raw = &self.device.device;
        // SAFETY: the last run ended or the logical device is lost.
        unsafe {
            raw.destroy_command_pool(self.pool, None);
            if let Some(timer) = self.timer {
                raw.destroy_query_pool(timer, None);
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn open_gpu_device() -> Option<Arc<Device>> {
    let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("renderD"))
        })
        .collect();
    nodes.sort();
    let opened = nodes.first().and_then(|path| {
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .open(path)
            .ok()?;
        let node = rustix::fs::fstat(&file).ok()?.st_rdev;
        Device::open(Some(node), crate::Priority::Normal, true).ok()
    });
    if let Some(device) = opened {
        return Some(device);
    }
    assert!(
        std::env::var_os("MERIDIAN_TESTS_WITHOUT_GPU").is_some(),
        "no render node; MERIDIAN_TESTS_WITHOUT_GPU=1 runs the tests in software"
    );
    None
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, mpsc},
        thread::JoinHandle,
        time::Duration,
    };

    use super::{Commands, Device, Queue, Timeline, open_gpu_device};

    fn spawn_submit(
        device: &Arc<Device>,
        queue: Queue,
        timeline: &Arc<Timeline>,
    ) -> (mpsc::Receiver<()>, mpsc::Receiver<()>, JoinHandle<()>) {
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker_device = Arc::clone(device);
        let worker_timeline = Arc::clone(timeline);
        let worker = std::thread::spawn(move || {
            let commands =
                Commands::new(&worker_device, queue, &worker_timeline).expect("queue commands");
            commands.begin().expect("begin");
            let _ = ready_tx.send(());
            commands.submit(&[], &[]).expect("submit");
            let _ = done_tx.send(());
            commands.wait(None).expect("wait");
        });
        (ready_rx, done_rx, worker)
    }

    #[test]
    fn submit_locks_its_own_queue_instead_of_graphics() {
        let Some(device) = open_gpu_device() else {
            return;
        };
        let video = device
            .video_encode
            .map(|encode| encode.queue)
            .filter(|queue| queue.queue != device.graphics.queue)
            .expect("a distinct non-graphics queue");
        let timeline = Timeline::new(&device).expect("a timeline");

        let graphics_guard = device.lock_queue();
        let (ready_rx, done_rx, worker) = spawn_submit(&device, video, &timeline);
        ready_rx.recv().expect("worker ready");
        let unblocked = done_rx.recv_timeout(Duration::from_millis(500)).is_ok();
        drop(graphics_guard);
        worker.join().expect("worker joined");
        assert!(
            unblocked,
            "submitting on a non-graphics queue must not block on the graphics queue lock"
        );

        let video_guard = device
            .lock_queue_for(video.queue)
            .expect("video queue lock");
        let (ready_rx, done_rx, worker) = spawn_submit(&device, video, &timeline);
        ready_rx.recv().expect("worker ready");
        let bypassed = done_rx.recv_timeout(Duration::from_millis(100)).is_ok();
        drop(video_guard);
        let finished = done_rx.recv_timeout(Duration::from_secs(2)).is_ok();
        worker.join().expect("worker joined");
        assert!(
            !bypassed,
            "submitting on a non-graphics queue must serialize on that queue's lock"
        );
        assert!(
            finished,
            "submit must complete once its queue lock is released"
        );
        assert_eq!(device.validation_errors(), 0);
    }

    #[test]
    fn submit_failure_does_not_leak_timeline_ticket() {
        let device =
            super::Device::open(None, crate::Priority::Normal, true).expect("a Vulkan device");
        let timeline = Timeline::new(&device).expect("a timeline");
        let commands = Commands::new(&device, device.graphics, &timeline).expect("commands");
        assert_eq!(timeline.upcoming(), 1);

        let end_err = commands.submit_with(
            || {
                Err(crate::VulkanError::Call(
                    "recording commands",
                    ash::vk::Result::ERROR_OUT_OF_HOST_MEMORY,
                ))
            },
            |_| panic!("queue submit must not run when end_command_buffer fails"),
        );
        assert!(end_err.is_err());
        assert_eq!(timeline.upcoming(), 1);
        assert!(commands.ticket().is_none());

        let submit_err = commands.submit_with(
            || Ok(()),
            |ticket| {
                assert_eq!(ticket, 1);
                Err(crate::VulkanError::Call(
                    "running commands",
                    ash::vk::Result::ERROR_OUT_OF_HOST_MEMORY,
                ))
            },
        );
        assert!(submit_err.is_err());
        assert_eq!(timeline.upcoming(), 1);
        assert!(commands.ticket().is_none());

        let concurrent_err = commands.submit_with(
            || Ok(()),
            |ticket| {
                assert_eq!(ticket, 1);
                assert_eq!(timeline.next(), 2);
                Err(crate::VulkanError::Call(
                    "running commands",
                    ash::vk::Result::ERROR_OUT_OF_HOST_MEMORY,
                ))
            },
        );
        assert!(concurrent_err.is_err());
        assert_eq!(timeline.upcoming(), 3);
        assert!(commands.ticket().is_none());
        assert_eq!(device.validation_errors(), 0);
    }
}
