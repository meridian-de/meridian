//! The battery running low while it runs the computer: a notification,
//! with its sound, at the low level the power settings set and again
//! at the critical one; and Power Saver from the low level on, the mode
//! before it given back once the battery charges, unless another was
//! picked meanwhile.

use meridian_locale::tr;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use meridian_config::groups;

use zbus::zvariant::Value;

use crate::{config, control_center::bus, notify};

use meridian_services::upower::{
    DEVICE, DISPLAY_DEVICE as BATTERY_PATH, PROFILES, PROFILES_PATH, SERVICE as UPOWER,
};
const SAVER: &str = "power-saver";
const DISCHARGING: [u32; 3] = [2, 3, 6];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Fine,
    Low,
    Critical,
}

fn stage(percentage: f64, discharging: bool, low: u32, critical: u32) -> Stage {
    if !discharging {
        Stage::Fine
    } else if percentage <= f64::from(critical) {
        Stage::Critical
    } else if percentage <= f64::from(low) {
        Stage::Low
    } else {
        Stage::Fine
    }
}

struct Warning {
    stage: Cell<Stage>,
    shown: Cell<u32>,
    generation: Cell<u64>,
}

impl Warning {
    fn new() -> Self {
        Self {
            stage: Cell::new(Stage::Fine),
            shown: Cell::new(0),
            generation: Cell::new(0),
        }
    }
}

/// Follows the battery while kept.
pub struct LowBattery {
    battery: RefCell<Option<bus::Watched>>,
    profiles: RefCell<Option<bus::Watched>>,
    warning: Rc<Warning>,
    before: RefCell<Option<String>>,
    starting: RefCell<Vec<meridian_loop::Task>>,
}

impl LowBattery {
    pub fn follow() -> Rc<Self> {
        let low = Rc::new(Self {
            battery: RefCell::default(),
            profiles: RefCell::default(),
            warning: Rc::new(Warning::new()),
            before: RefCell::default(),
            starting: RefCell::default(),
        });
        let wanted = [
            (BATTERY_PATH, DEVICE, true),
            (PROFILES_PATH, PROFILES, false),
        ];
        let tasks = wanted
            .into_iter()
            .map(|(path, interface, battery)| {
                let weak = Rc::downgrade(&low);
                let name = if battery { UPOWER } else { PROFILES };
                meridian_loop::Task::start(async move {
                    let told = weak.clone();
                    let changed = move |_: &bus::Watched| {
                        if let Some(low) = told.upgrade() {
                            low.heard();
                        }
                    };
                    let watched =
                        bus::watch(bus::Bus::System, (name, path, interface), false, changed).await;
                    let (Some(watched), Some(low)) = (watched, weak.upgrade()) else {
                        return;
                    };
                    let held = if battery { &low.battery } else { &low.profiles };
                    held.replace(Some(watched));
                    low.heard();
                })
            })
            .collect();
        low.starting.replace(tasks);
        low
    }

    fn heard(&self) {
        let battery = self.battery.borrow().clone();
        let battery = battery.as_ref();
        if !bus::owned(battery) || !bus::flag(battery, "IsPresent") {
            return;
        }
        let percentage = bus::level(battery, "Percentage");
        let discharging =
            DISCHARGING.contains(&bus::cached::<u32>(battery, "State").unwrap_or_default());
        let power = config::get::<groups::Power>();
        let now = stage(
            percentage,
            discharging,
            power.low_battery_level,
            power.critical_battery_level,
        );
        let before = self.warning.stage.replace(now);
        if now > before {
            self.warn(now, percentage);
            if before == Stage::Fine {
                self.save_power();
            }
        } else if now == Stage::Fine && before != Stage::Fine {
            self.take_warning_away();
        }
        if !discharging {
            self.give_mode_back();
        }
    }

    fn save_power(&self) {
        let Some(profiles) = self.profiles.borrow().clone() else {
            return;
        };
        let wanted = config::get::<groups::Power>().low_battery_power_saver;
        let active: Option<String> = bus::cached(Some(&profiles), "ActiveProfile");
        if !wanted || !bus::owned(Some(&profiles)) || active.as_deref() == Some(SAVER) {
            return;
        }
        self.before.replace(active);
        profiles.set_property("ActiveProfile", meridian_loop::bus::owned(SAVER));
    }

