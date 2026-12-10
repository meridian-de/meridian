//! Low-latency `Communication`-role PipeWire call audio capture/playback and
//! optional PipeWire WebRTC acoustic echo cancellation (`libpipewire-module-echo-cancel`).

#![expect(
    unsafe_code,
    reason = "loads PipeWire's libpipewire-module-echo-cancel into the client context"
)]

use std::{
    cell::Cell,
    collections::VecDeque,
    ffi::{CString, c_void},
    ptr,
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use pipewire::{
    context::ContextRc,
    core::{CoreRc, Listener as CoreListener},
    keys,
    main_loop::MainLoopRc,
    properties::properties,
    spa::{pod::Pod, sys as spa_sys, utils::Direction},
    stream::{StreamFlags, StreamListener, StreamRc, StreamState},
    sys as pw_sys,
    types::ObjectType,
};

use crate::{PipeWireError, f32_format};

/// Default sample rate for calls and voice notes (48 kHz, native PipeWire & Opus rate).
pub const CALL_SAMPLE_RATE: u32 = 48_000;
/// Default PipeWire quantum for low-latency call audio (10 ms at 48 kHz).
pub const CALL_QUANTUM_FRAMES: u32 = 480;
/// Maximum queued playback audio in a call jitter buffer (120 ms).
const MAX_CALL_PLAYBACK_MS: usize = 120;

static AEC_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

/// Configuration for a full-duplex [`CallAudio`] session.
#[derive(Debug, Clone)]
pub struct CallAudioConfig {
    pub app_name: String,
    pub sample_rate: u32,
    pub channels: u8,
    pub quantum_frames: u32,
    /// Enable PipeWire's `libpipewire-module-echo-cancel` (WebRTC AEC + noise suppression).
    /// Falls back transparently to raw `Communication` streams if unavailable.
    pub echo_cancel: bool,
    /// Optional PipeWire input node name or serial (`AudioDevice::name` / `serial`).
    pub input_target: Option<String>,
    /// Optional PipeWire output node name or serial (`AudioDevice::name` / `serial`).
    pub output_target: Option<String>,
}

impl Default for CallAudioConfig {
    fn default() -> Self {
        Self {
            app_name: "Meridian".to_owned(),
            sample_rate: CALL_SAMPLE_RATE,
            channels: 1,
            quantum_frames: CALL_QUANTUM_FRAMES,
            echo_cancel: true,
            input_target: None,
            output_target: None,
        }
    }
}

/// Configuration for a standalone [`AudioCapture`] microphone stream (e.g. voice notes).
#[derive(Debug, Clone)]
pub struct AudioCaptureConfig {
    pub app_name: String,
    pub sample_rate: u32,
    pub channels: u8,
    pub quantum_frames: u32,
    pub input_target: Option<String>,
}

impl Default for AudioCaptureConfig {
    fn default() -> Self {
        Self {
            app_name: "Meridian".to_owned(),
            sample_rate: CALL_SAMPLE_RATE,
            channels: 1,
            quantum_frames: CALL_QUANTUM_FRAMES,
            input_target: None,
        }
    }
}

enum CallControl {
    Stop,
}

struct SharedCallState {
    playback_ring: Mutex<VecDeque<f32>>,
    max_playback_samples: usize,
    mic_muted: AtomicBool,
    speaker_muted: AtomicBool,
    input_level_bits: AtomicU32,
    output_level_bits: AtomicU32,
    alive: AtomicBool,
}

impl SharedCallState {
    fn new(sample_rate: u32, channels: usize) -> Self {
        let max_frames = ((sample_rate as usize) * MAX_CALL_PLAYBACK_MS / 1000)
            .max(CALL_QUANTUM_FRAMES as usize);
        Self {
            playback_ring: Mutex::new(VecDeque::new()),
            max_playback_samples: max_frames * channels.max(1),
            mic_muted: AtomicBool::new(false),
            speaker_muted: AtomicBool::new(false),
            input_level_bits: AtomicU32::new(0),
            output_level_bits: AtomicU32::new(0),
            alive: AtomicBool::new(true),
        }
    }

    fn push_playback(&self, samples: &[f32], channels: usize) {
        let mut ring = self
            .playback_ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        ring.extend(samples.iter().copied());
        if ring.len() > self.max_playback_samples {
            let excess = ring.len() - self.max_playback_samples;
            let drop_count = excess.next_multiple_of(channels.max(1)).min(ring.len());
            ring.drain(..drop_count);
        }
    }

    fn pull_playback(&self, out: &mut [f32]) {
        let muted = self.speaker_muted.load(Ordering::Acquire);
        let mut ring = self
            .playback_ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let avail = ring.len().min(out.len());
        if muted {
            ring.drain(..avail);
            out.fill(0.0);
            self.output_level_bits.store(0, Ordering::Release);
            return;
        }
        for slot in &mut out[..avail] {
            *slot = ring.pop_front().unwrap_or(0.0);
        }
        out[avail..].fill(0.0);
        let rms = compute_rms(&out[..avail]);
        self.output_level_bits
            .store(rms.to_bits(), Ordering::Release);
    }
}

/// Full-duplex low-latency PipeWire call audio session with optional WebRTC AEC/NS.
pub struct CallAudio {
    shared: Arc<SharedCallState>,
    channels: usize,
    sample_rate: u32,
    aec_active: bool,
    control: pipewire::channel::Sender<CallControl>,
    thread: Option<thread::JoinHandle<()>>,
}

impl CallAudio {
    /// Starts paired `Communication`-role PipeWire microphone capture and speaker
    /// playback streams. Captured interleaved `f32` PCM frames are delivered to
    /// `on_capture` on the PipeWire audio thread.
    ///
    /// # Errors
    /// When PipeWire cannot be reached, channel count is unsupported, or streams fail to start.
    pub fn start(
        config: CallAudioConfig,
        on_capture: impl FnMut(&[f32]) + Send + 'static,
    ) -> Result<Self, PipeWireError> {
        if !(1..=2).contains(&config.channels) {
            return Err(PipeWireError::InvalidConfig("channels must be 1 or 2"));
        }
        let channels = usize::from(config.channels);
        let sample_rate = config.sample_rate.clamp(8_000, 192_000);
        let shared = Arc::new(SharedCallState::new(sample_rate, channels));
        let (control_tx, control_rx) = pipewire::channel::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<bool, PipeWireError>>();

        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("meridian-call-audio".to_owned())
            .spawn(move || {
                run_call_thread(&config, &worker_shared, control_rx, &ready_tx, on_capture);
            })?;

        let aec_active = ready_rx.recv().map_err(|_| PipeWireError::ThreadEnded)??;
        Ok(Self {
            shared,
            channels,
            sample_rate,
            aec_active,
            control: control_tx,
            thread: Some(thread),
        })
    }

    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Whether PipeWire's WebRTC acoustic echo canceller module is active for this call.
    #[must_use]
    pub fn aec_active(&self) -> bool {
        self.aec_active
    }

    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Acquire)
    }

    /// Queues decoded remote call audio (`f32` PCM, matching `sample_rate` and `channels`).
    pub fn push_playback(&self, samples: &[f32]) {
        self.shared.push_playback(samples, self.channels);
    }

    /// Clears any buffered remote playback audio.
    pub fn clear_playback(&self) {
        self.shared
            .playback_ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Mutes or unmutes captured microphone audio (replaces samples with silence).
    pub fn set_mic_muted(&self, muted: bool) {
        self.shared.mic_muted.store(muted, Ordering::Release);
    }

    /// Mutes or unmutes speaker playback.
    pub fn set_speaker_muted(&self, muted: bool) {
        self.shared.speaker_muted.store(muted, Ordering::Release);
    }

    /// Latest microphone RMS level in `0.0..=1.0`.
    #[must_use]
    pub fn input_level(&self) -> f32 {
        f32::from_bits(self.shared.input_level_bits.load(Ordering::Acquire))
    }

    /// Latest speaker RMS level in `0.0..=1.0`.
    #[must_use]
    pub fn output_level(&self) -> f32 {
        f32::from_bits(self.shared.output_level_bits.load(Ordering::Acquire))
    }

    /// Stops the call audio session and waits for its PipeWire thread to exit.
    /// Avoid calling on the UI main loop; dropping [`CallAudio`] stops asynchronously.
    pub fn stop(mut self) {
        let _ = self.control.send(CallControl::Stop);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CallAudio {
    fn drop(&mut self) {
        let _ = self.control.send(CallControl::Stop);
        // Detach instead of joining on the caller thread so dropping on a UI main loop
        // cannot block or deadlock waiting for PipeWire teardown.
        drop(self.thread.take());
    }
}

/// Standalone microphone capture stream for voice-note recording or audio-only input.
pub struct AudioCapture {
    shared: Arc<SharedCallState>,
    sample_rate: u32,
    channels: usize,
    control: pipewire::channel::Sender<CallControl>,
    thread: Option<thread::JoinHandle<()>>,
}

impl AudioCapture {
    /// Starts a PipeWire microphone capture stream delivering interleaved `f32` PCM
    /// chunks to `on_capture`.
    ///
    /// # Errors
    /// When PipeWire cannot be reached or channel count is unsupported.
    pub fn start(
        config: AudioCaptureConfig,
        on_capture: impl FnMut(&[f32]) + Send + 'static,
    ) -> Result<Self, PipeWireError> {
        if !(1..=2).contains(&config.channels) {
            return Err(PipeWireError::InvalidConfig("channels must be 1 or 2"));
        }
        let channels = usize::from(config.channels);
        let sample_rate = config.sample_rate.clamp(8_000, 192_000);
        let shared = Arc::new(SharedCallState::new(sample_rate, channels));
        let (control_tx, control_rx) = pipewire::channel::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), PipeWireError>>();

        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("meridian-audio-capture".to_owned())
            .spawn(move || {
                run_capture_thread(&config, &worker_shared, control_rx, &ready_tx, on_capture);
            })?;

        ready_rx.recv().map_err(|_| PipeWireError::ThreadEnded)??;
        Ok(Self {
            shared,
            sample_rate,
            channels,
            control: control_tx,
            thread: Some(thread),
        })
    }

    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.mic_muted.store(muted, Ordering::Release);
    }

    #[must_use]
    pub fn input_level(&self) -> f32 {
        f32::from_bits(self.shared.input_level_bits.load(Ordering::Acquire))
    }

    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Acquire)
    }

    /// Stops capture and waits for the PipeWire worker thread to exit.
    /// Avoid calling on the UI main loop; dropping [`AudioCapture`] stops asynchronously.
    pub fn stop(mut self) {
        let _ = self.control.send(CallControl::Stop);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        let _ = self.control.send(CallControl::Stop);
        drop(self.thread.take());
    }
}

