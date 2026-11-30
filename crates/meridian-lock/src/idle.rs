//! When the user has left the session alone for a while, as the compositor
//! sees it, and the displays turned off meanwhile. Windows that keep the
//! session awake, a playing video for one, hold idleness off; the
//! compositor turns the displays on again at the first input on its own.
//!
//! It also follows whether every display is dark, whatever turned them
//! off. This keeps a Wayland connection of its own beside GTK's.

use std::{cell::RefCell, os::fd::AsFd, rc::Rc};

use meridian_protocols::idle_inhibit::client::{
    meridian_idle_inhibit_v1::MeridianIdleInhibitV1,
    meridian_idle_inhibitor_v1::MeridianIdleInhibitorV1,
};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_output::WlOutput, wl_registry, wl_seat::WlSeat},
};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use wayland_protocols_wlr::output_power_management::v1::client::{
    zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
    zwlr_output_power_v1::{self, ZwlrOutputPowerV1},
};

/// One of the things idleness is watched for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    Lock,
    /// A sixth of the blank delay before it, for the displays to dim.
    Dim,
    Blank,
    Suspend,
    /// A tablet going to sleep once its screen is off.
    Sleep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Idle(Watch),
    /// The user came back after [`Notice::Idle`].
    Resumed(Watch),
    /// Every display went dark, or one is lit again.
    Dark(bool),
}

pub struct Idle {
    connection: Connection,
    queue: RefCell<EventQueue<Heard>>,
    heard: RefCell<Heard>,
    handle: QueueHandle<Heard>,
    notifier: Option<(ExtIdleNotifierV1, WlSeat)>,
    power: Option<ZwlrOutputPowerManagerV1>,
    inhibit: Option<MeridianIdleInhibitV1>,
    inhibitor: RefCell<Option<MeridianIdleInhibitorV1>>,
    notifications: RefCell<Vec<(Watch, u32, ExtIdleNotificationV1)>>,
    off: RefCell<Vec<ZwlrOutputPowerV1>>,
    source: RefCell<Option<meridian_loop::Source>>,
}

#[derive(Default)]
struct Heard {
    notices: Vec<Notice>,
    outputs: Vec<(u32, WlOutput)>,
    power: Option<ZwlrOutputPowerManagerV1>,
    lit: Vec<(u32, ZwlrOutputPowerV1, Option<bool>)>,
    dark: bool,
}

impl Heard {
    fn follow(&mut self, name: u32, output: &WlOutput, handle: &QueueHandle<Self>) {
        if let Some(power) = &self.power {
            let control = power.get_output_power(output, handle, name);
            self.lit.push((name, control, None));
        }
    }

    fn forget(&mut self, name: u32) {
        self.lit.retain(|(followed, control, _)| {
            let kept = *followed != name;
            if !kept {
                control.destroy();
            }
            kept
        });
        self.tell_dark();
    }

    fn tell_dark(&mut self) {
        if self.lit.iter().any(|(_, _, lit)| lit.is_none()) {
            return;
        }
        let dark = !self.lit.is_empty() && self.lit.iter().all(|(_, _, lit)| *lit == Some(false));
        if dark != self.dark {
            self.dark = dark;
            self.notices.push(Notice::Dark(dark));
        }
    }
}

impl Idle {
    /// None when there is no compositor to connect to.
    pub fn connect(on_notice: impl Fn(Notice) + 'static) -> Option<Rc<Self>> {
        let connection = Connection::connect_to_env().ok()?;
        let (globals, queue) = registry_queue_init::<Heard>(&connection).ok()?;
        let handle = queue.handle();
        let notifier = globals
            .bind::<ExtIdleNotifierV1, _, _>(&handle, 1..=1, ())
            .ok()
            .zip(globals.bind::<WlSeat, _, _>(&handle, 1..=1, ()).ok());
        let power: Option<ZwlrOutputPowerManagerV1> = globals.bind(&handle, 1..=1, ()).ok();
        let inhibit: Option<MeridianIdleInhibitV1> = globals.bind(&handle, 1..=1, ()).ok();
        let mut heard = Heard {
            power: power.clone(),
            ..Heard::default()
        };
        for global in globals.contents().clone_list() {
            if global.interface == "wl_output" {
                let output = globals.registry().bind(global.name, 1, &handle, ());
                heard.follow(global.name, &output, &handle);
                heard.outputs.push((global.name, output));
            }
        }
        let idle = Rc::new(Self {
            connection,
            queue: RefCell::new(queue),
            heard: RefCell::new(heard),
            handle,
            notifier,
            power,
            inhibit,
            inhibitor: RefCell::default(),
            notifications: RefCell::default(),
            off: RefCell::default(),
            source: RefCell::default(),
        });
        let weak = Rc::downgrade(&idle);
        let source = idle.connection.as_fd().try_clone_to_owned().and_then(|fd| {
            meridian_loop::readable(fd, move || {
                let Some(idle) = weak.upgrade() else {
                    return false;
                };
                let Some(notices) = idle.dispatch() else {
                    return false;
                };
                for notice in notices {
                    on_notice(notice);
                }
                true
            })
        });
        match source {
            Ok(source) => {
                idle.source.replace(Some(source));
            }
            Err(error) => tracing::warn!("cannot wait for idle notices: {error}"),
        }
        idle.flush();
        Some(idle)
    }

