//! A client taking a display's frames over `meridian_frames_v1`, as what
//! encodes it does.

use std::{os::unix::net::UnixStream, time::Duration};

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_output::WlOutput, wl_registry},
};

mod protocol {
    #![allow(
        clippy::wildcard_imports,
        reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
    )]

    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-frames-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-frames-v1.xml");
}

use protocol::{
    meridian_frames_v1::{self, MeridianFramesV1},
    meridian_output_frames_v1::{self, MeridianOutputFramesV1},
};

use super::heard::Running;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    Image {
        index: u32,
        width: u32,
        height: u32,
        planes: u32,
    },
    Done,
    Reset,
    Frame {
        serial: u32,
        image: u32,
        fenced: bool,
        shown: Duration,
    },
    Stopped,
}

/// Takes the frames of the first display until dropped.
pub struct Taker {
    pub client: Running<Told>,
    connection: Connection,
    taker: MeridianOutputFramesV1,
}

impl Taker {
    pub fn take(stream: UnixStream) -> Self {
        let connection =
            Connection::from_socket(stream.try_clone().unwrap()).expect("a connection");
        let (globals, mut queue) = registry_queue_init::<Client>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager: MeridianFramesV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("meridian_frames_v1");
        let output: WlOutput = globals.bind(&handle, 1..=4, ()).expect("wl_output");
        let taker = manager.get_output(&output, &handle, ());
        connection.flush().expect("the request sent");
        let client = Running::spawn(stream, move |_, told| {
            let mut client = Client {
                told,
                image: None,
                fence: None,
                releases: false,
            };
            while queue.blocking_dispatch(&mut client).is_ok() {}
        });
        Self {
            client,
            connection,
            taker,
        }
    }

    /// Has the whole session moved to a display as asked, and takes its frames.
    pub fn take_session(
        stream: UnixStream,
        (width, height): (u32, u32),
        millihertz: u32,
        scale: u32,
    ) -> Self {
        let connection =
            Connection::from_socket(stream.try_clone().unwrap()).expect("a connection");
        let (globals, mut queue) = registry_queue_init::<Client>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager: MeridianFramesV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("meridian_frames_v1");
        let taker = manager.take_session(width, height, millihertz, scale, &handle, ());
        connection.flush().expect("the request sent");
        let client = Running::spawn(stream, move |_, told| {
            let mut client = Client {
                told,
                image: None,
                fence: None,
                releases: true,
            };
            while queue.blocking_dispatch(&mut client).is_ok() {}
        });
        Self {
            client,
            connection,
            taker,
        }
    }

    pub fn release(&self, serial: u32) {
        self.taker.release(serial);
        self.connection.flush().expect("the request sent");
    }

    /// Stops taking frames, keeping the connection.
    /// Moves the display's refreshes.
    pub fn steer(&self, period_ns: u32, shift_ns: i32) {
        self.taker.steer(period_ns, shift_ns);
        self.connection.flush().expect("a flush");
    }

    pub fn stop(&self) {
        self.taker.destroy();
        self.connection.flush().expect("the request sent");
    }
}

struct Client {
    told: std::sync::mpsc::Sender<Told>,
    image: Option<(u32, u32, u32, u32)>,
    fence: Option<std::os::fd::OwnedFd>,
    releases: bool,
}

impl Client {
    fn finish_image(&mut self) {
        if let Some((index, width, height, planes)) = self.image.take() {
            let _ = self.told.send(Told::Image {
                index,
                width,
                height,
                planes,
            });
        }
    }
}

impl Dispatch<MeridianOutputFramesV1, ()> for Client {
    fn event(
        client: &mut Self,
        taker: &MeridianOutputFramesV1,
        event: meridian_output_frames_v1::Event,
        (): &(),
        connection: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if client.releases
            && let meridian_output_frames_v1::Event::Frame { serial, .. } = &event
        {
            taker.release(*serial);
            let _ = connection.flush();
        }
        match event {
            meridian_output_frames_v1::Event::Device { .. }
            | meridian_output_frames_v1::Event::Display { .. }
            | meridian_output_frames_v1::Event::PointerHeld { .. } => {}
            meridian_output_frames_v1::Event::Image {
                index,
                width,
                height,
                ..
            } => {
                client.finish_image();
                client.image = Some((index, width, height, 0));
            }
            meridian_output_frames_v1::Event::Plane { .. } => {
                if let Some(image) = &mut client.image {
                    image.3 += 1;
                }
            }
            meridian_output_frames_v1::Event::Done => {
                client.finish_image();
                let _ = client.told.send(Told::Done);
            }
            meridian_output_frames_v1::Event::Reset => {
                let _ = client.told.send(Told::Reset);
            }
            meridian_output_frames_v1::Event::Fence { fd } => {
                client.fence = Some(fd);
            }
            meridian_output_frames_v1::Event::Frame {
                serial,
                image,
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => {
                let _ = client.told.send(Told::Frame {
                    serial,
                    image,
                    fenced: client.fence.take().is_some(),
                    shown: Duration::new(
                        u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo),
                        tv_nsec,
                    ),
                });
            }
            meridian_output_frames_v1::Event::Stopped => {
                let _ = client.told.send(Told::Stopped);
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Client {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// What the compositor says of its GPU to one who asks for nothing else.
pub fn gpu_told(stream: UnixStream) -> Option<u64> {
    let connection = Connection::from_socket(stream).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<GpuTold>(&connection).expect("the globals");
    let mut told = GpuTold(None);
    let _manager: MeridianFramesV1 = globals
        .bind(&queue.handle(), 1..=1, ())
        .expect("meridian_frames_v1");
    queue.roundtrip(&mut told).expect("an answer");
    told.0
}

struct GpuTold(Option<u64>);

impl Dispatch<MeridianFramesV1, ()> for GpuTold {
    fn event(
        told: &mut Self,
        _: &MeridianFramesV1,
        event: meridian_frames_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let meridian_frames_v1::Event::Device { device } = event;
        told.0 = device.try_into().ok().map(u64::from_ne_bytes);
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for GpuTold {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! ignore_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Client {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(MeridianFramesV1, WlOutput);