struct EchoCancelModule {
    raw: Rc<Cell<*mut pw_sys::pw_impl_module>>,
    hook: *mut spa_sys::spa_hook,
    source_name: String,
    sink_name: String,
}

static AEC_MODULE_EVENTS: pw_sys::pw_impl_module_events = pw_sys::pw_impl_module_events {
    version: pw_sys::PW_VERSION_IMPL_MODULE_EVENTS,
    destroy: Some(on_aec_module_destroy),
    free: None,
    initialized: None,
    registered: None,
};

/// # Safety
/// Must only be invoked by PipeWire with `data` either null or pointing to a
/// live `Cell<*mut pw_sys::pw_impl_module>` registered via
/// `pw_impl_module_add_listener`.
unsafe extern "C" fn on_aec_module_destroy(data: *mut c_void) {
    if !data.is_null() {
        // SAFETY: `data` points to `EchoCancelModule::raw`, kept alive while
        // the listener hook is registered on the PipeWire main-loop thread.
        unsafe { &*data.cast::<Cell<*mut pw_sys::pw_impl_module>>() }.set(ptr::null_mut());
    }
}

impl EchoCancelModule {
    fn load(context: &ContextRc, config: &CallAudioConfig) -> Option<Self> {
        let id = AEC_INSTANCE_ID.fetch_add(1, Ordering::Relaxed);
        let source_name = format!("meridian-aec-src-{id}");
        let sink_name = format!("meridian-aec-sink-{id}");
        let args = build_echo_cancel_args(config, id, &source_name, &sink_name);
        let name = CString::new("libpipewire-module-echo-cancel").ok()?;
        let args_c = CString::new(args).ok()?;
        // SAFETY: `context.as_raw_ptr()` is a valid PipeWire context on the current
        // MainLoop thread; returned module is destroyed before the context drops.
        let raw_ptr = unsafe {
            pw_sys::pw_context_load_module(
                context.as_raw_ptr(),
                name.as_ptr(),
                args_c.as_ptr(),
                ptr::null_mut(),
            )
        };
        if raw_ptr.is_null() {
            tracing::warn!(
                "PipeWire echo-cancel module unavailable; falling back to raw call streams"
            );
            return None;
        }
        let raw = Rc::new(Cell::new(raw_ptr));
        // SAFETY: `spa_hook` is an all-zero-initialized C struct filled by
        // `pw_impl_module_add_listener` and heap-pinned via `Box::into_raw`.
        let hook = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<spa_sys::spa_hook>() }));
        // SAFETY: `raw_ptr` is a live module on this PipeWire thread, `hook` is
        // heap-pinned until `EchoCancelModule::drop`, `AEC_MODULE_EVENTS` is
        // `'static`, and `raw`'s `Rc` allocation stays at a fixed address.
        unsafe {
            pw_sys::pw_impl_module_add_listener(
                raw_ptr,
                hook,
                &raw const AEC_MODULE_EVENTS,
                Rc::as_ptr(&raw).cast_mut().cast(),
            );
        }
        Some(Self {
            raw,
            hook,
            source_name,
            sink_name,
        })
    }
}

