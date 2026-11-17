//! The built-in display turning with the device: unless the rotation lock
//! holds it, it follows the orientation the accelerometer tells through
//! iio-sensor-proxy on the system bus. The picture from
//! before it turns is held over it and fades into the turned one, and
//! fingers on the touchscreen turn with it. A phone's display stays upright
//! while home shows with nothing over it, while locked and on the login
//! screen, and turns only for an app. While the rotation lock holds it,
//! the device turning offers a button that turns it once.

mod button;

use std::{pin::Pin, thread, time::Instant};

use calloop::{LoopHandle, channel};
use futures_util::{Stream, StreamExt, stream};
use meridian_loop::bus::{self as dbus, Properties};
use tracing::{debug, info, warn};
use zbus::{Connection, zvariant::OwnedValue};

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
    follower: Option<async_channel::Sender<bool>>,
    claimed: bool,
    pub(crate) upright: bool,
}

/// Follows the accelerometer on the system bus at `address`, or the
/// system's own, when there is one to follow, on a thread of its own,
/// which the sender it returns tells whether it is wanted.
pub fn watch(
    handle: &LoopHandle<'static, State>,
    address: Option<String>,
) -> Option<async_channel::Sender<bool>> {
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
    let (wanting, wanted) = async_channel::unbounded();
    let started = thread::Builder::new()
        .name("accelerometer".to_owned())
        .spawn(move || {
            let Some(bus) = session::system_bus(address.as_deref()) else {
                return;
            };
            if let Err(error) = async_io::block_on(follow(bus.into_inner(), sender, wanted)) {
                warn!("the accelerometer is not followed: {error}");
            }
        });
    match started {
        Ok(_) => Some(wanting),
        Err(error) => {
            warn!("the display turns with nothing: {error}");
            None
        }
    }
}

enum Heard {
    Wanted(bool),
    Sensors(bool),
    Sensed(Properties),
    Gone,
}

struct Follower {
    bus: Connection,
    sender: channel::Sender<Option<Orientation>>,
    owned: bool,
    wanted: bool,
    claimed: bool,
}

impl Follower {
    async fn reconsider(&mut self) {
        match (self.owned && self.wanted, self.claimed) {
            (true, false) => self.claimed = claim(&self.bus, &self.sender).await,
            (false, true) => {
                self.claimed = false;
                if self.owned {
                    release(&self.bus).await;
                }
                let _ = self.sender.send(None);
            }
            _ => {}
        }
    }
}

async fn follow(
    bus: Connection,
    sender: channel::Sender<Option<Orientation>>,
    wanted: async_channel::Receiver<bool>,
) -> zbus::Result<()> {
    let sensed = dbus::signals(
        &bus,
        (Some(SENSORS), SENSORS_PATH, PROPERTIES),
        Some("PropertiesChanged"),
    )
    .await?
    .filter_map(|signal| {
        let changed = dbus::body::<(String, Properties, Vec<String>)>(&signal)
            .filter(|(interface, _, _)| interface == SENSORS)
            .map(|(_, changed, _)| Heard::Sensed(changed));
        std::future::ready(changed)
    })
    .chain(stream::once(std::future::ready(Heard::Gone)));
    let sensors = dbus::owners(&bus, SENSORS)
        .await?
        .map(|owner| Heard::Sensors(owner.is_some()));
    let heard: Vec<Pin<Box<dyn Stream<Item = Heard>>>> = vec![
        Box::pin(wanted.map(Heard::Wanted)),
        Box::pin(sensed),
        Box::pin(sensors),
    ];
    let mut heard = stream::select_all(heard);
    let mut follower = Follower {
        bus,
        sender,
        owned: false,
        wanted: false,
        claimed: false,
    };
    while let Some(heard) = heard.next().await {
        match heard {
            Heard::Wanted(wanted) => follower.wanted = wanted,
            Heard::Sensors(owned) => {
                follower.owned = owned;
                if !owned {
                    follower.claimed = false;
                    let _ = follower.sender.send(None);
                }
            }
            Heard::Sensed(changed) => {
                if follower.claimed
                    && let Some(orientation) = changed.get("AccelerometerOrientation")
                {
                    let _ = follower.sender.send(orientation_of(orientation));
                }
                continue;
            }
            Heard::Gone => return Ok(()),
        }
        follower.reconsider().await;
    }
    Ok(())
}

fn orientation_of(told: &OwnedValue) -> Option<Orientation> {
    let told: &str = told.downcast_ref().ok()?;
    Orientation::parse(told)
}

/// Claims the accelerometer, telling `sender` its orientation now; while
/// claimed, it is told as it changes. iio-sensor-proxy owns its name
/// before it opens its sensors, and tells only those that claimed one when
/// it has, so it is claimed before it says it has one.
async fn claim(bus: &Connection, sender: &channel::Sender<Option<Orientation>>) -> bool {
    let claimed = bus
        .call_method(
            Some(SENSORS),
            SENSORS_PATH,
            Some(SENSORS),
            "ClaimAccelerometer",
            &(),
        )
        .await;
    if let Err(error) = claimed {
        warn!("the accelerometer is not told: {error}");
        return false;
    }
    let orientation = bus
        .call_method(
            Some(SENSORS),
            SENSORS_PATH,
            Some(PROPERTIES),
            "Get",
            &(SENSORS, "AccelerometerOrientation"),
        )
        .await
        .and_then(|reply| reply.body().deserialize::<OwnedValue>())
        .ok();
    let _ = sender.send(orientation.as_ref().and_then(orientation_of));
    true
}

async fn release(bus: &Connection) {
    let released = bus
        .call_method(
            Some(SENSORS),
            SENSORS_PATH,
            Some(SENSORS),
            "ReleaseAccelerometer",
            &(),
        )
        .await;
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

    pub(crate) fn follow_accelerometer(&mut self, follower: async_channel::Sender<bool>) {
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
            let _ = follower.try_send(wanted);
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
