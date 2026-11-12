//! The displays as a Wayland client sees them through wlr-output-management,
//! and meridian's HDR protocol where the compositor has it for high dynamic
//! range and 10 bits a channel, set up one request at a time, each waited
//! for.

use std::{
    fmt, io,
    os::fd::{AsFd, BorrowedFd},
};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::ObjectId,
    event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_output::Transform, wl_registry::WlRegistry},
};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1,
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, AdaptiveSyncState, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};

use crate::{
    arrangement::{Head, Mode, Peak, Setup},
    eight_bit, layouts,
    protocols::hdr::{
        meridian_hdr_display_v1::{self, MeridianHdrDisplayV1},
        meridian_hdr_manager_v1::MeridianHdrManagerV1,
    },
};

const VERSION: u32 = 4;

#[derive(Debug)]
pub enum Error {
    NoDisplay,
    /// The compositor does not let clients set up displays.
    Unmanaged,
    Lost,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NoDisplay => "cannot connect to the Wayland display",
            Self::Unmanaged => "the compositor does not let clients set up displays",
            Self::Lost => "lost the connection to the compositor",
        })
    }
}

impl std::error::Error for Error {}

struct ModeEntry {
    proxy: ZwlrOutputModeV1,
    mode: Mode,
}

struct HeadEntry {
    proxy: ZwlrOutputHeadV1,
    head: Head,
    modes: Vec<ModeEntry>,
    current: Option<ObjectId>,
    hdr: Option<MeridianHdrDisplayV1>,
    hdr_wanted: Option<bool>,
    ten_bit_wanted: Option<bool>,
    answer: Option<bool>,
}

impl HeadEntry {
    fn head(&self) -> Head {
        Head {
            modes: self.modes.iter().map(|entry| entry.mode).collect(),
            current: self.current.as_ref().and_then(|current| {
                self.modes
                    .iter()
                    .find(|entry| entry.proxy.id() == *current)
                    .map(|entry| entry.mode)
            }),
            ..self.head.clone()
        }
    }
}

struct State {
    manager: ZwlrOutputManagerV1,
    hdr: Option<MeridianHdrManagerV1>,
    serial: u32,
    described: bool,
    heads: Vec<HeadEntry>,
    answers: Vec<(ObjectId, bool)>,
}

impl State {
    fn head_mut(&mut self, head: &ZwlrOutputHeadV1) -> Option<&mut HeadEntry> {
        self.heads.iter_mut().find(|entry| entry.proxy == *head)
    }

    fn mode_mut(&mut self, mode: &ZwlrOutputModeV1) -> Option<&mut Mode> {
        self.heads
            .iter_mut()
            .flat_map(|head| head.modes.iter_mut())
            .find(|entry| entry.proxy == *mode)
            .map(|entry| &mut entry.mode)
    }

    fn watch_hdr(&mut self, queue: &QueueHandle<Self>) {
        let Some(manager) = &self.hdr else {
            return;
        };
        for entry in &mut self.heads {
            if entry.hdr.is_none() && !entry.head.name.is_empty() {
                entry.hdr =
                    Some(manager.get_display(entry.head.name.clone(), queue, entry.proxy.id()));
            }
        }
    }
}

/// The displays, followed as they change while requests are made.
pub struct Outputs {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
}

impl Outputs {
    /// Connects to the compositor `WAYLAND_DISPLAY` or `WAYLAND_SOCKET`
    /// names, and waits until the displays are described.
    ///
    /// # Errors
    /// When there is no compositor, it does not let clients set up
    /// displays, or the connection is lost.
    pub fn connect() -> Result<Self, Error> {
        let connection = Connection::connect_to_env().map_err(|_| Error::NoDisplay)?;
        let (globals, mut queue) =
            registry_queue_init::<State>(&connection).map_err(|_| Error::Lost)?;
        let handle = queue.handle();
        let manager: ZwlrOutputManagerV1 = globals
            .bind(&handle, 1..=VERSION, ())
            .map_err(|_| Error::Unmanaged)?;
        let hdr = globals.bind(&handle, 1..=3, ()).ok();
        let mut state = State {
            manager,
            hdr,
            serial: 0,
            described: false,
            heads: Vec::new(),
            answers: Vec::new(),
        };
        while !state.described {
            queue
                .blocking_dispatch(&mut state)
                .map_err(|_| Error::Lost)?;
        }
        // What the displays can do beyond wlr-output-management is asked
        // once they are known.
        queue.roundtrip(&mut state).map_err(|_| Error::Lost)?;
        Ok(Self {
            connection,
            queue,
            state,
        })
    }