impl Drop for EchoCancelModule {
    fn drop(&mut self) {
        let module = self.raw.replace(ptr::null_mut());
        if !module.is_null() {
            // SAFETY: `module` is still live because `on_aec_module_destroy`
            // has not run; unlink `self.hook` before destroying `module`.
            unsafe {
                spa_sys::spa_hook_remove(self.hook);
                pw_sys::pw_impl_module_destroy(module);
            }
        }
        // SAFETY: `self.hook` was allocated with `Box::into_raw` and is now
        // detached (either by `spa_hook_remove` above or by PipeWire's
        // `spa_hook_list_clean` during asynchronous module destruction).
        unsafe {
            drop(Box::from_raw(self.hook));
        }
    }
}

fn build_echo_cancel_args(
    config: &CallAudioConfig,
    id: u64,
    source_name: &str,
    sink_name: &str,
) -> String {
    let input_target = config
        .input_target
        .as_deref()
        .map(|t| format!(" target.object = \"{}\"", escape_pw_string(t)))
        .unwrap_or_default();
    let output_target = config
        .output_target
        .as_deref()
        .map(|t| format!(" target.object = \"{}\"", escape_pw_string(t)))
        .unwrap_or_default();
    let rate = config.sample_rate.clamp(8_000, 192_000);
    let quantum = config.quantum_frames.clamp(128, 4096);
    let channels = config.channels.clamp(1, 2);
    format!(
        "{{ \
            library.name = audioconvert/libspa-audioconvert \
            aec.method = webrtc \
            aec.args = {{ webrtc.gain_control = true webrtc.noise_suppression = true webrtc.voice_detection = true }} \
            node.latency = \"{quantum}/{rate}\" \
            audio.rate = {rate} \
            audio.channels = {channels} \
            capture.props = {{ node.name = \"meridian-aec-capture-{id}\" media.role = \"Communication\"{input_target} }} \
            source.props = {{ node.name = \"{source_name}\" media.class = \"Audio/Source\" }} \
            sink.props = {{ node.name = \"{sink_name}\" media.class = \"Audio/Sink\" }} \
            playback.props = {{ node.name = \"meridian-aec-playback-{id}\" media.role = \"Communication\"{output_target} }} \
        }}"
    )
}

