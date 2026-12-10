//! One per session. Run without options it locks at once and exits once
//! unlocked; with --daemon it stays, turns the displays off when the
//! session has been idle for as long as the session settings say, and locks
//! a while after that, before the machine sleeps, as another terminal is
//! switched to, and when logind asks. It suspends the machine once the
//! session has been idle as long as Meridian's power settings say for
//! the battery or the plug it runs on, and nothing plays. A tablet sleeps
//! soon after its screen goes dark, as long as nothing plays
//! and no window keeps the session awake, and again after a wake that
//! leaves it dark.
//! Either way a second invocation hands its request to the first and waits
//! for the unlock.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use futures_util::StreamExt as _;
use meridian_config::{
    Device, Group, Store,
    groups::{DeviceSettings, Power, Privacy},
};
use meridian_media::Players;
use meridian_toolkit::{Display, surface::Running};

use crate::{
    idle::{Idle, Notice, Watch},
    instance::{Answer, InstanceError},
    logind::{self, Logind},
    screen::{self, Message, Screen},
    screensaver::{self, ScreenSaver},
};

const REFUSED: &str = "the compositor refused to lock the session";
/// How long a tablet's screen is dark, and the session
/// unused, before it sleeps: long enough to light it again at once.
const SLEEP_AFTER_DARK: std::time::Duration = std::time::Duration::from_secs(5);

pub struct Locker {
    bus: Option<zbus::Connection>,
    screen: RefCell<Option<Running<Screen>>>,
    daemon: RefCell<Option<Daemon>>,
    waiting: RefCell<Vec<Option<async_channel::Sender<Answer>>>>,
    locked: Cell<bool>,
    sleep_waiting: Cell<bool>,
    exit_status: Cell<i32>,
}

struct Daemon {
    power: RefCell<Power>,
    device: Cell<Device>,
    on_battery: Cell<bool>,
    _following_power: meridian_loop::Task,
    idle: Option<Rc<Idle>>,
    suspend_due: Cell<bool>,
    /// Every display is dark, and has been for [`SLEEP_AFTER_DARK`] since
    /// it went or the machine woke; the wait for that.
    dark: Cell<bool>,
    dark_long: Cell<bool>,
    dark_wait: RefCell<Option<meridian_loop::Source>>,
    unused: Cell<bool>,
    players: Rc<Players>,
    logind: RefCell<Option<Rc<Logind>>>,
    screensaver: Option<ScreenSaver>,
}

impl Locker {
    pub fn new(display: &Display, bus: Option<zbus::Connection>) -> Rc<Self> {
        let locker = Rc::new(Self {
            bus,
            screen: RefCell::default(),
            daemon: RefCell::default(),
            waiting: RefCell::default(),
            locked: Cell::new(false),
            sleep_waiting: Cell::new(false),
            exit_status: Cell::new(0),
        });
        let (on_locked, on_ended, on_blank) = (
            Rc::downgrade(&locker),
            Rc::downgrade(&locker),
            Rc::downgrade(&locker),
        );
        let handlers = screen::Handlers {
            locked: Box::new(move || with(&on_locked, Self::on_locked)),
            ended: Box::new(move |failed| with(&on_ended, |locker| locker.on_ended(failed))),
            blank: Box::new(move || with(&on_blank, Self::blank)),
        };
        let screen = Running::new(display, |sender| Screen::new(display, sender, handlers));
        locker.screen.replace(Some(screen));
        locker
    }

    pub fn exit_status(&self) -> i32 {
        self.exit_status.get()
    }

    /// Locks, telling `told` how it went once it is over.
    pub fn lock_for(&self, told: Option<async_channel::Sender<Answer>>) {
        self.waiting.borrow_mut().push(told);
        self.lock();
    }

    /// Stays as the daemon, unless it is one already.
    pub fn become_daemon(self: &Rc<Self>) -> Answer {
        if self.daemon.borrow().is_some() {
            return Err(InstanceError::AlreadyRunning);
        }
        self.start_daemon();
        Ok(())
    }

    fn lock(&self) {
        if let Some(screen) = self.screen.borrow().as_ref() {
            screen.sender().send(Message::Lock);
        }
    }

    fn unlock(&self) {
        if let Some(screen) = self.screen.borrow().as_ref() {
            screen.sender().send(Message::Unlock);
        }
    }

