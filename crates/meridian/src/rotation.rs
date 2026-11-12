//! The built-in display turning with the device: unless the rotation lock
//! holds it, it follows the orientation the accelerometer tells through
//! iio-sensor-proxy on the system bus. The picture from
//! before it turns is held over it and fades into the turned one, and
//! fingers on the touchscreen turn with it. A phone's display stays upright
//! while home shows with nothing over it, while locked and on the login
//! screen, and turns only for an app. While the rotation lock holds it,
//! the device turning offers a button that turns it once.

mod button;

use std::{cell::RefCell, thread, time::Instant};

use calloop::{LoopHandle, channel};
use gio::prelude::*;
use tracing::{debug, info, warn};

pub use self::button::{ICON, ICON_NAME, RotateButton, SIZE};
use crate::{
    geometry::{Logical, Point, Size, Transform},
    outputs::{Change, Output, Setting},
    session,
    state::State,
};

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

/// Which side of the device is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    Normal,
    BottomUp,
    LeftUp,
    RightUp,
}

impl Orientation {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "normal" => Self::Normal,
            "bottom-up" => Self::BottomUp,
            "left-up" => Self::LeftUp,
            "right-up" => Self::RightUp,
            _ => return None,
        })
    }

    fn transform(self) -> Transform {
        match self {
            Self::Normal => Transform::Normal,
            Self::BottomUp => Transform::_180,
            Self::LeftUp => Transform::_90,
            Self::RightUp => Transform::_270,
        }
    }
}

#[derive(Debug, Default)]
pub struct Rotation {
    orientation: Option<Orientation>,
    follower: Option<glib::MainContext>,
    claimed: bool,
    pub(crate) upright: bool,
}

/// Follows the accelerometer on the system bus at `address`, or the
/// system's own, when there is one to follow, on a thread of its own whose
/// main loop it returns.
pub fn watch(
    handle: &LoopHandle<'static, State>,
    address: Option<String>,
) -> Option<glib::MainContext> {
    let (sender, told) = channel::channel();
    let inserted = handle.insert_source(told, |event, (), state| {
        if let channel::Event::Msg(orientation) = event {
            state.orientation_told(orientation);
        }
    });
    if let Err(error) = inserted {
        warn!("the display turns with nothing: {error}");
        return None;
    }
    let context = glib::MainContext::new();
    let followed = context.clone();
    let started = thread::Builder::new()
        .name("accelerometer".to_owned())
        .spawn(move || follow(&followed, address.as_deref(), sender));
    match started {
        Ok(_) => Some(context),
        Err(error) => {
            warn!("the display turns with nothing: {error}");
            None
        }
    }
}

thread_local! {
    static FOLLOWER: RefCell<Option<Follower>> = const { RefCell::new(None) };
}

struct Follower {
    bus: gio::DBusConnection,
    sender: channel::Sender<Option<Orientation>>,
    owned: bool,
    wanted: bool,
    claimed: Option<gio::SignalSubscription>,
}

impl Follower {
    fn reconsider(&mut self) {
        match (self.owned && self.wanted, self.claimed.is_some()) {
            (true, false) => self.claimed = claim(&self.bus, &self.sender),
            (false, true) => {
                self.claimed = None;
                if self.owned {
                    release(&self.bus);
                }
                let _ = self.sender.send(None);
            }
            _ => {}
        }
    }
}

fn with_follower(change: impl FnOnce(&mut Follower)) {
    FOLLOWER.with_borrow_mut(|follower| {
        if let Some(follower) = follower {
            change(follower);
            follower.reconsider();
        }
    });
}