    pub fn heads(&self) -> Vec<Head> {
        self.state.heads.iter().map(HeadEntry::head).collect()
    }

    /// The displays as they are.
    pub fn setups(&self) -> Vec<Setup> {
        self.heads().iter().map(Setup::of).collect()
    }

    /// The display chosen for panels and notifications, by name; none when
    /// none was.
    pub fn primary(&self) -> Option<String> {
        let heads = self.heads();
        let connected: Vec<_> = heads.iter().map(Head::identity).collect();
        let saved = layouts::load();
        let layout = layouts::layout_for(&saved, &connected)?;
        heads
            .iter()
            .find(|head| {
                layouts::kept_in(layout, &head.identity()).is_some_and(|kept| kept.primary)
            })
            .map(|head| head.name.clone())
    }

    /// Keeps how the displays are, for when they are plugged in together
    /// again. False when there are no settings to keep them in.
    pub fn keep(&self, primary: Option<&str>) -> bool {
        let setups = self.setups();
        let ten_bit: Vec<_> = setups
            .iter()
            // HDR holds a display to 10 bits, whatever it is held to after.
            .filter(|setup| setup.head.ten_bit_capable && !setup.head.hdr)
            .map(|setup| (setup.head.identity(), setup.head.ten_bit))
            .collect();
        layouts::save(
            setups
                .iter()
                .map(|setup| setup.kept(Some(setup.head.name.as_str()) == primary))
                .collect(),
        ) && (ten_bit.is_empty() || eight_bit::save(&ten_bit))
    }

    /// Asks whether the setups would be taken, changing nothing.
    ///
    /// # Errors
    /// When the connection to the compositor is lost.
    pub fn test(&mut self, setups: &[Setup]) -> Result<bool, Error> {
        self.send(setups, false)
    }

    /// Every display changes at once or none does. High dynamic range and
    /// 10 bits a channel go after the rest, a display at a time.
    ///
    /// # Errors
    /// When the connection to the compositor is lost.
    pub fn apply(&mut self, setups: &[Setup]) -> Result<bool, Error> {
        let changed = |differs: fn(&Setup) -> Option<bool>| -> Vec<(String, bool)> {
            setups
                .iter()
                .filter(|setup| setup.enabled)
                .filter_map(|setup| Some((setup.head.name.clone(), differs(setup)?)))
                .collect()
        };
        let hdr = changed(|setup| (setup.hdr != setup.head.hdr).then_some(setup.hdr));
        let ten_bit =
            changed(|setup| (setup.ten_bit != setup.head.ten_bit).then_some(setup.ten_bit));
        if !self.send(setups, true)? {
            return Ok(false);
        }
        Ok(self.switch(&hdr, ask_hdr)? & self.switch(&ten_bit, ask_ten_bit)?)
    }

    /// Switches high dynamic range on the display `name` alone, and waits
    /// for its answer.
    ///
    /// # Errors
    /// When the connection to the compositor is lost.
    pub fn set_hdr(&mut self, name: &str, on: bool) -> Result<bool, Error> {
        self.switch(&[(name.to_owned(), on)], ask_hdr)
    }