    pub fn start_daemon(self: &Rc<Self>) {
        self.follow_files();
        let following_power = meridian_loop::Task::start(follow_battery(Rc::downgrade(self)));
        let weak = Rc::downgrade(self);
        let idle = Idle::connect(move |notice| with_rc(&weak, |locker| locker.on_idle(notice)));
        if !idle.as_ref().is_some_and(|idle| idle.notifies()) {
            tracing::warn!(
                "the compositor offers no idle notifications, so the session never locks when idle"
            );
        }
        if !idle.as_ref().is_some_and(|idle| idle.powers()) {
            tracing::warn!("the compositor cannot turn displays off, so they stay on when idle");
        }
        let weak = Rc::downgrade(self);
        let players = Players::watch(move || {
            with_rc(&weak, |locker| {
                locker.suspend_when_quiet();
                locker.sleep_when_dark();
            });
        });
        let weak = Rc::downgrade(self);
        let screensaver = self.bus.clone().map(|bus| {
            ScreenSaver::start(bus, self.locked.get(), move |event| {
                with(&weak, |locker| match event {
                    screensaver::Event::Inhibited(on) => locker.set_inhibited(on),
                    screensaver::Event::Lock => locker.lock(),
                });
            })
        });
        self.daemon.replace(Some(Daemon {
            power: RefCell::new(Store::desktop().get()),
            device: Cell::new(meridian_device::current()),
            on_battery: Cell::new(false),
            _following_power: following_power,
            idle,
            suspend_due: Cell::new(false),
            dark: Cell::new(false),
            dark_long: Cell::new(false),
            dark_wait: RefCell::default(),
            unused: Cell::new(false),
            players,
            logind: RefCell::default(),
            screensaver,
        }));
        self.take_up_logind();
        self.update_idle_timeout();
        self.update_suspend_timeout();
    }

    fn follow_files(self: &Rc<Self>) {
        const FOLLOWED: [&str; 3] = [Power::NAME, Privacy::NAME, DeviceSettings::NAME];
        let weak = Rc::downgrade(self);
        let following = meridian_loop::follow(&Store::desktop(), &FOLLOWED, move |changed| {
            if changed.iter().any(|name| name == Power::NAME) {
                with(&weak, Self::reread_power);
            }
            if changed.iter().any(|name| name == Privacy::NAME) {
                with(&weak, Self::update_idle_timeout);
            }
            if changed.iter().any(|name| name == DeviceSettings::NAME) {
                with(&weak, Self::reread_device);
            }
        });
        if let Some(following) = following {
            following.keep();
        }
    }

    fn reread_power(&self) {
        let power = Store::desktop().get::<Power>();
        let changed = {
            let daemon = self.daemon.borrow();
            let Some(daemon) = daemon.as_ref() else {
                return;
            };
            let old = daemon.power.replace(power.clone());
            (old.idle_suspend_on_battery, old.idle_suspend_plugged_in)
                != (power.idle_suspend_on_battery, power.idle_suspend_plugged_in)
        };
        if changed {
            self.update_suspend_timeout();
        }
        self.update_idle_timeout();
    }

    fn reread_device(&self) {
        meridian_device::forget();
        let device = meridian_device::current();
        let changed = (self.daemon.borrow().as_ref())
            .is_some_and(|daemon| daemon.device.replace(device) != device);
        if changed {
            self.update_idle_timeout();
        }
    }