fn escape_pw_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            other => out.push(other),
        }
    }
    out
}

fn wait_for_aec_nodes(
    main_loop: &MainLoopRc,
    core: &CoreRc,
    source_name: &str,
    sink_name: &str,
) -> bool {
    let Ok(registry) = core.get_registry_rc() else {
        return false;
    };
    let saw_source = Rc::new(Cell::new(false));
    let saw_sink = Rc::new(Cell::new(false));
    let src_cb = Rc::clone(&saw_source);
    let sink_cb = Rc::clone(&saw_sink);
    let wanted_src = source_name.to_owned();
    let wanted_sink = sink_name.to_owned();
    let quit_found = main_loop.clone();

    let _reg = registry
        .add_listener_local()
        .global(move |global| {
            if global.type_ != ObjectType::Node {
                return;
            }
            let Some(name) = global.props.and_then(|p| p.get("node.name")) else {
                return;
            };
            if name == wanted_src {
                src_cb.set(true);
            } else if name == wanted_sink {
                sink_cb.set(true);
            }
            if src_cb.get() && sink_cb.get() {
                quit_found.quit();
            }
        })
        .register();

    let quit_timeout = main_loop.clone();
    let timer = main_loop.loop_().add_timer(move |_| quit_timeout.quit());
    let _ = timer.update_timer(Some(Duration::from_millis(500)), None);
    main_loop.run();
    saw_source.get() && saw_sink.get()
}

