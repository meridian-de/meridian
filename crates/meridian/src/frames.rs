//! meridian-frames-v1: the images a display that is only memory is drawn
//! into, handed to what encodes it frame by frame as they are drawn.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId};

use crate::{
    dispatch::{Binds, Requests},
    outputs::Output,
    protocols::frames::{
        meridian_frames_v1::{self, MeridianFramesV1},
        meridian_output_frames_v1::{self, MeridianOutputFramesV1},
    },
    seat::constraints::Object,
    security::unsandboxed,
    state::State,
    stream_session::Wanted,
};

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, MeridianFramesV1, _>(1, ManagerGlobal);
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<MeridianFramesV1> for ManagerGlobal {
    fn bind(
        &self,
        state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianFramesV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, Manager);
        if let Some(gpu) = state.backend.gpu_device() {
            manager.device(gpu.to_ne_bytes().to_vec());
        }
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Requests<MeridianFramesV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianFramesV1,
        request: meridian_frames_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let had_session = state.stream_session.is_some();
        let (id, shown, made) = match request {
            meridian_frames_v1::Request::GetOutput { id, output } => {
                (id, Output::from_resource(&output), false)
            }
            meridian_frames_v1::Request::TakeSession {
                id,
                width,
                height,
                millihertz,
                scale,
            } => (
                id,
                take_session_display(state, width, height, millihertz, scale),
                true,
            ),
            _ => return,
        };
        let taker = data_init.init(
            id,
            Taker {
                output: shown.clone(),
                attached: AtomicBool::new(false),
            },
        );
        if made && let Some(shown) = &shown {
            taker.display(shown.name());
        }
        if let Some(shown) = shown
            && state.backend.give_frames(&shown, &taker)
        {
            if let Some(data) = taker.data::<Taker>() {
                data.attached.store(true, Ordering::Release);
            }
            if state.pointer_is_locked() {
                taker.pointer_held(1);
            }
            state.frame_takers.push(taker);
            state.queue_frame();
        } else {
            if made && !had_session && state.stream_session.is_some() {
                state.hand_session_back();
            } else if made
                && let Some(display) = state.shell.stream_display.clone()
                && state.nobody_watches(&display)
            {
                state.stream_left(&display);
            }
            taker.stopped();
        }
    }
}

fn take_session_display(
    state: &mut State,
    width: u32,
    height: u32,
    millihertz: u32,
    scale: u32,
) -> Option<Output> {
    let busy = state
        .shell
        .stream_display
        .as_ref()
        .is_some_and(|display| !state.nobody_watches(display));
    if busy {
        return None;
    }
    state
        .take_session(wanted(width, height, millihertz, scale)?)
        .inspect_err(|error| tracing::warn!("no display for a stream: {error:#}"))
        .ok()
}

fn wanted(width: u32, height: u32, millihertz: u32, scale: u32) -> Option<Wanted> {
    const MAX_SIDE: u32 = 16_384;
    let in_reason = (1..=MAX_SIDE).contains(&width)
        && (1..=MAX_SIDE).contains(&height)
        && (1000..=1_000_000).contains(&millihertz)
        && (30..=1200).contains(&scale);
    in_reason.then(|| Wanted {
        size: (width.cast_signed(), height.cast_signed()).into(),
        millihertz: millihertz.cast_signed(),
        scale: f64::from(scale) / 120.0,
    })
}

#[derive(Debug)]
struct Taker {
    output: Option<Output>,
    attached: AtomicBool,
}

impl Requests<MeridianOutputFramesV1> for Taker {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianOutputFramesV1,
        request: meridian_output_frames_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        let Some(output) = &self.output else {
            return;
        };
        match request {
            meridian_output_frames_v1::Request::Release { serial } => {
                if state.backend.frame_released(output, serial) {
                    state.queue_frame();
                }
            }
            meridian_output_frames_v1::Request::Steer {
                period_ns,
                shift_ns,
            } => state.backend.steer_frames(output, period_ns, shift_ns),
            meridian_output_frames_v1::Request::Fit {
                width,
                height,
                millihertz,
                scale,
            } => {
                if let Some(wanted) = wanted(width, height, millihertz, scale)
                    && state.shell.stream_display.as_ref() == Some(output)
                    && let Err(error) = state.fit_stream_display(output, wanted)
                {
                    tracing::warn!("the stream's display stays as it is: {error:#}");
                }
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianOutputFramesV1) {
        state.frame_takers.retain(|taker| taker != resource);
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        if let Some(output) = &self.output {
            if state.backend.take_frames_back(output, resource) {
                state.queue_frame();
            }
            state.stream_left(output);
        }
    }
}

impl State {
    fn pointer_is_locked(&self) -> bool {
        self.seat.constraints.iter().any(|constraint| {
            constraint.is_active() && matches!(constraint.object, Object::Locked(_))
        })
    }