    fn take_up_logind(self: &Rc<Self>) {
        let (lock, unlock, left, sleeping, woke) = (
            Rc::downgrade(self),
            Rc::downgrade(self),
            Rc::downgrade(self),
            Rc::downgrade(self),
            Rc::downgrade(self),
        );
        let handlers = logind::Handlers {
            lock: Box::new(move || with(&lock, Self::lock)),
            unlock: Box::new(move || with(&unlock, Self::unlock)),
            left: Box::new(move || with(&left, Self::on_left)),
            sleeping: Box::new(move || with(&sleeping, Self::on_sleeping)),
            woke: Box::new(move || with_rc(&woke, Self::on_woke)),
        };
        let weak = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            let Some(logind) = Logind::start(handlers).await else {
                return;
            };
            // The daemon before this one ended with the session locked, as
            // one that crashed does and systemd starts again: the lock goes
            // on.
            let left_locked = logind.locked_hint().await;
            with(&weak, |locker| {
                if locker.locked.get() {
                    logind.set_locked_hint(true);
                }
                locker.with_daemon(|daemon| {
                    daemon.logind.replace(Some(logind));
                });
                if left_locked {
                    locker.lock();
                }
            });
        });
    }

    fn blank(&self) {
        if let Some(idle) = self
            .daemon
            .borrow()
            .as_ref()
            .and_then(|daemon| daemon.idle.as_ref())
        {
            idle.turn_off();
        }
    }

    fn on_idle(self: &Rc<Self>, notice: Notice) {
        let idle = self
            .daemon
            .borrow()
            .as_ref()
            .and_then(|daemon| daemon.idle.clone());
        match notice {
            Notice::Idle(Watch::Lock) => self.lock(),
            Notice::Idle(Watch::Dim) => meridian_control::tell("dim on"),
            Notice::Resumed(Watch::Dim) => meridian_control::tell("dim off"),
            Notice::Idle(Watch::Blank) => {
                if let Some(idle) = idle {
                    idle.turn_off();
                }
            }
            Notice::Resumed(Watch::Blank) => {
                if let Some(idle) = idle {
                    idle.turn_on();
                }
            }
            Notice::Idle(Watch::Suspend) => {
                self.set_suspend_due(true);
                self.suspend_when_quiet();
            }
            Notice::Resumed(Watch::Suspend) => self.set_suspend_due(false),
            Notice::Resumed(Watch::Lock) => {}
            Notice::Idle(Watch::Sleep) => {
                self.with_daemon(|daemon| daemon.unused.set(true));
                self.sleep_when_dark();
            }
            Notice::Resumed(Watch::Sleep) => self.with_daemon(|daemon| daemon.unused.set(false)),
            Notice::Dark(dark) => {
                self.with_daemon(|daemon| daemon.dark.set(dark));
                self.wait_in_the_dark();
            }
        }
    }

    fn with_daemon(&self, act: impl FnOnce(&Daemon)) {
        if let Some(daemon) = self.daemon.borrow().as_ref() {
            act(daemon);
        }
    }

    fn wait_in_the_dark(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.with_daemon(|daemon| {
            daemon.dark_long.set(false);
            daemon.dark_wait.take();
            if daemon.dark.get() {
                let wait = meridian_loop::after(SLEEP_AFTER_DARK, move || {
                    with_rc(&weak, |locker| {
                        locker.with_daemon(|daemon| {
                            daemon.dark_wait.take();
                            daemon.dark_long.set(true);
                        });
                        locker.sleep_when_dark();
                    });
                });
                daemon.dark_wait.replace(Some(wait));
            }
        });
    }

    fn sleep_when_dark(self: &Rc<Self>) {
        if !meridian_device::current().handheld() {
            return;
        }
        self.suspend_while(
            |daemon| {
                daemon.dark_long.get()
                    && daemon.unused.get()
                    && !daemon.players.list().iter().any(|player| player.playing)
            },
            |daemon| daemon.dark_long.set(false),
        );
    }

    fn suspend_while(self: &Rc<Self>, due: fn(&Daemon) -> bool, asked: fn(&Daemon)) {
        let due = move |locker: &Self| locker.daemon.borrow().as_ref().is_some_and(due);
        let Some(logind) = self.logind().filter(|_| due(self)) else {
            return;
        };
        let weak = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            if !logind.may_suspend().await {
                return;
            }
            with(&weak, |locker| {
                if due(locker) {
                    logind.suspend();
                    locker.with_daemon(asked);
                }
            });
        });
    }

    fn on_woke(self: &Rc<Self>) {
        self.wait_in_the_dark();
    }

    fn set_suspend_due(&self, due: bool) {
        if let Some(daemon) = self.daemon.borrow().as_ref() {
            daemon.suspend_due.set(due);
        }
    }

    fn suspend_when_quiet(self: &Rc<Self>) {
        self.suspend_while(
            |daemon| {
                daemon.suspend_due.get()
                    && !daemon.players.list().iter().any(|player| player.playing)
            },
            |daemon| daemon.suspend_due.set(false),
        );
    }

    fn update_suspend_timeout(&self) {
        let daemon = self.daemon.borrow();
        let Some(daemon) = daemon.as_ref() else {
            return;
        };
        let on_battery = daemon.on_battery.get();
        let power = daemon.power.borrow();
        let delay = if on_battery {
            power.idle_suspend_on_battery
        } else {
            power.idle_suspend_plugged_in
        };
        if let Some(idle) = &daemon.idle {
            idle.watch(Watch::Suspend, delay.saturating_mul(1000));
        }
    }

    fn privacy(&self) -> Privacy {
        let device = (self.daemon.borrow().as_ref())
            .map_or_else(meridian_device::current, |daemon| daemon.device.get());
        Store::desktop().on(device).get()
    }

    fn lock_enabled(&self) -> bool {
        self.privacy().automatic_screen_lock
    }

    fn logind(&self) -> Option<Rc<Logind>> {
        self.daemon
            .borrow()
            .as_ref()
            .and_then(|daemon| daemon.logind.borrow().clone())
    }

    fn update_idle_timeout(&self) {
        let privacy = self.privacy();
        let daemon = self.daemon.borrow();
        let Some(daemon) = daemon.as_ref() else {
            return;
        };
        let idle_delay = (Store::desktop().on(daemon.device.get()))
            .get::<Power>()
            .blank_screen_delay;
        let (lock_enabled, lock_delay) = (privacy.automatic_screen_lock, privacy.lock_delay);
        if let Some(idle) = &daemon.idle {
            let sleeps = meridian_device::current().handheld();
            idle.watch(
                Watch::Sleep,
                if sleeps {
                    SLEEP_AFTER_DARK.as_millis() as u32
                } else {
                    0
                },
            );
            idle.watch(Watch::Dim, idle_delay.saturating_mul(1000) / 6 * 5);
            idle.watch(Watch::Blank, idle_delay.saturating_mul(1000));
            idle.watch(
                Watch::Lock,
                if lock_enabled && idle_delay > 0 {
                    idle_delay.saturating_add(lock_delay).saturating_mul(1000)
                } else {
                    0
                },
            );
        }
    }

    fn on_left(&self) {
        if Store::desktop().get::<Privacy>().lock_on_switch_away {
            self.lock();
        }
    }

    fn on_sleeping(&self) {
        let Some(logind) = self.logind() else {
            return;
        };
        // Dark before the lock comes, the displays never show it fading in,
        // and only input lights them after the machine wakes.
        self.blank();
        if !self.lock_enabled() || self.locked.get() {
            logind.allow_sleep();
            return;
        }
        // Sleep waits until the compositor says every output is covered, so
        // the desktop is never what shows on resume.
        self.sleep_waiting.set(true);
        self.lock();
    }

    fn set_inhibited(&self, inhibited: bool) {
        self.with_daemon(|daemon| {
            if let Some(idle) = &daemon.idle {
                idle.set_inhibited(inhibited);
            }
        });
    }

    fn on_locked(&self) {
        self.locked.set(true);
        self.with_daemon(|daemon| {
            if let Some(screensaver) = &daemon.screensaver {
                screensaver.set_locked(true);
            }
        });
        if let Some(logind) = self.logind() {
            logind.set_locked_hint(true);
            if self.sleep_waiting.replace(false) {
                logind.allow_sleep();
            }
        }
    }

    fn on_ended(&self, failed: bool) {
        self.locked.set(false);
        self.with_daemon(|daemon| {
            if let Some(screensaver) = &daemon.screensaver {
                screensaver.set_locked(false);
            }
        });
        if let Some(logind) = self.logind() {
            logind.set_locked_hint(false);
            if self.sleep_waiting.replace(false) {
                logind.allow_sleep();
            }
        }
        if failed {
            tracing::warn!("{REFUSED}");
            self.exit_status.set(1);
        }
        let answer = if failed {
            Err(InstanceError::Failed(REFUSED.to_owned()))
        } else {
            Ok(())
        };
        for told in self.waiting.take().into_iter().flatten() {
            let _ = told.try_send(answer.clone());
        }
        if self.daemon.borrow().is_none() {
            meridian_loop::quit();
        }
    }
}