    fn give_mode_back(&self) {
        let Some(before) = self.before.take() else {
            return;
        };
        let Some(profiles) = self.profiles.borrow().clone() else {
            return;
        };
        // Queried live instead of trusting cached state: the battery's
        // change can be heard before that of a mode picked just before it.
        meridian_loop::spawn(async move {
            let active = profiles.read("ActiveProfile").await.ok();
            if active
                .and_then(|active| String::try_from(active).ok())
                .as_deref()
                == Some(SAVER)
            {
                profiles.set_property("ActiveProfile", meridian_loop::bus::owned(before));
            }
        });
    }

    fn warn(&self, stage: Stage, percentage: f64) {
        let left = format!("{}%", percentage.round());
        let (summary, body, icon, sound, urgency) = if stage == Stage::Critical {
            (
                tr!("battery-nearly-empty"),
                tr!("left-left-plug-the-computer-in", left = &left),
                "battery-caution-symbolic",
                "battery-caution",
                2u8,
            )
        } else {
            (
                tr!("battery-low"),
                tr!("left-left", left = &left),
                "battery-low-symbolic",
                "battery-low",
                1u8,
            )
        };
        let hints: HashMap<&str, Value<'_>> = HashMap::from([
            ("urgency", Value::from(urgency)),
            ("sound-name", Value::from(sound)),
        ]);
        let replaces = self.warning.shown.get();
        self.post_warning(
            async move {
                let notice = notify::Notice {
                    app: &tr!("power"),
                    replaces,
                    icon,
                    summary: &summary,
                    body: &body,
                    actions: &[],
                    hints,
                };
                notify::post(notice).await
            },
            close_notification,
        );
    }

    fn post_warning(
        &self,
        post: impl Future<Output = zbus::Result<u32>> + 'static,
        close: impl FnOnce(u32) + 'static,
    ) {
        let generation = self.warning.generation.get().wrapping_add(1);
        self.warning.generation.set(generation);
        let warning = Rc::clone(&self.warning);
        meridian_loop::spawn(async move {
            match post.await {
                Ok(id) => {
                    if warning.generation.get() == generation && warning.stage.get() != Stage::Fine
                    {
                        warning.shown.set(id);
                    } else if id != 0 && id != warning.shown.get() {
                        close(id);
                    }
                }
                Err(error) => tracing::warn!("the low battery was not told of: {error}"),
            }
        });
    }

    fn take_warning_away(&self) {
        self.clear_warning(close_notification);
    }

    fn clear_warning(&self, close: impl FnOnce(u32)) {
        let generation = self.warning.generation.get().wrapping_add(1);
        self.warning.generation.set(generation);
        let id = self.warning.shown.replace(0);
        if id == 0 {
            return;
        }
        close(id);
    }
}

fn close_notification(id: u32) {
    meridian_loop::spawn(async move {
        let _ = notify::close(id).await;
    });
}

#[cfg(test)]
mod tests {
    use std::{
        pin::Pin,
        task::{Context, Poll, Waker},
    };

    use super::*;

    struct PendingPost {
        id: Rc<Cell<Option<u32>>>,
        waker: Rc<RefCell<Option<Waker>>>,
    }

    impl PendingPost {
        fn new() -> (Self, Self) {
            let id = Rc::new(Cell::new(None));
            let waker = Rc::new(RefCell::new(None));
            (
                Self {
                    id: Rc::clone(&id),
                    waker: Rc::clone(&waker),
                },
                Self { id, waker },
            )
        }

        fn resolve(&self, id: u32) {
            self.id.set(Some(id));
            if let Some(waker) = self.waker.borrow_mut().take() {
                waker.wake();
            }
        }
    }

