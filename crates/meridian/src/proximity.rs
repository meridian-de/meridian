//! The proximity sensor iio-sensor-proxy tells of on the system bus, which
//! keeps a phone or a tablet in a pocket or face down from lighting its dark
//! screen with what passes for a double tap there. It is claimed for one
//! reading at each such double tap and let go of at once: held while the
//! screen is dark, it keeps the sensor hub waking, and wakes the machine
//! from sleep each time something comes near or goes.

use std::{future::Future, pin::pin, sync::mpsc, thread, time::Duration};

use calloop::{LoopHandle, channel};
use futures_util::future::{Either, select};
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

const READING_LONGEST: Duration = Duration::from_millis(500);

#[derive(Debug, Default)]
pub struct Proximity {
    reader: Option<mpsc::Sender<()>>,
    reading: bool,
}

/// Reads the proximity sensor on the system bus at `address`, or the
/// system's own, on a thread of its own, which the sender it returns asks
/// for a reading.
pub fn reader(
    handle: &LoopHandle<'static, State>,
    address: Option<String>,
) -> Option<mpsc::Sender<()>> {
    let (sender, told) = channel::channel();
    let inserted = handle.insert_source(told, |event, (), state| match event {
        channel::Event::Msg(near) => state.proximity_read(near),
        channel::Event::Closed => state.proximity_gone(),
    });
    if let Err(error) = inserted {
        warn!("the proximity sensor is not read: {error}");
        return None;
    }
    let (asking, asked) = mpsc::channel();
    let started = thread::Builder::new()
        .name("proximity".to_owned())
        .spawn(move || serve(address.as_deref(), &asked, &sender));
    match started {
        Ok(_) => Some(asking),
        Err(error) => {
            warn!("the proximity sensor is not read: {error}");
            None
        }
    }
}

fn serve(
    address: Option<&str>,
    asked: &mpsc::Receiver<()>,
    sender: &channel::Sender<Option<bool>>,
) {
    let Some(bus) = session::system_bus(address) else {
        return;
    };
    let bus = bus.into_inner();
    let proxies = async_io::block_on(async {
        Ok::<_, zbus::Error>((
            sensors(&bus, SENSORS).await?,
            sensors(&bus, PROPERTIES).await?,
        ))
    });
    let (sensors, properties) = match proxies {
        Ok(proxies) => proxies,
        Err(error) => {
            warn!("the proximity sensor is not read: {error}");
            return;
        }
    };
    // Once the bus is gone, the reading asked for is never told.
    for () in asked {
        let Ok(near) = async_io::block_on(read(&sensors, &properties)) else {
            return;
        };
        if sender.send(near).is_err() {
            return;
        }
    }
}

async fn sensors(bus: &Connection, interface: &'static str) -> zbus::Result<Proxy<'static>> {
    Builder::new(bus)
        .destination(SENSORS)?
        .path(SENSORS_PATH)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

async fn read(sensors: &Proxy<'_>, properties: &Proxy<'_>) -> zbus::Result<Option<bool>> {
    // iio-sensor-proxy answers the claim of a sensor nobody else holds once
    // it has read, and that of one held already at once, so what it tells
    // then is a reading of now.
    let claimed = in_time(call(sensors, "ClaimProximity")).await;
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
    if let Err(error) = in_time(call(sensors, "ReleaseProximity")).await {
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
    pub(crate) fn read_proximity_on(&mut self, reader: mpsc::Sender<()>) {
        self.proximity.reader = Some(reader);
    }

    pub(crate) fn wake_unless_near(&mut self) {
        let Some(reader) = self
            .proximity
            .reader
            .as_ref()
            .filter(|_| self.displays_dark())
        else {
            self.seat_used();
            return;
        };
        if std::mem::replace(&mut self.proximity.reading, true) {
            return;
        }
        let _ = reader.send(());
    }

    fn proximity_read(&mut self, near: Option<bool>) {
        debug!("something is near the screen: {near:?}");
        self.proximity.reading = false;
        if near != Some(true) && self.displays_dark() {
            self.seat_used();
        }
    }

    fn proximity_gone(&mut self) {
        self.proximity.reader = None;
        if std::mem::take(&mut self.proximity.reading) && self.displays_dark() {
            self.seat_used();
        }
    }
}