    /// Dims the picture of the display `name` in HDR to `level` of 1000 of
    /// its light, without waiting for an answer. False when it cannot show
    /// HDR.
    ///
    /// # Errors
    /// When the connection to the compositor is lost.
    pub fn set_picture_brightness(&mut self, name: &str, level: u32) -> Result<bool, Error> {
        let display = self
            .state
            .heads
            .iter()
            .find(|entry| entry.head.name == name && entry.head.hdr_capable)
            .and_then(|entry| entry.hdr.as_ref())
            .filter(|display| display.version() >= 3);
        let Some(display) = display else {
            return Ok(false);
        };
        display.set_picture_brightness(level.min(1000));
        self.connection.flush().map_err(|_| Error::Lost)?;
        Ok(true)
    }

    /// Whether a display can have a variable refresh rate, which the
    /// protocol only tells by trying.
    ///
    /// # Errors
    /// When the connection to the compositor is lost.
    pub fn can_vary_refresh(&mut self, head: &Head) -> Result<bool, Error> {
        if head.variable_refresh_rate {
            return Ok(true);
        }
        let mut trial = self.setups();
        for setup in &mut trial {
            setup.variable_refresh_rate |= setup.head.name == head.name;
        }
        self.test(&trial)
    }

    /// Waits for what the compositor has to tell after a change.
    ///
    /// # Errors
    /// When the connection to the compositor is lost.
    pub fn roundtrip(&mut self) -> Result<(), Error> {
        self.queue
            .roundtrip(&mut self.state)
            .map(|_| ())
            .map_err(|_| Error::Lost)
    }

    /// Reads what the compositor sent without waiting for more, for a main
    /// loop that watches [`Outputs::as_fd`]. True when the displays changed.
    ///
    /// # Errors
    /// When the connection to the compositor is lost.
    pub fn dispatch(&mut self) -> Result<bool, Error> {
        self.state.described = false;
        self.connection.flush().map_err(|_| Error::Lost)?;
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(error))
                    if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return Err(Error::Lost),
            }
        }
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|_| Error::Lost)?;
        Ok(self.state.described)
    }

    fn send(&mut self, setups: &[Setup], commit: bool) -> Result<bool, Error> {
        let handle = self.queue.handle();
        let configuration = self
            .state
            .manager
            .create_configuration(self.state.serial, &handle, ());
        for setup in setups {
            let Some(entry) = self
                .state
                .heads
                .iter()
                .find(|entry| entry.head.name == setup.head.name)
            else {
                continue;
            };
            if !setup.enabled {
                configuration.disable_head(&entry.proxy);
                continue;
            }
            let head = configuration.enable_head(&entry.proxy, &handle, ());
            let mode = entry.modes.iter().find(|candidate| {
                (
                    candidate.mode.width,
                    candidate.mode.height,
                    candidate.mode.refresh,
                ) == (setup.width, setup.height, setup.refresh)
            });
            if let Some(mode) = mode {
                head.set_mode(&mode.proxy);
            } else if setup.width != 0 {
                head.set_custom_mode(setup.width, setup.height, setup.refresh);
            }
            head.set_position(setup.x, setup.y);
            head.set_transform(Transform::try_from(setup.transform).unwrap_or(Transform::Normal));
            head.set_scale(setup.scale);
            // Left out, it stays as it is, which is all some displays can do.
            if setup.variable_refresh_rate != entry.head.variable_refresh_rate
                && head.version() >= 4
            {
                head.set_adaptive_sync(if setup.variable_refresh_rate {
                    AdaptiveSyncState::Enabled
                } else {
                    AdaptiveSyncState::Disabled
                });
            }
        }
        if commit {
            configuration.apply();
        } else {
            configuration.test();
        }
        let id = configuration.id();
        let answer = loop {
            if let Some(index) = self.state.answers.iter().position(|(of, _)| *of == id) {
                break self.state.answers.swap_remove(index).1;
            }
            self.queue
                .blocking_dispatch(&mut self.state)
                .map_err(|_| Error::Lost)?;
        };
        configuration.destroy();
        Ok(answer)
    }

    fn switch(
        &mut self,
        changes: &[(String, bool)],
        ask: fn(&mut HeadEntry, bool) -> bool,
    ) -> Result<bool, Error> {
        let mut succeeded = true;
        let mut waiting = Vec::new();
        for (name, wanted) in changes {
            let Some(entry) = self
                .state
                .heads
                .iter_mut()
                .find(|entry| entry.head.name == *name)
            else {
                succeeded = false;
                continue;
            };
            entry.answer = None;
            if ask(entry, *wanted) {
                waiting.push(entry.proxy.id());
            } else {
                succeeded = false;
            }
        }
        for id in waiting {
            let answer = loop {
                let entry = self
                    .state
                    .heads
                    .iter_mut()
                    .find(|entry| entry.proxy.id() == id);
                match entry {
                    None => break false,
                    Some(entry) => {
                        if let Some(answer) = entry.answer.take() {
                            break answer;
                        }
                    }
                }
                self.queue
                    .blocking_dispatch(&mut self.state)
                    .map_err(|_| Error::Lost)?;
            };
            succeeded &= answer;
        }
        Ok(succeeded)
    }
}

