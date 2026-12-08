//! Shared `net.hadess.SensorProxy` watcher on the system bus for ambient
//! light, accelerometer orientation, and proximity readings.

mod light;
mod proximity;
pub mod rotation;

use std::{pin::Pin, thread};

use calloop::{LoopHandle, channel};
use futures_util::{Stream, StreamExt, stream};
use meridian_loop::bus::{self as dbus, Properties};
use tracing::{debug, warn};
use zbus::{
    Connection, Proxy,
    proxy::{Builder, CacheProperties, MethodFlags},
    zvariant::OwnedValue,
};

use crate::{session, state::State};

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const DAEMON: &str = "org.meridian.Daemon";
const BRIGHTNESS_PATH: &str = "/org/meridian/Brightness";
const BRIGHTNESS: &str = "org.meridian.Brightness";

/// Sensor state kept by the compositor across ambient light, rotation, and
/// proximity.
#[derive(Default)]
pub struct Sensors {
    asked: Option<async_channel::Sender<Asked>>,
    light: light::Light,
    rotation: rotation::Rotation,
    proximity: proximity::Proximity,
}

/// Requests sent from the compositor loop to the shared sensor thread.
pub enum Asked {
    LightWanted(bool),
    Brightness(f64, u32),
    AccelerometerWanted(bool),
    ReadProximity,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SensorUpdate {
    Light(light::LightEvent),
    Orientation(Option<rotation::Orientation>),
    Proximity(Option<bool>),
}

enum SensorEvent {
    Asked(Asked),
    Sensors(bool),
    Sensed(Properties),
    SystemGone,
    Brightness(Properties),
    Daemon,
}

type SensorStream = Pin<Box<dyn Stream<Item = SensorEvent>>>;

/// Follows `net.hadess.SensorProxy` on the system bus at `system` (or the
/// system's own) and meridian-daemon's brightness on `session`, on one shared
/// thread.
pub fn watch(
    handle: &LoopHandle<'static, State>,
    system: Option<String>,
    session: Option<String>,
) -> Option<async_channel::Sender<Asked>> {
    let (sender, updates) = channel::channel();
    let inserted = handle.insert_source(updates, |event, (), state| match event {
        channel::Event::Msg(SensorUpdate::Light(update)) => state.light_told(update),
        channel::Event::Msg(SensorUpdate::Orientation(orientation)) => {
            state.orientation_told(orientation);
        }
        channel::Event::Msg(SensorUpdate::Proximity(near)) => state.proximity_read(near),
        channel::Event::Closed => state.proximity_gone(),
    });
    if let Err(error) = inserted {
        warn!("the sensors are not followed: {error}");
        return None;
    }
    let (asking, asked) = async_channel::unbounded();
    let started = thread::Builder::new()
        .name("sensors".to_owned())
        .spawn(move || {
            let Some(system) = session::system_bus(system.as_deref()) else {
                return;
            };
            let session = session::bus(session.as_deref());
            let following = follow(
                system.into_inner(),
                session.map(zbus::blocking::Connection::into_inner),
                sender,
                asked,
            );
            if let Err(error) = async_io::block_on(following) {
                warn!("the sensors are not followed: {error}");
            }
        });
    match started {
        Ok(_) => Some(asking),
        Err(error) => {
            warn!("the sensors are not followed: {error}");
            None
        }
    }
}

#[derive(Debug, Default)]
struct Claims {
    owned: bool,
    light_wanted: bool,
    light_claimed: Option<(Option<bool>, Option<f64>)>,
    accelerometer_wanted: bool,
    accelerometer_claimed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    None,
    Claim,
    Release,
}

impl Claims {
    fn light_action(&self) -> Action {
        match (
            self.owned && self.light_wanted,
            self.light_claimed.is_some(),
        ) {
            (true, false) => Action::Claim,
            (false, true) => Action::Release,
            _ => Action::None,
        }
    }

    fn accelerometer_action(&self) -> Action {
        match (
            self.owned && self.accelerometer_wanted,
            self.accelerometer_claimed,
        ) {
            (true, false) => Action::Claim,
            (false, true) => Action::Release,
            _ => Action::None,
        }
    }

    fn set_owned(&mut self, owned: bool) {
        self.owned = owned;
        if !owned {
            self.light_claimed = None;
            self.accelerometer_claimed = false;
        }
    }