async fn follow_battery(locker: Weak<Locker>) {
    let watched = match meridian_loop::bus::system().await {
        Ok(bus) => {
            meridian_loop::bus::watch_properties(
                &bus,
                (
                    "org.freedesktop.UPower",
                    "/org/freedesktop/UPower",
                    "org.freedesktop.UPower",
                ),
                true,
            )
            .await
        }
        Err(error) => Err(error),
    };
    let watched = match watched {
        Ok(watched) => watched,
        Err(error) => {
            tracing::warn!("no UPower to tell battery from plug: {error}");
            return;
        }
    };
    let mut watched = std::pin::pin!(watched);
    while let Some(properties) = watched.next().await {
        let on_battery = meridian_loop::bus::get::<bool>(&properties, "OnBattery").unwrap_or(false);
        let Some(locker) = locker.upgrade() else {
            return;
        };
        let changed = (locker.daemon.borrow().as_ref())
            .is_some_and(|daemon| daemon.on_battery.replace(on_battery) != on_battery);
        if changed {
            locker.update_suspend_timeout();
        }
    }
}

fn with(locker: &Weak<Locker>, act: impl FnOnce(&Locker)) {
    with_rc(locker, |locker| act(locker));
}

fn with_rc(locker: &Weak<Locker>, act: impl FnOnce(&Rc<Locker>)) {
    if let Some(locker) = locker.upgrade() {
        act(&locker);
    }
}