fn ask_hdr(entry: &mut HeadEntry, wanted: bool) -> bool {
    match &entry.hdr {
        Some(display) if !wanted || entry.head.hdr_capable => {
            display.set_enabled(u32::from(wanted));
            entry.hdr_wanted = Some(wanted);
            true
        }
        _ => false,
    }
}

fn ask_ten_bit(entry: &mut HeadEntry, wanted: bool) -> bool {
    match &entry.hdr {
        Some(display) if display.version() >= 2 && entry.head.ten_bit_capable => {
            display.set_ten_bit(u32::from(wanted));
            entry.ten_bit_wanted = Some(wanted);
            true
        }
        _ => false,
    }
}

impl AsFd for Outputs {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.connection.as_fd()
    }
}

impl Drop for Outputs {
    fn drop(&mut self) {
        for entry in &self.state.heads {
            if let Some(display) = &entry.hdr {
                display.destroy();
            }
            for mode in &entry.modes {
                if mode.proxy.version() >= 3 {
                    mode.proxy.release();
                }
            }
            if entry.proxy.version() >= 3 {
                entry.proxy.release();
            }
        }
        if let Some(hdr) = &self.state.hdr {
            hdr.destroy();
        }
        self.state.manager.stop();
        let _ = self.connection.flush();
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputManagerV1,
        event: zwlr_output_manager_v1::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_manager_v1::Event::Head { head } => state.heads.push(HeadEntry {
                proxy: head,
                head: Head {
                    scale: 1.0,
                    ..Head::default()
                },
                modes: Vec::new(),
                current: None,
                hdr: None,
                hdr_wanted: None,
                ten_bit_wanted: None,
                answer: None,
            }),
            zwlr_output_manager_v1::Event::Done { serial } => {
                state.serial = serial;
                state.described = true;
                state.watch_hdr(queue);
            }
            _ => {}
        }
    }

    event_created_child!(State, ZwlrOutputManagerV1, [
        zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputHeadV1,
        event: zwlr_output_head_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_head_v1::Event;
        if let Event::Finished = event {
            if let Some(index) = state.heads.iter().position(|entry| entry.proxy == *proxy) {
                state.heads.remove(index);
                if proxy.version() >= 3 {
                    proxy.release();
                }
            }
            return;
        }
        let Some(entry) = state.head_mut(proxy) else {
            return;
        };
        let head = &mut entry.head;
        match event {
            Event::Name { name } => head.name = name,
            Event::Description { description } => head.description = description,
            Event::Mode { mode } => entry.modes.push(ModeEntry {
                proxy: mode,
                mode: Mode {
                    width: 0,
                    height: 0,
                    refresh: 0,
                    preferred: false,
                },
            }),
            Event::Enabled { enabled } => head.enabled = enabled != 0,
            Event::CurrentMode { mode } => entry.current = Some(mode.id()),
            Event::Position { x, y } => (head.x, head.y) = (x, y),
            Event::Transform {
                transform: WEnum::Value(transform),
            } => head.transform = transform.into(),
            Event::Scale { scale } => head.scale = scale,
            Event::Make { make } => head.make = make,
            Event::Model { model } => head.model = model,
            Event::SerialNumber { serial_number } => head.serial = serial_number,
            Event::AdaptiveSync { state } => {
                head.variable_refresh_rate = state == WEnum::Value(AdaptiveSyncState::Enabled);
            }
            _ => {}
        }
    }

    event_created_child!(State, ZwlrOutputHeadV1, [
        zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputModeV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputModeV1,
        event: zwlr_output_mode_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_mode_v1::Event;
        if let Event::Finished = event {
            for head in &mut state.heads {
                head.modes.retain(|entry| entry.proxy != *proxy);
                if head.current == Some(proxy.id()) {
                    head.current = None;
                }
            }
            if proxy.version() >= 3 {
                proxy.release();
            }
            return;
        }
        let Some(mode) = state.mode_mut(proxy) else {
            return;
        };
        match event {
            Event::Size { width, height } => (mode.width, mode.height) = (width, height),
            Event::Refresh { refresh } => mode.refresh = refresh,
            Event::Preferred => mode.preferred = true,
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputConfigurationV1,
        event: zwlr_output_configuration_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Canceled means something changed since the serial, and a `done`
        // with the new one is on its way.
        let succeeded = matches!(event, zwlr_output_configuration_v1::Event::Succeeded);
        state.answers.push((proxy.id(), succeeded));
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputConfigurationHeadV1,
        _: <ZwlrOutputConfigurationHeadV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<MeridianHdrManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &MeridianHdrManagerV1,
        _: <MeridianHdrManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<MeridianHdrDisplayV1, ObjectId> for State {
    fn event(
        state: &mut Self,
        proxy: &MeridianHdrDisplayV1,
        event: meridian_hdr_display_v1::Event,
        head: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use meridian_hdr_display_v1::Event;
        let Some(entry) = state
            .heads
            .iter_mut()
            .find(|entry| entry.proxy.id() == *head)
        else {
            return;
        };
        match event {
            Event::Capable { capable } => {
                entry.head.hdr_capable = capable != 0;
                if capable == 0 {
                    entry.head.hdr_peak = None;
                    entry.head.picture_brightness = None;
                }
            }
            Event::PictureBrightness { level } => entry.head.picture_brightness = Some(level),
            Event::Peak {
                peak,
                default_peak,
                from_edid,
            } => {
                entry.head.hdr_peak = Some(Peak {
                    drawn: peak,
                    default: default_peak,
                    from_edid: from_edid != 0,
                });
            }
            Event::Enabled { enabled } => entry.head.hdr = enabled != 0,
            Event::TenBitCapable { capable } => entry.head.ten_bit_capable = capable != 0,
            Event::TenBit { enabled } => entry.head.ten_bit = enabled != 0,
            Event::Done => {
                // Switched by another client, it has no wlr-output-management
                // done of its own.
                state.described = true;
                if entry.hdr_wanted == Some(entry.head.hdr) {
                    entry.hdr_wanted = None;
                    entry.answer = Some(true);
                }
                if entry.ten_bit_wanted == Some(entry.head.ten_bit) {
                    entry.ten_bit_wanted = None;
                    entry.answer = Some(true);
                }
            }
            Event::Failed => {
                if entry.hdr_wanted.take().is_some() | entry.ten_bit_wanted.take().is_some() {
                    entry.answer = Some(false);
                }
            }
            Event::Gone => {
                state.described = true;
                proxy.destroy();
                entry.hdr = None;
                entry.head.hdr_capable = false;
                entry.head.hdr_peak = None;
                entry.head.picture_brightness = None;
                entry.head.ten_bit_capable = false;
                if entry.hdr_wanted.take().is_some() | entry.ten_bit_wanted.take().is_some() {
                    entry.answer = Some(false);
                }
            }
            _ => {}
        }
    }
}