    fn update_light(&mut self, changed: &Properties) -> Option<SensorUpdate> {
        let (has, level) = self.light_claimed.as_mut()?;
        let has_now = dbus::get::<bool>(changed, "HasAmbientLight");
        let level_now = dbus::get::<f64>(changed, "LightLevel");
        if has_now.is_none() && level_now.is_none() {
            return None;
        }
        if has_now.is_some() {
            *has = has_now;
        }
        if level_now.is_some() {
            *level = level_now;
        }
        Some(SensorUpdate::Light(light::LightEvent::Light(light::light(
            *has, *level,
        ))))
    }

    fn update_orientation(&self, changed: &Properties) -> Option<SensorUpdate> {
        if !self.accelerometer_claimed {
            return None;
        }
        changed
            .get("AccelerometerOrientation")
            .map(|value| SensorUpdate::Orientation(rotation::orientation_of(value)))
    }
}

struct Follower {
    system: Connection,
    session: Option<Connection>,
    sender: channel::Sender<SensorUpdate>,
    claims: Claims,
}

impl Follower {
    async fn handle(&mut self, event: SensorEvent) -> bool {
        match event {
            SensorEvent::Asked(Asked::LightWanted(wanted)) => {
                self.claims.light_wanted = wanted;
                self.reconsider_light().await;
            }
            SensorEvent::Asked(Asked::Brightness(level, times)) => {
                self.set_brightness(level, times);
            }
            SensorEvent::Asked(Asked::AccelerometerWanted(wanted)) => {
                self.claims.accelerometer_wanted = wanted;
                self.reconsider_accelerometer().await;
            }
            SensorEvent::Asked(Asked::ReadProximity) => self.spawn_proximity_read(),
            SensorEvent::Sensors(owned) => {
                self.claims.set_owned(owned);
                if !owned {
                    let _ = self
                        .sender
                        .send(SensorUpdate::Light(light::LightEvent::Light(None)));
                    let _ = self.sender.send(SensorUpdate::Orientation(None));
                    return true;
                }
                self.reconsider_light().await;
                self.reconsider_accelerometer().await;
            }
            SensorEvent::Sensed(changed) => self.sensed(&changed),
            SensorEvent::SystemGone => return false,
            SensorEvent::Brightness(changed) => {
                if let Some((times, level)) = dbus::get::<(u32, f64)>(&changed, "SetByHand") {
                    let _ = self
                        .sender
                        .send(SensorUpdate::Light(light::LightEvent::SetByHand {
                            times,
                            level,
                        }));
                }
            }
            SensorEvent::Daemon => {
                if let Some(session) = &self.session {
                    tell_times_set_by_hand(session, &self.sender).await;
                }
            }
        }
        true
    }

    async fn reconsider_light(&mut self) {
        match self.claims.light_action() {
            Action::Claim => self.claims.light_claimed = claim_light(&self.system).await,
            Action::Release => {
                self.claims.light_claimed = None;
                if self.claims.owned {
                    release(&self.system, "ReleaseLight", "light sensor").await;
                }
                let _ = self
                    .sender
                    .send(SensorUpdate::Light(light::LightEvent::Light(None)));
            }
            Action::None => {}
        }
    }

    async fn reconsider_accelerometer(&mut self) {
        match self.claims.accelerometer_action() {
            Action::Claim => {
                self.claims.accelerometer_claimed =
                    claim_accelerometer(&self.system, &self.sender).await;
            }
            Action::Release => {
                self.claims.accelerometer_claimed = false;
                if self.claims.owned {
                    release(&self.system, "ReleaseAccelerometer", "accelerometer").await;
                }
                let _ = self.sender.send(SensorUpdate::Orientation(None));
            }
            Action::None => {}
        }
    }

    fn sensed(&mut self, changed: &Properties) {
        if let Some(update) = self.claims.update_light(changed) {
            let _ = self.sender.send(update);
        }
        if let Some(update) = self.claims.update_orientation(changed) {
            let _ = self.sender.send(update);
        }
    }