    pub(crate) fn nobody_watches(&self, output: &Output) -> bool {
        self.shell.stream_display.as_ref() == Some(output)
            && !self.frame_takers.iter().any(|taker| {
                taker
                    .data::<Taker>()
                    .and_then(|taker| taker.output.as_ref())
                    == Some(output)
            })
    }

    pub(crate) fn stop_stream(&mut self) {
        let Some(output) = self.shell.stream_display.clone() else {
            return;
        };
        let takers = std::mem::take(&mut self.frame_takers);
        for taker in takers {
            if taker
                .data::<Taker>()
                .and_then(|taker| taker.output.as_ref())
                == Some(&output)
            {
                if self.backend.take_frames_back(&output, &taker) {
                    self.queue_frame();
                }
                taker.stopped();
            } else {
                self.frame_takers.push(taker);
            }
        }
        self.stream_left(&output);
    }

    pub(crate) fn tell_pointer_held(&mut self) {
        let held = self.pointer_is_locked();
        if self.pointer_held_told != held {
            self.pointer_held_told = held;
            for taker in &self.frame_takers {
                taker.pointer_held(u32::from(held));
            }
        }
    }
}

pub(crate) fn tell_frame(
    taker: &MeridianOutputFramesV1,
    fence: Option<std::os::fd::BorrowedFd<'_>>,
    serial: u32,
    image: u32,
    at: Duration,
) {
    if let Some(fence) = fence {
        taker.fence(fence);
    }
    let seconds = at.as_secs();
    taker.frame(
        serial,
        image,
        (seconds >> 32) as u32,
        seconds as u32,
        at.subsec_nanos(),
    );
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::net::UnixStream,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };

    use calloop::EventLoop;
    use meridian_protocols::frames::client::{
        meridian_frames_v1::{self, MeridianFramesV1},
        meridian_output_frames_v1::{self, MeridianOutputFramesV1},
    };
    use wayland_client::{
        Connection, Dispatch, QueueHandle,
        globals::{GlobalListContents, registry_queue_init},
        protocol::wl_registry,
    };

    use crate::{
        config::{BackendKind, Config, SettingsSource},
        geometry::Size,
        state::State,
    };

    struct FrameClient {
        stopped: Arc<AtomicBool>,
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for FrameClient {
        fn event(
            _state: &mut Self,
            _proxy: &wl_registry::WlRegistry,
            _event: wl_registry::Event,
            _data: &GlobalListContents,
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<MeridianFramesV1, ()> for FrameClient {
        fn event(
            _state: &mut Self,
            _proxy: &MeridianFramesV1,
            _event: meridian_frames_v1::Event,
            _data: &(),
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<MeridianOutputFramesV1, ()> for FrameClient {
        fn event(
            state: &mut Self,
            _proxy: &MeridianOutputFramesV1,
            event: meridian_output_frames_v1::Event,
            _data: &(),
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
            if matches!(event, meridian_output_frames_v1::Event::Stopped) {
                state.stopped.store(true, Ordering::Release);
            }
        }
    }

    #[test]
    fn take_session_rolls_back_when_give_frames_fails() {
        let mut event_loop = EventLoop::try_new().expect("event loop");
        let config = Config {
            backend: BackendKind::Headless { outputs: 1 },
            output_size: Some(Size::from((64, 48))),
            settings: SettingsSource::Fixed,
            ..Config::default()
        };
        let mut state = State::new(&config, &mut event_loop, false).expect("headless state");
        state.backend.recover_gpu(true).expect("software vulkan");
        let monitor = state.shell.outputs[0].clone();

        let (server_end, client_end) = UnixStream::pair().expect("socket pair");
        state.add_client(server_end);

        let stopped = Arc::new(AtomicBool::new(false));
        let client_stopped = Arc::clone(&stopped);
        let client_thread = std::thread::spawn(move || {
            let conn = Connection::from_socket(client_end).expect("wayland connection");
            let (globals, mut queue) =
                registry_queue_init::<FrameClient>(&conn).expect("registry init");
            let qh = queue.handle();
            let manager: MeridianFramesV1 = globals
                .bind(&qh, 1..=1, ())
                .expect("bind meridian_frames_v1");
            let _taker = manager.take_session(1280, 720, 60_000, 120, &qh, ());
            conn.flush().expect("flush take_session");
            let mut client = FrameClient {
                stopped: client_stopped,
            };
            while !client.stopped.load(Ordering::Acquire) {
                queue.blocking_dispatch(&mut client).expect("dispatch");
            }
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while !stopped.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "timed out waiting for Stopped");
            state
                .turn(&mut event_loop, Some(Duration::from_millis(5)))
                .expect("turn");
        }
        client_thread.join().expect("client thread");

        assert!(state.stream_session.is_none());
        assert!(state.shell.stream_display.is_none());
        assert!(state.enabled(&monitor));
        assert!(
            state
                .heads
                .iter()
                .all(|head| head.output.name() != "STREAM-1")
        );
    }
}
