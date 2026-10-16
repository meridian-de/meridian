//! The seat, taken through libseat (seatd or logind): the devices its
//! displays and inputs are opened from, and the session being sent away
//! to another terminal and back.

#![expect(
    unsafe_code,
    reason = "libseat hands the descriptor of a device it opens over raw"
)]

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    path::Path,
    rc::Rc,
};

use input::LibinputInterface;
use libseat::{Seat, SeatEvent};
use smithay::reexports::calloop::ping::{self, PingSource};
use tracing::warn;

/// What happened to the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Another session has the seat: its devices are not ours to use.
    Paused,
    /// The seat is back.
    Activated,
}

#[derive(Clone)]
pub struct Session(Rc<Inner>);

struct Inner {
    seat: RefCell<Seat>,
    name: String,
    active: Cell<bool>,
    devices: RefCell<Vec<libseat::Device>>,
    heard: Rc<RefCell<VecDeque<SeatEvent>>>,
}

impl Session {
    /// Takes the seat of the session Meridian runs in, with what wakes the
    /// loop to [`Session::dispatch`] when libseat speaks while opening or
    /// closing a device, where its descriptor may say nothing more.
    ///
    /// # Errors
    /// When neither seatd nor logind gives it.
    pub fn open() -> std::io::Result<(Self, PingSource)> {
        let (wake, woken) = ping::make_ping()?;
        let heard = Rc::new(RefCell::new(VecDeque::new()));
        let told = Rc::clone(&heard);
        let mut seat = Seat::open(move |_, event| {
            told.borrow_mut().push_back(event);
            wake.ping();
        })
        .map_err(std::io::Error::from)?;
        let name = seat.name().to_owned();
        seat.dispatch(0).map_err(std::io::Error::from)?;
        let active = matches!(heard.borrow_mut().pop_front(), Some(SeatEvent::Enable));
        let session = Self(Rc::new(Inner {
            seat: RefCell::new(seat),
            name,
            active: Cell::new(active),
            devices: RefCell::default(),
            heard,
        }));
        Ok((session, woken))
    }

    pub fn seat(&self) -> &str {
        &self.0.name
    }

    pub fn is_active(&self) -> bool {
        self.0.active.get()
    }

    /// The descriptor libseat polls on, for the loop to watch.
    ///
    /// # Errors
    /// When libseat has none or it cannot be duplicated.
    pub fn watched(&self) -> std::io::Result<OwnedFd> {
        let mut seat = self.0.seat.borrow_mut();
        let fd = seat.get_fd().map_err(std::io::Error::from)?;
        fd.try_clone_to_owned()
    }

    /// Reads what libseat has to say: what happened to the session since.
    /// A pause is acknowledged here, as libseat asks.
    ///
    /// # Errors
    /// When the seat cannot be read, as when its manager is gone.
    pub fn dispatch(&self) -> std::io::Result<Vec<Change>> {
        self.0
            .seat
            .borrow_mut()
            .dispatch(0)
            .map_err(std::io::Error::from)?;
        let heard: Vec<SeatEvent> = self.0.heard.borrow_mut().drain(..).collect();
        Ok(heard
            .into_iter()
            .map(|event| match event {
                SeatEvent::Enable => {
                    self.0.active.set(true);
                    Change::Activated
                }
                SeatEvent::Disable => {
                    self.0.active.set(false);
                    if let Err(error) = self.0.seat.borrow_mut().disable() {
                        warn!(
                            "the seat was not let go of: {}",
                            std::io::Error::from(error)
                        );
                    }
                    Change::Paused
                }
            })
            .collect())
    }

    /// Opens the device at `path` on the seat.
    ///
    /// # Errors
    /// When the seat is away or refuses the device.
    pub fn open_device(&self, path: &Path) -> std::io::Result<OwnedFd> {
        let device = self
            .0
            .seat
            .borrow_mut()
            .open_device(&path)
            .map_err(std::io::Error::from)?;
        let raw = device.as_fd().as_raw_fd();
        self.0.devices.borrow_mut().push(device);
        // SAFETY: libseat opened this descriptor for the caller and keeps no
        // hold of it; its device is the id and the number, and nothing else
        // closes it.
        Ok(unsafe { OwnedFd::from_raw_fd(raw) })
    }

    /// Closes `fd`, a device opened on the seat, telling the seat first.
    pub fn close_device(&self, fd: OwnedFd) {
        let raw = fd.as_raw_fd();
        let mut devices = self.0.devices.borrow_mut();
        if let Some(at) = devices
            .iter()
            .position(|device| device.as_fd().as_raw_fd() == raw)
        {
            let device = devices.swap_remove(at);
            if let Err(error) = self.0.seat.borrow_mut().close_device(device) {
                warn!(
                    "the seat did not take a device back: {}",
                    std::io::Error::from(error)
                );
            }
        }
        drop(fd);
    }

    /// Asks for the session on terminal `vt` to be brought to the front.
    ///
    /// # Errors
    /// When the seat refuses.
    pub fn change_vt(&self, vt: i32) -> std::io::Result<()> {
        self.0
            .seat
            .borrow_mut()
            .switch_session(vt)
            .map_err(std::io::Error::from)
    }
}

impl LibinputInterface for Session {
    fn open_restricted(&mut self, path: &Path, _: i32) -> Result<OwnedFd, i32> {
        self.open_device(path)
            .map_err(|error| error.raw_os_error().unwrap_or(libc::EPERM))
    }

    fn close_restricted(&mut self, fd: OwnedFd) {
        self.close_device(fd);
    }
}