    impl Future for PendingPost {
        type Output = zbus::Result<u32>;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            if let Some(id) = self.id.get() {
                Poll::Ready(Ok(id))
            } else {
                self.waker.replace(Some(cx.waker().clone()));
                Poll::Pending
            }
        }
    }

    fn test_low_battery() -> LowBattery {
        LowBattery {
            battery: RefCell::default(),
            profiles: RefCell::default(),
            warning: Rc::new(Warning::new()),
            before: RefCell::default(),
            starting: RefCell::default(),
        }
    }

    #[test]
    fn the_battery_is_low_and_critical_only_while_it_runs_the_computer() {
        assert_eq!(stage(50.0, true, 20, 5), Stage::Fine);
        assert_eq!(stage(20.0, true, 20, 5), Stage::Low);
        assert_eq!(stage(5.0, true, 20, 5), Stage::Critical);
        assert_eq!(stage(3.0, false, 20, 5), Stage::Fine);
    }

    #[test]
    fn charger_connecting_during_in_flight_post_closes_stale_notification() {
        let mut event_loop = meridian_loop::Loop::new().expect("event loop");
        let low = test_low_battery();
        let closed = Rc::new(RefCell::new(Vec::new()));
        let (future, handle) = PendingPost::new();

        low.warning.stage.set(Stage::Low);
        let closed_on_post = Rc::clone(&closed);
        low.post_warning(future, move |id| closed_on_post.borrow_mut().push(id));
        event_loop.settle().expect("settle pending post");

        low.warning.stage.set(Stage::Fine);
        let closed_on_clear = Rc::clone(&closed);
        low.clear_warning(move |id| closed_on_clear.borrow_mut().push(id));
        event_loop.settle().expect("settle clear");

        handle.resolve(42);
        event_loop.settle().expect("settle resolved post");

        assert_eq!(
            low.warning.shown.get(),
            0,
            "stale low-battery notification id must not be kept after charging resumes"
        );
        assert_eq!(
            &*closed.borrow(),
            &[42],
            "stale low-battery notification must be closed once post resolves"
        );
    }

    #[test]
    fn superseded_in_flight_warning_does_not_overwrite_newer_notification() {
        let mut event_loop = meridian_loop::Loop::new().expect("event loop");
        let low = test_low_battery();
        let closed = Rc::new(RefCell::new(Vec::new()));
        let (low_future, low_handle) = PendingPost::new();
        let (crit_future, crit_handle) = PendingPost::new();

        low.warning.stage.set(Stage::Low);
        let closed_low = Rc::clone(&closed);
        low.post_warning(low_future, move |id| closed_low.borrow_mut().push(id));
        event_loop.settle().expect("settle low post");

        low.warning.stage.set(Stage::Critical);
        let closed_crit = Rc::clone(&closed);
        low.post_warning(crit_future, move |id| closed_crit.borrow_mut().push(id));
        event_loop.settle().expect("settle critical post");

        crit_handle.resolve(20);
        event_loop.settle().expect("settle critical resolve");
        assert_eq!(low.warning.shown.get(), 20);

        low_handle.resolve(10);
        event_loop.settle().expect("settle stale low resolve");

        assert_eq!(
            low.warning.shown.get(),
            20,
            "superseded low warning must not overwrite newer critical notification id"
        );
        assert_eq!(
            &*closed.borrow(),
            &[10],
            "superseded low warning notification must be closed"
        );
    }

    #[test]
    fn superseded_post_returning_active_replaces_id_keeps_active_notification() {
        let mut event_loop = meridian_loop::Loop::new().expect("event loop");
        let low = test_low_battery();
        let closed = Rc::new(RefCell::new(Vec::new()));
        let (low_future, low_handle) = PendingPost::new();
        let (crit_future, crit_handle) = PendingPost::new();

        low.warning.stage.set(Stage::Low);
        let closed_low = Rc::clone(&closed);
        low.post_warning(low_future, move |id| closed_low.borrow_mut().push(id));
        event_loop.settle().expect("settle low post");

        low.warning.stage.set(Stage::Critical);
        let closed_crit = Rc::clone(&closed);
        low.post_warning(crit_future, move |id| closed_crit.borrow_mut().push(id));
        event_loop.settle().expect("settle critical post");

        crit_handle.resolve(7);
        event_loop.settle().expect("settle critical resolve");
        low_handle.resolve(7);
        event_loop.settle().expect("settle stale low resolve");

        assert_eq!(low.warning.shown.get(), 7);
        assert!(closed.borrow().is_empty());
    }
}