fn attach_core_error_listener(core: &CoreRc, main_loop: &MainLoopRc) -> CoreListener {
    let quit_loop = main_loop.clone();
    core.add_listener_local()
        .error(move |id, _seq, res, message| {
            if id == pw_sys::PW_ID_CORE {
                tracing::warn!("PipeWire core error ({res}): {message}");
                quit_loop.quit();
            }
        })
        .register()
}

struct CallSetup {
    capture: (StreamRc, StreamListener<()>),
    playback: (StreamRc, StreamListener<()>),
    aec_module: Option<EchoCancelModule>,
    _core_listener: CoreListener,
    _core: CoreRc,
    _context: ContextRc,
    main_loop: MainLoopRc,
}

fn run_call_thread(
    config: &CallAudioConfig,
    shared: &Arc<SharedCallState>,
    control_rx: pipewire::channel::Receiver<CallControl>,
    ready_tx: &mpsc::Sender<Result<bool, PipeWireError>>,
    on_capture: impl FnMut(&[f32]) + Send + 'static,
) {
    let CallSetup {
        main_loop,
        _context,
        _core,
        _core_listener,
        aec_module,
        capture,
        playback,
    } = match setup_call_streams(config, shared, on_capture) {
        Ok(parts) => parts,
        Err(err) => {
            shared.alive.store(false, Ordering::Release);
            let _ = ready_tx.send(Err(err));
            return;
        }
    };
    let aec_active = aec_module.is_some();
    let _ = ready_tx.send(Ok(aec_active));

    let quit_loop = main_loop.clone();
    let _ctrl = control_rx.attach(main_loop.loop_(), move |cmd| match cmd {
        CallControl::Stop => quit_loop.quit(),
    });
    main_loop.run();

    // Drop streams before unloading the echo-cancel module and context.
    drop(capture);
    drop(playback);
    drop(aec_module);
    shared.alive.store(false, Ordering::Release);
}