    fn dispatch(&self) -> Option<Vec<Notice>> {
        let mut queue = self.queue.borrow_mut();
        if let Some(guard) = queue.prepare_read() {
            // Nothing to read is no failure: a hang-up shows below.
            let _ = guard.read();
        }
        let mut heard = self.heard.borrow_mut();
        queue.dispatch_pending(&mut heard).ok()?;
        self.flush();
        Some(std::mem::take(&mut heard.notices))
    }

    fn flush(&self) {
        let _ = self.connection.flush();
    }

    /// Whether the compositor tells of idleness.
    pub fn notifies(&self) -> bool {
        self.notifier.is_some()
    }

    /// Whether the compositor lets displays be turned off.
    pub fn powers(&self) -> bool {
        self.power.is_some()
    }

    /// Tells [`Notice::Idle`] once the session has been idle for
    /// `milliseconds`; zero stops watching. Watched for as long already,
    /// the count goes on.
    pub fn watch(&self, watch: Watch, milliseconds: u32) {
        let mut notifications = self.notifications.borrow_mut();
        let watched_already =
            |&(watched, after, _): &(Watch, u32, _)| watched == watch && after == milliseconds;
        if notifications.iter().any(watched_already) {
            return;
        }
        notifications.retain(|(watched, _, notification)| {
            let kept = *watched != watch;
            if !kept {
                notification.destroy();
            }
            kept
        });
        if let Some((notifier, seat)) = &self.notifier
            && milliseconds > 0
        {
            let notification =
                notifier.get_idle_notification(milliseconds, seat, &self.handle, watch);
            notifications.push((watch, milliseconds, notification));
        }
        self.flush();
    }

    /// Turns the displays off until the next input. Those turned off before
    /// are let go first: input may have lit them since.
    pub fn turn_off(&self) {
        let mut off = self.off.borrow_mut();
        let Some(power) = &self.power else {
            return;
        };
        for output_power in off.drain(..) {
            output_power.destroy();
        }
        for (_, output) in &self.heard.borrow().outputs {
            let output_power = power.get_output_power(output, &self.handle, ());
            output_power.set_mode(zwlr_output_power_v1::Mode::Off);
            off.push(output_power);
        }
        self.flush();
    }

    pub fn turn_on(&self) {
        for output_power in self.off.take() {
            output_power.set_mode(zwlr_output_power_v1::Mode::On);
            output_power.destroy();
        }
        self.flush();
    }

    pub fn set_inhibited(&self, inhibited: bool) {
        if inhibited {
            let mut slot = self.inhibitor.borrow_mut();
            if slot.is_none()
                && let Some(inhibit) = &self.inhibit
            {
                *slot = Some(inhibit.inhibit(&self.handle, ()));
                drop(slot);
                self.flush();
            }
        } else if let Some(inhibitor) = self.inhibitor.take() {
            inhibitor.destroy();
            self.flush();
        }
    }
}

impl Drop for Idle {
    fn drop(&mut self) {
        self.turn_on();
        if let Some(inhibitor) = self.inhibitor.take() {
            inhibitor.destroy();
        }
        for (_, _, notification) in self.notifications.take() {
            notification.destroy();
        }
        self.flush();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Heard {
    fn event(
        heard: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name, interface, ..
            } if interface == "wl_output" => {
                let output = registry.bind(name, 1, handle, ());
                heard.follow(name, &output, handle);
                heard.outputs.push((name, output));
            }
            wl_registry::Event::GlobalRemove { name } => {
                heard.outputs.retain(|(bound, _)| *bound != name);
                heard.forget(name);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, Watch> for Heard {
    fn event(
        heard: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        watch: &Watch,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => heard.notices.push(Notice::Idle(*watch)),
            ext_idle_notification_v1::Event::Resumed => {
                heard.notices.push(Notice::Resumed(*watch));
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputPowerV1, u32> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_power_v1::Event::Mode {
                mode: wayland_client::WEnum::Value(mode),
            } => {
                if let Some((_, _, lit)) =
                    heard.lit.iter_mut().find(|(followed, ..)| followed == name)
                {
                    *lit = Some(mode == zwlr_output_power_v1::Mode::On);
                }
                heard.tell_dark();
            }
            // Out of the layout: it counts as neither dark nor lit.
            zwlr_output_power_v1::Event::Failed => heard.forget(*name),
            _ => {}
        }
    }
}

macro_rules! ignore_events {
    ($($proxy:ty),+) => {
        $(
            impl Dispatch<$proxy, ()> for Heard {
                fn event(
                    _: &mut Self,
                    _: &$proxy,
                    _: <$proxy as wayland_client::Proxy>::Event,
                    (): &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }
        )+
    };
}

ignore_events!(
    ExtIdleNotifierV1,
    MeridianIdleInhibitV1,
    MeridianIdleInhibitorV1,
    WlSeat,
    WlOutput,
    ZwlrOutputPowerManagerV1,
    ZwlrOutputPowerV1
);