fn follow(
    context: &glib::MainContext,
    address: Option<&str>,
    sender: channel::Sender<Option<Orientation>>,
) {
    let followed = context.with_thread_default(|| {
        let Some(bus) = session::system_bus(address) else {
            return;
        };
        let main_loop = glib::MainLoop::new(Some(context), false);
        let ended = main_loop.clone();
        bus.connect_closed(move |_, _, _| ended.quit());
        let _owners = bus.subscribe_to_signal(
            Some(BUS),
            Some(BUS),
            Some("NameOwnerChanged"),
            Some(BUS_PATH),
            Some(SENSORS),
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some((_, _, owner)) = signal.parameters.get::<(String, String, String)>() {
                    with_follower(|follower| {
                        follower.owned = !owner.is_empty();
                        if !follower.owned {
                            follower.claimed = None;
                            let _ = follower.sender.send(None);
                        }
                    });
                }
            },
        );
        let has_owner = bus
            .call_sync(
                Some(BUS),
                BUS_PATH,
                BUS,
                "NameHasOwner",
                Some(&(SENSORS,).to_variant()),
                Some(glib::VariantTy::new("(b)").expect("the reply's type")),
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|reply| reply.get::<(bool,)>());
        FOLLOWER.set(Some(Follower {
            bus,
            sender,
            owned: has_owner == Some((true,)),
            wanted: false,
            claimed: None,
        }));
        main_loop.run();
        FOLLOWER.take();
    });
    if let Err(error) = followed {
        warn!("the accelerometer is not followed: {error}");
    }
}

/// Claims the accelerometer, telling `sender` its orientation now and as
/// it changes while the subscription it returns is kept. iio-sensor-proxy
/// owns its name before it opens its sensors, and tells only those that
/// claimed one when it has, so it is claimed before it says it has one.
fn claim(
    bus: &gio::DBusConnection,
    sender: &channel::Sender<Option<Orientation>>,
) -> Option<gio::SignalSubscription> {
    let property = |name: &str| {
        bus.call_sync(
            Some(SENSORS),
            SENSORS_PATH,
            PROPERTIES,
            "Get",
            Some(&(SENSORS, name).to_variant()),
            Some(glib::VariantTy::new("(v)").expect("the reply's type")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|reply| reply.child_value(0).as_variant())
    };
    let claimed = bus.call_sync(
        Some(SENSORS),
        SENSORS_PATH,
        SENSORS,
        "ClaimAccelerometer",
        None,
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    );
    if let Err(error) = claimed {
        warn!("the accelerometer is not told: {error}");
        return None;
    }
    let told = sender.clone();
    let subscription = bus.subscribe_to_signal(
        Some(SENSORS),
        Some(PROPERTIES),
        Some("PropertiesChanged"),
        Some(SENSORS_PATH),
        Some(SENSORS),
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let changed = glib::VariantDict::new(Some(&signal.parameters.child_value(1)));
            if let Some(orientation) = changed.lookup_value("AccelerometerOrientation", None) {
                let _ = told.send(orientation.str().and_then(Orientation::parse));
            }
        },
    );
    let orientation = property("AccelerometerOrientation");
    let _ = sender.send(
        orientation
            .as_ref()
            .and_then(|told| told.str())
            .and_then(Orientation::parse),
    );
    Some(subscription)
}

fn release(bus: &gio::DBusConnection) {
    let released = bus.call_sync(
        Some(SENSORS),
        SENSORS_PATH,
        SENSORS,
        "ReleaseAccelerometer",
        None,
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    );
    if let Err(error) = released {
        debug!("the accelerometer was not let go of: {error}");
    }
}

/// Where a finger at `(x, y)` across a touchscreen, each from 0 to 1 along
/// its own sides, is on a display `size` big turned by `transform`.
pub fn touched_on(
    transform: Transform,
    (x, y): (f64, f64),
    size: Size<i32, Logical>,
) -> Point<f64, Logical> {
    let (x, y) = match transform {
        Transform::Normal => (x, y),
        Transform::_90 => (1.0 - y, x),
        Transform::_180 => (1.0 - x, 1.0 - y),
        Transform::_270 => (y, 1.0 - x),
        Transform::Flipped => (1.0 - x, y),
        Transform::Flipped90 => (y, x),
        Transform::Flipped180 => (x, 1.0 - y),
        Transform::Flipped270 => (1.0 - y, 1.0 - x),
    };
    (x * f64::from(size.w), y * f64::from(size.h)).into()
}

impl State {
    fn orientation_told(&mut self, orientation: Option<Orientation>) {
        debug!("the device is {orientation:?}");
        let before = std::mem::replace(&mut self.rotation.orientation, orientation);
        self.reconsider_rotation();
        if self.shell.desktop.behaviour.rotation_locked
            && let (Some(before), Some(orientation)) = (before, orientation)
            && before != orientation
        {
            self.offer_rotation(orientation);
        }
    }

    pub(crate) fn built_in_output(&self) -> Option<Output> {
        self.shell
            .outputs
            .iter()
            .find(|output| meridian_displays::is_built_in(&output.name()))
            .cloned()
    }