fn setup_call_streams(
    config: &CallAudioConfig,
    shared: &Arc<SharedCallState>,
    on_capture: impl FnMut(&[f32]) + Send + 'static,
) -> Result<CallSetup, PipeWireError> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let core_listener = attach_core_error_listener(&core, &main_loop);
    let mut aec = config
        .echo_cancel
        .then(|| EchoCancelModule::load(&context, config))
        .flatten();
    if let Some(module) = aec.as_ref()
        && !wait_for_aec_nodes(&main_loop, &core, &module.source_name, &module.sink_name)
    {
        tracing::warn!(
            "PipeWire echo-cancel nodes did not register in time; falling back to raw call streams"
        );
        aec = None;
    }

    let capture_target = aec
        .as_ref()
        .map(|m| m.source_name.as_str())
        .or(config.input_target.as_deref());
    let playback_target = aec
        .as_ref()
        .map(|m| m.sink_name.as_str())
        .or(config.output_target.as_deref());

    let rate = config.sample_rate.clamp(8_000, 192_000);
    let quantum = config.quantum_frames.clamp(128, 4096);
    let latency = format!("{quantum}/{rate}");

    let capture = build_capture_stream(
        &core,
        &main_loop,
        &config.app_name,
        rate,
        config.channels,
        quantum,
        &latency,
        capture_target,
        Arc::clone(shared),
        on_capture,
    )?;
    let playback = build_playback_stream(
        &core,
        &main_loop,
        &config.app_name,
        rate,
        config.channels,
        quantum,
        &latency,
        playback_target,
        Arc::clone(shared),
    )?;
    Ok(CallSetup {
        main_loop,
        _context: context,
        _core: core,
        _core_listener: core_listener,
        aec_module: aec,
        capture,
        playback,
    })
}

struct CaptureSetup {
    main_loop: MainLoopRc,
    _context: ContextRc,
    _core: CoreRc,
    _core_listener: CoreListener,
    capture: (StreamRc, StreamListener<()>),
}

fn setup_capture_stream(
    config: &AudioCaptureConfig,
    shared: &Arc<SharedCallState>,
    on_capture: impl FnMut(&[f32]) + Send + 'static,
) -> Result<CaptureSetup, PipeWireError> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let core_listener = attach_core_error_listener(&core, &main_loop);
    let rate = config.sample_rate.clamp(8_000, 192_000);
    let quantum = config.quantum_frames.clamp(128, 4096);
    let latency = format!("{quantum}/{rate}");
    let capture = build_capture_stream(
        &core,
        &main_loop,
        &config.app_name,
        rate,
        config.channels,
        quantum,
        &latency,
        config.input_target.as_deref(),
        Arc::clone(shared),
        on_capture,
    )?;
    Ok(CaptureSetup {
        main_loop,
        _context: context,
        _core: core,
        _core_listener: core_listener,
        capture,
    })
}

fn run_capture_thread(
    config: &AudioCaptureConfig,
    shared: &Arc<SharedCallState>,
    control_rx: pipewire::channel::Receiver<CallControl>,
    ready_tx: &mpsc::Sender<Result<(), PipeWireError>>,
    on_capture: impl FnMut(&[f32]) + Send + 'static,
) {
    let CaptureSetup {
        main_loop,
        _context,
        _core,
        _core_listener,
        capture,
    } = match setup_capture_stream(config, shared, on_capture) {
        Ok(parts) => parts,
        Err(err) => {
            shared.alive.store(false, Ordering::Release);
            let _ = ready_tx.send(Err(err));
            return;
        }
    };
    let _ = ready_tx.send(Ok(()));
    let quit_loop = main_loop.clone();
    let _ctrl = control_rx.attach(main_loop.loop_(), move |cmd| match cmd {
        CallControl::Stop => quit_loop.quit(),
    });
    main_loop.run();
    drop(capture);
    shared.alive.store(false, Ordering::Release);
}