    fn set_brightness(&self, level: f64, times_set_by_hand: u32) {
        let Some(session) = self.session.clone() else {
            return;
        };
        // Not waited for: the sensors go on being followed meanwhile.
        let spawner = session.clone();
        spawner
            .executor()
            .spawn(
                async move {
                    let set = session
                        .call_method(
                            Some(DAEMON),
                            BRIGHTNESS_PATH,
                            Some(BRIGHTNESS),
                            "SetAutomaticBrightness",
                            &(level, times_set_by_hand),
                        )
                        .await;
                    if let Err(error) = set {
                        debug!("the brightness was not set to {level}: {error}");
                    }
                },
                "brightness",
            )
            .detach();
    }

    fn spawn_proximity_read(&self) {
        let bus = self.system.clone();
        let sender = self.sender.clone();
        self.system
            .executor()
            .spawn(
                async move {
                    let near = proximity::read(&bus).await.ok().flatten();
                    let _ = sender.send(SensorUpdate::Proximity(near));
                },
                "proximity",
            )
            .detach();
    }
}

async fn follow(
    system: Connection,
    session: Option<Connection>,
    sender: channel::Sender<SensorUpdate>,
    asked: async_channel::Receiver<Asked>,
) -> zbus::Result<()> {
    let mut heard: Vec<SensorStream> = vec![Box::pin(asked.map(SensorEvent::Asked))];
    heard.extend(subscribe_system(&system).await?);
    if let Some(session) = &session {
        heard.extend(subscribe_session(session).await?);
    }
    let mut heard = stream::select_all(heard);
    let mut follower = Follower {
        system,
        session,
        sender,
        claims: Claims::default(),
    };
    while let Some(event) = heard.next().await {
        if !follower.handle(event).await {
            return Ok(());
        }
    }
    Ok(())
}

async fn subscribe_system(system: &Connection) -> zbus::Result<Vec<SensorStream>> {
    // Subscribed before claiming, as the first reading can come before the
    // claim's reply.
    let sensed = dbus::signals(
        system,
        (Some(SENSORS), SENSORS_PATH, PROPERTIES),
        Some("PropertiesChanged"),
    )
    .await?
    .filter_map(|signal| {
        let changed = dbus::body::<(String, Properties, Vec<String>)>(&signal)
            .filter(|(interface, _, _)| interface == SENSORS)
            .map(|(_, changed, _)| SensorEvent::Sensed(changed));
        std::future::ready(changed)
    })
    .chain(stream::once(std::future::ready(SensorEvent::SystemGone)));
    let sensors = dbus::owners(system, SENSORS)
        .await?
        .map(|owner| SensorEvent::Sensors(owner.is_some()));
    Ok(vec![Box::pin(sensed), Box::pin(sensors)])
}

async fn subscribe_session(session: &Connection) -> zbus::Result<Vec<SensorStream>> {
    let brightness = dbus::signals(
        session,
        (Some(DAEMON), BRIGHTNESS_PATH, PROPERTIES),
        Some("PropertiesChanged"),
    )
    .await?
    .filter_map(|signal| {
        let changed = dbus::body::<(String, Properties, Vec<String>)>(&signal)
            .filter(|(interface, _, _)| interface == BRIGHTNESS)
            .map(|(_, changed, _)| SensorEvent::Brightness(changed));
        std::future::ready(changed)
    });
    // A daemon started again counts from nothing, and one already there has
    // counted what was never told here.
    let daemons = dbus::owners(session, DAEMON)
        .await?
        .filter_map(|owner| std::future::ready(owner.map(|_| SensorEvent::Daemon)));
    Ok(vec![Box::pin(brightness), Box::pin(daemons)])
}

async fn tell_times_set_by_hand(session: &Connection, sender: &channel::Sender<SensorUpdate>) {
    let told = property(session, DAEMON, BRIGHTNESS_PATH, BRIGHTNESS, "SetByHand")
        .await
        .and_then(|set| <(u32, f64)>::try_from(set).ok());
    if let Some((times, _)) = told {
        let _ = sender.send(SensorUpdate::Light(light::LightEvent::TimesSetByHand(
            times,
        )));
    }
}

pub(super) async fn sensor_proxy(
    bus: &Connection,
    interface: &'static str,
) -> zbus::Result<Proxy<'static>> {
    Builder::new(bus)
        .destination(SENSORS)?
        .path(SENSORS_PATH)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

async fn property(
    bus: &Connection,
    service: &str,
    path: &str,
    interface: &str,
    name: &str,
) -> Option<OwnedValue> {
    let proxy: Proxy<'_> = Builder::new(bus)
        .destination(service)
        .ok()?
        .path(path)
        .ok()?
        .interface(PROPERTIES)
        .ok()?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()?;
    proxy
        .call_with_flags("Get", MethodFlags::NoAutoStart.into(), &(interface, name))
        .await
        .ok()?
}

async fn claim_light(bus: &Connection) -> Option<(Option<bool>, Option<f64>)> {
    let claimed = bus
        .call_method(
            Some(SENSORS),
            SENSORS_PATH,
            Some(SENSORS),
            "ClaimLight",
            &(),
        )
        .await;
    if let Err(error) = claimed {
        warn!("the light is not told: {error}");
        return None;
    }
    let has = property(bus, SENSORS, SENSORS_PATH, SENSORS, "HasAmbientLight")
        .await
        .and_then(|has| bool::try_from(has).ok());
    Some((has, None))
}

async fn claim_accelerometer(bus: &Connection, sender: &channel::Sender<SensorUpdate>) -> bool {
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
    let orientation = property(
        bus,
        SENSORS,
        SENSORS_PATH,
        SENSORS,
        "AccelerometerOrientation",
    )
    .await;
    let _ = sender.send(SensorUpdate::Orientation(
        orientation.as_ref().and_then(rotation::orientation_of),
    ));
    true
}

async fn release(bus: &Connection, method: &str, sensor: &str) {
    let released = bus
        .call_method(Some(SENSORS), SENSORS_PATH, Some(SENSORS), method, &())
        .await;
    if let Err(error) = released {
        debug!("the {sensor} was not let go of: {error}");
    }
}

impl State {
    pub(crate) fn follow_sensors(&mut self, asked: async_channel::Sender<Asked>) {
        self.sensors.asked = Some(asked);
        self.sensors.light.claimed = false;
        self.sensors.rotation.claimed = false;
        self.reconsider_light();
        self.reconsider_rotation();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_claims_track_light_and_accelerometer_across_owner_restarts() {
        let mut claims = Claims {
            light_wanted: true,
            accelerometer_wanted: false,
            ..Claims::default()
        };
        assert_eq!(claims.light_action(), Action::None);
        assert_eq!(claims.accelerometer_action(), Action::None);

        claims.set_owned(true);
        assert_eq!(claims.light_action(), Action::Claim);
        assert_eq!(claims.accelerometer_action(), Action::None);
        claims.light_claimed = Some((Some(true), None));
        assert_eq!(claims.light_action(), Action::None);

        claims.accelerometer_wanted = true;
        assert_eq!(claims.accelerometer_action(), Action::Claim);
        claims.accelerometer_claimed = true;

        claims.light_wanted = false;
        assert_eq!(claims.light_action(), Action::Release);
        assert_eq!(claims.accelerometer_action(), Action::None);
        claims.light_claimed = None;

        // Owner restart drops active claims and reclaims only wanted sensors.
        claims.set_owned(false);
        assert!(claims.light_claimed.is_none());
        assert!(!claims.accelerometer_claimed);
        assert_eq!(claims.light_action(), Action::None);
        assert_eq!(claims.accelerometer_action(), Action::None);

        claims.set_owned(true);
        assert_eq!(claims.light_action(), Action::None);
        assert_eq!(claims.accelerometer_action(), Action::Claim);
    }

    #[test]
    fn sensed_properties_dispatch_only_to_claimed_sensors() {
        let mut claims = Claims::default();
        let mut changed = Properties::new();
        changed.insert(
            "LightLevel".to_owned(),
            OwnedValue::try_from(zbus::zvariant::Value::from(120.0_f64)).expect("lux value"),
        );
        changed.insert(
            "AccelerometerOrientation".to_owned(),
            OwnedValue::try_from(zbus::zvariant::Value::from("left-up")).expect("orientation"),
        );

        assert_eq!(claims.update_light(&changed), None);
        assert_eq!(claims.update_orientation(&changed), None);

        claims.light_claimed = Some((Some(true), None));
        claims.accelerometer_claimed = true;
        assert_eq!(
            claims.update_light(&changed),
            Some(SensorUpdate::Light(light::LightEvent::Light(Some(120.0))))
        );
        assert_eq!(
            claims.update_orientation(&changed),
            Some(SensorUpdate::Orientation(Some(
                rotation::Orientation::LeftUp
            )))
        );
    }
}