    pub(crate) fn turning_output(&self) -> Option<Output> {
        let names: Vec<String> = self.shell.outputs.iter().map(Output::name).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let turning = meridian_displays::turning(&names)?;
        self.shell
            .outputs
            .iter()
            .find(|output| output.name() == turning)
            .cloned()
    }

    pub(crate) fn follow_accelerometer(&mut self, follower: glib::MainContext) {
        self.rotation.follower = Some(follower);
        self.rotation.claimed = false;
        self.reconsider_rotation();
    }

    /// Claims the accelerometer while it could turn a display lit in the
    /// session in front, or offer the button that turns it once while the
    /// rotation is held and an app is in front, and lets go of it
    /// otherwise; tells whether the rotation is held.
    pub(crate) fn reconsider_accelerometer(&mut self) -> bool {
        let held = self.shell.desktop.behaviour.rotation_locked;
        let turning = self.turning_output();
        let lit = turning.as_ref().is_some_and(|output| self.lit(output));
        let offered = turning
            .as_ref()
            .is_some_and(|output| self.app_in_front(output));
        self.claim_accelerometer((!held || offered) && lit && self.in_front());
        held
    }

    fn claim_accelerometer(&mut self, wanted: bool) {
        let rotation = &mut self.rotation;
        let Some(follower) = &rotation.follower else {
            return;
        };
        if std::mem::replace(&mut rotation.claimed, wanted) != wanted {
            follower.invoke(move || with_follower(|follower| follower.wanted = wanted));
        }
    }

    pub(crate) fn reconsider_rotation(&mut self) {
        let held = self.reconsider_accelerometer();
        if !held {
            self.shell.rotate_button.withdraw();
        }
        let (false, Some(orientation)) = (held, self.rotation.orientation) else {
            return;
        };
        let Some(output) = self.turning_output() else {
            return;
        };
        let orientation = if self.held_upright(&output) {
            Orientation::Normal
        } else {
            orientation
        };
        self.turn_display(&output, orientation.transform());
    }

    fn turn_display(&mut self, output: &Output, transform: Transform) {
        if output.current_transform() == transform {
            return;
        }
        self.hold_pictures();
        let change = Change {
            transform: Some(transform),
            ..Change::default()
        };
        if let Err(error) =
            self.configure_outputs(vec![(output.clone(), Setting::Enabled(change))], false)
        {
            warn!("{} not turned: {error}", output.name());
            return;
        }
        info!("{} turned to {transform:?}", output.name());
    }
}

impl State {
    fn held_upright(&self, output: &Output) -> bool {
        self.mobile_output().as_ref() == Some(output)
            && (self.rotation.upright
                || self.locked()
                || self.shell.home_covered(output, Instant::now()).0 <= 0.0)
    }

    pub(crate) fn turn_for_home(&mut self) {
        if self.mobile_output().is_some() || self.shell.desktop.behaviour.rotation_locked {
            self.reconsider_rotation();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_side_up_turns_the_picture_back_upright() {
        assert_eq!(
            Orientation::parse("left-up").map(Orientation::transform),
            Some(Transform::_90)
        );
        assert_eq!(
            Orientation::parse("right-up").map(Orientation::transform),
            Some(Transform::_270)
        );
        assert_eq!(
            Orientation::parse("bottom-up").map(Orientation::transform),
            Some(Transform::_180)
        );
        assert_eq!(Orientation::parse("undefined"), None);
    }

    #[test]
    fn fingers_turn_with_the_display() {
        // Of a display 300 wide and 200 tall, turned to stand 200 wide.
        let size = Size::from((200, 300));
        let corner = |transform, at| touched_on(transform, at, size);
        // Turned a quarter anticlockwise, the picture's top left shows at
        // the touchscreen's bottom left, and its top right at its top left.
        assert_eq!(corner(Transform::_90, (0.0, 1.0)), (0.0, 0.0).into());
        assert_eq!(corner(Transform::_90, (0.0, 0.0)), (200.0, 0.0).into());
        assert_eq!(corner(Transform::_270, (1.0, 0.0)), (0.0, 0.0).into());
        assert_eq!(corner(Transform::_180, (1.0, 1.0)), (0.0, 0.0).into());
        assert_eq!(corner(Transform::Normal, (0.5, 0.5)), (100.0, 150.0).into());
    }
}