#[expect(
    clippy::too_many_arguments,
    reason = "PipeWire capture stream parameters"
)]
fn build_capture_stream(
    core: &CoreRc,
    main_loop: &MainLoopRc,
    app_name: &str,
    sample_rate: u32,
    channels: u8,
    quantum: u32,
    latency: &str,
    target: Option<&str>,
    shared: Arc<SharedCallState>,
    mut on_capture: impl FnMut(&[f32]) + Send + 'static,
) -> Result<(StreamRc, StreamListener<()>), PipeWireError> {
    let mut props = properties! {
        *keys::MEDIA_TYPE => "Audio",
        *keys::MEDIA_CATEGORY => "Capture",
        *keys::MEDIA_ROLE => "Communication",
        *keys::APP_NAME => app_name,
        *keys::MEDIA_NAME => "Voice input",
        *keys::NODE_LATENCY => latency,
    };
    if let Some(target) = target {
        props.insert(*keys::TARGET_OBJECT, target);
    }
    let stream = StreamRc::new(core.clone(), "meridian-call-capture", props)?;
    let mut scratch = Vec::<f32>::with_capacity((quantum as usize) * usize::from(channels));
    let quit_on_err = main_loop.clone();
    let listener = stream
        .add_local_listener()
        .state_changed(move |_stream, (), _old, new| {
            if let StreamState::Error(msg) = new {
                tracing::warn!("PipeWire call capture stream error: {msg}");
                quit_on_err.quit();
            }
        })
        .process(move |stream, ()| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let size = data.chunk().size() as usize;
            let offset = data.chunk().offset() as usize;
            let Some(bytes) = data.data() else {
                return;
            };
            let end = offset.saturating_add(size).min(bytes.len());
            if end <= offset {
                return;
            }
            let slice = &bytes[offset..end];
            let sample_count = slice.len() / size_of::<f32>();
            scratch.clear();
            scratch.reserve(sample_count);
            if shared.mic_muted.load(Ordering::Acquire) {
                scratch.resize(sample_count, 0.0);
                shared.input_level_bits.store(0, Ordering::Release);
            } else {
                for chunk in slice.as_chunks::<{ size_of::<f32>() }>().0 {
                    scratch.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                }
                let rms = compute_rms(&scratch);
                shared
                    .input_level_bits
                    .store(rms.to_bits(), Ordering::Release);
            }
            on_capture(&scratch);
        })
        .register()?;

    let format_bytes = f32_format(sample_rate, channel_positions(channels));
    let format_pod = Pod::from_bytes(&format_bytes).ok_or(pipewire::Error::CreationFailed)?;
    stream.connect(
        Direction::Input,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut [format_pod],
    )?;
    Ok((stream, listener))
}

#[expect(
    clippy::too_many_arguments,
    reason = "PipeWire playback stream parameters"
)]
fn build_playback_stream(
    core: &CoreRc,
    main_loop: &MainLoopRc,
    app_name: &str,
    sample_rate: u32,
    channels: u8,
    quantum: u32,
    latency: &str,
    target: Option<&str>,
    shared: Arc<SharedCallState>,
) -> Result<(StreamRc, StreamListener<()>), PipeWireError> {
    let mut props = properties! {
        *keys::MEDIA_TYPE => "Audio",
        *keys::MEDIA_CATEGORY => "Playback",
        *keys::MEDIA_ROLE => "Communication",
        *keys::APP_NAME => app_name,
        *keys::MEDIA_NAME => "Voice output",
        *keys::NODE_LATENCY => latency,
    };
    if let Some(target) = target {
        props.insert(*keys::TARGET_OBJECT, target);
    }
    let stream = StreamRc::new(core.clone(), "meridian-call-playback", props)?;
    let ch_usize = usize::from(channels);
    let stride = ch_usize * size_of::<f32>();
    let default_frames = quantum as usize;
    let mut scratch = Vec::<f32>::with_capacity(default_frames * ch_usize);
    let quit_on_err = main_loop.clone();
    let listener = stream
        .add_local_listener()
        .state_changed(move |_stream, (), _old, new| {
            if let StreamState::Error(msg) = new {
                tracing::warn!("PipeWire call playback stream error: {msg}");
                quit_on_err.quit();
            }
        })
        .process(move |stream, ()| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let requested = usize::try_from(buffer.requested()).unwrap_or(0);
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let Some(bytes) = data.data() else {
                return;
            };
            let max_frames = bytes.len() / stride;
            let frames = if requested > 0 {
                requested.min(max_frames)
            } else {
                default_frames.min(max_frames)
            };
            let total_samples = frames * ch_usize;
            scratch.resize(total_samples, 0.0);
            shared.pull_playback(&mut scratch);
            for (dst, &sample) in bytes[..frames * stride]
                .as_chunks_mut::<{ size_of::<f32>() }>()
                .0
                .iter_mut()
                .zip(scratch.iter())
            {
                dst.copy_from_slice(&sample.to_le_bytes());
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = i32::try_from(stride).unwrap_or(4);
            *chunk.size_mut() = u32::try_from(frames * stride).unwrap_or(0);
        })
        .register()?;

    let format_bytes = f32_format(sample_rate, channel_positions(channels));
    let format_pod = Pod::from_bytes(&format_bytes).ok_or(pipewire::Error::CreationFailed)?;
    stream.connect(
        Direction::Output,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut [format_pod],
    )?;
    Ok((stream, listener))
}

