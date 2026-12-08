//! The proximity sensor iio-sensor-proxy tells of on the system bus, which
//! keeps a phone or a tablet in a pocket or face down from lighting its dark
//! screen with what passes for a double tap there. It is claimed for one
//! reading at each such double tap and let go of at once: held while the
//! screen is dark, it keeps the sensor hub waking, and wakes the machine
//! from sleep each time something comes near or goes.

use std::{future::Future, pin::pin, time::Duration};

use futures_util::future::{Either, select};
use tracing::{debug, warn};
use zbus::{Connection, Proxy, proxy::MethodFlags, zvariant::OwnedValue};

use super::{Asked, PROPERTIES, SENSORS, sensor_proxy};
use crate::state::State;

const READING_LONGEST: Duration = Duration::from_millis(500);

#[derive(Debug, Default)]
pub(super) struct Proximity {
    reading: bool,
}

pub(super) async fn read(bus: &Connection) -> zbus::Result<Option<bool>> {
    let sensors = sensor_proxy(bus, SENSORS).await?;
    let properties = sensor_proxy(bus, PROPERTIES).await?;
    // iio-sensor-proxy answers the claim of a sensor nobody else holds once
    // it has read, and that of one held already at once, so what it tells
    // then is a reading of now.
    let claimed = in_time(call(&sensors, "ClaimProximity")).await;
    let near = match claimed {
        Ok(()) => in_time(properties.call_with_flags::<_, _, OwnedValue>(
            "Get",
            MethodFlags::NoAutoStart.into(),
            &(SENSORS, "ProximityNear"),
        ))
        .await
        .inspect_err(|error| warn!("the proximity sensor's reading is not told: {error}"))
        .ok()
        .flatten()
        .and_then(|near| bool::try_from(near).ok()),
        Err(zbus::Error::InputOutput(error)) => return Err(zbus::Error::InputOutput(error)),
        Err(error) => {
            debug!("the proximity sensor did not read: {error}");
            None
        }
    };
    // Let go of even when the claim was not answered in time: iio-sensor-proxy
    // holds the sensor for a claim from the moment it hears it.
    if let Err(error) = in_time(call(&sensors, "ReleaseProximity")).await {
        debug!("the proximity sensor was not let go of: {error}");
    }
    Ok(near)
}

async fn in_time<T>(asked: impl Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    match select(pin!(asked), pin!(async_io::Timer::after(READING_LONGEST))).await {
        Either::Left((answer, _)) => answer,
        Either::Right(_) => Err(zbus::Error::Failure("no answer in time".to_owned())),
    }
}

async fn call(sensors: &Proxy<'_>, method: &str) -> zbus::Result<()> {
    sensors
        .call_with_flags::<_, _, ()>(method, MethodFlags::NoAutoStart.into(), &())
        .await
        .map(drop)
}

impl State {
    pub(crate) fn wake_unless_near(&mut self) {
        let Some(asked) = self.sensors.asked.as_ref().filter(|_| self.displays_dark()) else {
            self.seat_used();
            return;
        };
        if std::mem::replace(&mut self.sensors.proximity.reading, true) {
            return;
        }
        if asked.try_send(Asked::ReadProximity).is_err() {
            self.sensors.asked = None;
            self.sensors.proximity.reading = false;
            self.seat_used();
        }
    }

    pub(super) fn proximity_read(&mut self, near: Option<bool>) {
        debug!("something is near the screen: {near:?}");
        self.sensors.proximity.reading = false;
        if near != Some(true) && self.displays_dark() {
            self.seat_used();
        }
    }

    pub(super) fn proximity_gone(&mut self) {
        self.sensors.asked = None;
        if std::mem::take(&mut self.sensors.proximity.reading) && self.displays_dark() {
            self.seat_used();
        }
    }
}
