//! One per session. Run without options it locks at once and exits once
//! unlocked; with --daemon it stays, turns the displays off when the
//! session has been idle for as long as the session settings say, and locks
//! a while after that, before the machine sleeps, as another terminal is
//! switched to, and when logind asks. It suspends the machine once the
//! session has been idle as long as Meridian's power settings say for
//! the battery or the plug it runs on, and nothing plays. A phone or a
//! tablet sleeps soon after its screen goes dark, as long as nothing plays
//! and no window keeps the session awake, and again after a wake that
//! leaves it dark.
//! Either way a second invocation hands its request to the first and waits
//! for the unlock.

use std::{
    cell::{Cell, RefCell},
    os::fd::{AsFd, AsRawFd},
    rc::{Rc, Weak},
};

use gio::{ApplicationCommandLine, ApplicationHoldGuard, prelude::*};
use meridian_config::{
    Device, Group, Store,
    groups::{DeviceSettings, Power},
};
use meridian_face::settings_if_installed;
use meridian_media::Players;
use meridian_toolkit::{App, Display};

use crate::{
    idle::{Idle, Notice, Watch},
    logind::{self, Logind},
    screen::{self, Message, Screen},
};

const REFUSED: &str = "the compositor refused to lock the session";
/// How long a phone's or a tablet's screen is dark, and the session
/// unused, before it sleeps: long enough to light it again at once.
const SLEEP_AFTER_DARK: std::time::Duration = std::time::Duration::from_secs(5);

pub struct Locker {
    application: gio::Application,
    screen: RefCell<Option<App<Screen>>>,
    daemon: RefCell<Option<Daemon>>,
    waiting: RefCell<Vec<(ApplicationCommandLine, ApplicationHoldGuard)>>,
    locked: Cell<bool>,
    sleep_waiting: Cell<bool>,
    exit_status: Cell<i32>,
}

struct Daemon {
    _hold: ApplicationHoldGuard,
    screensaver: Option<gio::Settings>,
    session: Option<gio::Settings>,
    behaviour: Option<gio::Settings>,
    power: RefCell<Power>,
    device: Cell<Device>,
    upower: Option<gio::DBusProxy>,
    idle: Option<Rc<Idle>>,
    suspend_due: Cell<bool>,
    /// Every display is dark, and has been for [`SLEEP_AFTER_DARK`] since
    /// it went or the machine woke; the wait for that.
    dark: Cell<bool>,
    dark_long: Cell<bool>,
    dark_wait: RefCell<Option<glib::SourceId>>,
    unused: Cell<bool>,
    players: Rc<Players>,
    logind: RefCell<Option<Rc<Logind>>>,
}