fn channel_positions(channels: u8) -> &'static [u32] {
    match channels {
        1 => &[spa_sys::SPA_AUDIO_CHANNEL_MONO],
        _ => &[spa_sys::SPA_AUDIO_CHANNEL_FL, spa_sys::SPA_AUDIO_CHANNEL_FR],
    }
}

fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt().clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_jitter_ring_bounds_latency_and_mutes_cleanly() {
        let state = SharedCallState::new(48_000, 1);
        let chunk = vec![0.5f32; 480];
        for _ in 0..30 {
            state.push_playback(&chunk, 1);
        }
        let queued = state.playback_ring.lock().unwrap().len();
        assert!(queued <= state.max_playback_samples);

        let mut out = vec![0.0f32; 480];
        state.pull_playback(&mut out);
        assert!((out[0] - 0.5).abs() < 1e-6);
        assert!(f32::from_bits(state.output_level_bits.load(Ordering::Acquire)) > 0.4);

        state.speaker_muted.store(true, Ordering::Release);
        state.pull_playback(&mut out);
        assert!(out.iter().all(|&s| s.abs() < f32::EPSILON));
        assert_eq!(state.output_level_bits.load(Ordering::Acquire), 0);
    }

    #[test]
    fn echo_cancel_args_escape_targets() {
        let cfg = CallAudioConfig {
            channels: 2,
            input_target: Some("mic\"1\nfoo".to_owned()),
            output_target: Some("spk\\2\r\tbar".to_owned()),
            ..CallAudioConfig::default()
        };
        let args = build_echo_cancel_args(&cfg, 7, "src-7", "sink-7");
        assert!(args.contains("aec.method = webrtc"));
        assert!(args.contains("audio.channels = 2"));
        assert!(args.contains("meridian-aec-capture-7"));
        assert!(args.contains("meridian-aec-playback-7"));
        assert!(args.contains("mic\\\"1\\nfoo"));
        assert!(args.contains("spk\\\\2\\r\\tbar"));
    }

    #[test]
    fn aec_destroy_hook_clears_raw_pointer_and_ignores_null_data() {
        let sentinel = std::ptr::dangling_mut::<pw_sys::pw_impl_module>();
        let raw = Rc::new(Cell::new(sentinel));
        // SAFETY: null data is ignored by `on_aec_module_destroy`.
        unsafe { on_aec_module_destroy(ptr::null_mut()) };
        assert_eq!(raw.get(), sentinel);
        // SAFETY: `raw` is a live `Cell<*mut pw_impl_module>` for the call.
        unsafe { on_aec_module_destroy(Rc::as_ptr(&raw).cast_mut().cast()) };
        assert!(raw.get().is_null());
    }
}