impl Locker {
    pub fn new(application: &impl IsA<gio::Application>, display: &Display) -> Rc<Self> {
        let locker = Rc::new(Self {
            application: application.clone().upcast(),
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
        let screen = App::new(display, |sender| {
            Screen::new(
                display,
                sender,
                settings_if_installed("org.gnome.desktop.interface"),
                settings_if_installed("org.gnome.desktop.background"),
                handlers,
            )
        });
        locker.screen.replace(Some(screen));
        locker
    }

    pub fn exit_status(&self) -> i32 {
        self.exit_status.get()
    }

    pub fn handle(self: &Rc<Self>, invocation: &ApplicationCommandLine) -> glib::ExitCode {
        if !invocation.options_dict().contains("daemon") {
            self.waiting
                .borrow_mut()
                .push((invocation.clone(), self.application.hold()));
            self.lock();
            return glib::ExitCode::SUCCESS;
        }
        if self.daemon.borrow().is_some() {
            invocation.printerr_literal("meridian-lock is already running\n");
            return glib::ExitCode::FAILURE;
        }
        self.start_daemon();
        glib::ExitCode::SUCCESS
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

    fn start_daemon(self: &Rc<Self>) {
        let screensaver = settings_if_installed("org.gnome.desktop.screensaver");
        let session = settings_if_installed("org.gnome.desktop.session");
        for settings in [&screensaver, &session].into_iter().flatten() {
            let weak = Rc::downgrade(self);
            settings.connect_changed(None, move |_, _| with(&weak, Self::update_idle_timeout));
        }
        self.follow_files();
        let behaviour = settings_if_installed("org.meridian.behaviour");
        let upower = gio::DBusProxy::for_bus_sync(
            gio::BusType::System,
            gio::DBusProxyFlags::NONE,
            None,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower",
            "org.freedesktop.UPower",
            gio::Cancellable::NONE,
        )
        .inspect_err(|error| tracing::warn!("no UPower to tell battery from plug: {error}"))
        .ok();
        if let Some(upower) = &upower {
            let weak = Rc::downgrade(self);
            upower.connect_local("g-properties-changed", false, move |values| {
                if values[1].get::<glib::Variant>().is_ok_and(|changed| {
                    glib::VariantDict::new(Some(&changed)).contains("OnBattery")
                }) {
                    with(&weak, Self::update_suspend_timeout);
                }
                None
            });
        }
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
        self.daemon.replace(Some(Daemon {
            _hold: self.application.hold(),
            screensaver,
            session,
            behaviour,
            power: RefCell::new(Store::desktop().get()),
            device: Cell::new(meridian_device::current()),
            upower,
            idle,
            suspend_due: Cell::new(false),
            dark: Cell::new(false),
            dark_long: Cell::new(false),
            dark_wait: RefCell::default(),
            unused: Cell::new(false),
            players,
            logind: RefCell::default(),
        }));
        self.take_up_logind();
        self.update_idle_timeout();
        self.update_suspend_timeout();
    }

    fn follow_files(self: &Rc<Self>) {
        let mut watcher = match Store::desktop().watch() {
            Ok(watcher) => watcher,
            Err(error) => {
                tracing::warn!("the power settings are not followed: {error}");
                return;
            }
        };
        let weak = Rc::downgrade(self);
        glib_unix::unix_fd_add_local(
            watcher.as_fd().as_raw_fd(),
            glib::IOCondition::IN,
            move |_, _| {
                let changed = watcher.changed();
                if changed.iter().any(|name| name == Power::NAME) {
                    with(&weak, Self::reread_power);
                }
                if changed.iter().any(|name| name == DeviceSettings::NAME) {
                    with(&weak, Self::reread_device);
                }
                glib::ControlFlow::Continue
            },
        );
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
        glib::spawn_future_local(async move {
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
            if let Some(wait) = daemon.dark_wait.take() {
                wait.remove();
            }
            if daemon.dark.get() {
                let wait = glib::timeout_add_local_once(SLEEP_AFTER_DARK, move || {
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
        glib::spawn_future_local(async move {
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
        let on_battery = daemon
            .upower
            .as_ref()
            .and_then(|upower| upower.cached_property("OnBattery")?.get::<bool>())
            .unwrap_or(false);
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

    fn lock_enabled(&self) -> bool {
        self.daemon
            .borrow()
            .as_ref()
            .and_then(|daemon| daemon.screensaver.as_ref())
            .is_none_or(|screensaver| screensaver.boolean("lock-enabled"))
    }

    fn logind(&self) -> Option<Rc<Logind>> {
        self.daemon
            .borrow()
            .as_ref()
            .and_then(|daemon| daemon.logind.borrow().clone())
    }

    fn update_idle_timeout(&self) {
        let lock_enabled = self.lock_enabled();
        let daemon = self.daemon.borrow();
        let Some(daemon) = daemon.as_ref() else {
            return;
        };
        let delay = |settings: Option<&gio::Settings>, key: &str, otherwise: u32| {
            settings
                .and_then(|settings| meridian_device::value(settings, key).get::<u32>())
                .unwrap_or(otherwise)
        };
        let idle_delay = delay(daemon.session.as_ref(), "idle-delay", 300);
        let lock_delay = delay(daemon.screensaver.as_ref(), "lock-delay", 0);
        if let Some(idle) = &daemon.idle {
            let sleeps = meridian_device::current().handheld();
            #[expect(clippy::cast_possible_truncation, reason = "a few seconds")]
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
        let wanted = self
            .daemon
            .borrow()
            .as_ref()
            .and_then(|daemon| daemon.behaviour.as_ref())
            .is_none_or(|behaviour| behaviour.boolean("lock-on-switch-away"));
        if wanted {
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

    fn on_locked(&self) {
        self.locked.set(true);
        if let Some(logind) = self.logind() {
            logind.set_locked_hint(true);
            if self.sleep_waiting.replace(false) {
                logind.allow_sleep();
            }
        }
    }

    fn on_ended(&self, failed: bool) {
        self.locked.set(false);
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
        for (invocation, _hold) in self.waiting.take() {
            if failed {
                invocation.printerr_literal(&format!("{REFUSED}\n"));
                invocation.set_exit_code(glib::ExitCode::FAILURE);
            }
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
