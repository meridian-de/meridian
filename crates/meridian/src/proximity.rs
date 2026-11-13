//! The proximity sensor iio-sensor-proxy tells of on the system bus, which
//! keeps a phone or a tablet in a pocket or face down from lighting its dark
//! screen with what passes for a double tap there. It is claimed for one
//! reading at each such double tap and let go of at once: held while the
//! screen is dark, it keeps the sensor hub waking, and wakes the machine
//! from sleep each time something comes near or goes.

use std::{cell::RefCell, thread};

use calloop::{LoopHandle, channel};
use gio::prelude::*;
use tracing::{debug, warn};

use crate::{session, state::State};

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

const READING_LONGEST: i32 = 500;

#[derive(Debug, Default)]
pub struct Proximity {
    reader: Option<glib::MainContext>,
    reading: bool,
}

/// Reads the proximity sensor on the system bus at `address`, or the
/// system's own, on a thread of its own whose main loop it returns.
pub fn reader(
    handle: &LoopHandle<'static, State>,
    address: Option<String>,
) -> Option<glib::MainContext> {
    let (sender, told) = channel::channel();
    let inserted = handle.insert_source(told, |event, (), state| match event {
        channel::Event::Msg(near) => state.proximity_read(near),
        channel::Event::Closed => state.proximity_gone(),
    });
    if let Err(error) = inserted {
        warn!("the proximity sensor is not read: {error}");
        return None;
    }
    let context = glib::MainContext::new();
    let serving = context.clone();
    let started = thread::Builder::new()
        .name("proximity".to_owned())
        .spawn(move || serve(&serving, address.as_deref(), sender));
    match started {
        Ok(_) => Some(context),
        Err(error) => {
            warn!("the proximity sensor is not read: {error}");
            None
        }
    }
}

thread_local! {
    static READER: RefCell<Option<Reader>> = const { RefCell::new(None) };
}

struct Reader {
    bus: gio::DBusConnection,
    sender: channel::Sender<Option<bool>>,
}

fn serve(
    context: &glib::MainContext,
    address: Option<&str>,
    sender: channel::Sender<Option<bool>>,
) {
    let served = context.with_thread_default(|| {
        let Some(bus) = session::system_bus(address) else {
            return;
        };
        let main_loop = glib::MainLoop::new(Some(context), false);
        let ended = main_loop.clone();
        bus.connect_closed(move |_, _, _| ended.quit());
        READER.set(Some(Reader { bus, sender }));
        main_loop.run();
        READER.take();
    });
    if let Err(error) = served {
        warn!("the proximity sensor is not read: {error}");
    }
}

fn read(bus: &gio::DBusConnection) -> Option<bool> {
    // iio-sensor-proxy answers the claim of a sensor nobody else holds once
    // it has read, and that of one held already at once, so what it tells
    // then is a reading of now.
    let claimed = call(bus, "ClaimProximity");
    let near = match claimed {
        Ok(()) => bus
            .call_sync(
                Some(SENSORS),
                SENSORS_PATH,
                PROPERTIES,
                "Get",
                Some(&(SENSORS, "ProximityNear").to_variant()),
                Some(glib::VariantTy::new("(v)").expect("the reply's type")),
                gio::DBusCallFlags::NO_AUTO_START,
                READING_LONGEST,
                gio::Cancellable::NONE,
            )
            .inspect_err(|error| warn!("the proximity sensor's reading is not told: {error}"))
            .ok()
            .and_then(|reply| reply.child_value(0).as_variant())
            .and_then(|near| near.get::<bool>()),
        Err(error) => {
            debug!("the proximity sensor did not read: {error}");
            None
        }
    };
    // Let go of even when the claim was not answered in time: iio-sensor-proxy
    // holds the sensor for a claim from the moment it hears it.
    if let Err(error) = call(bus, "ReleaseProximity") {
        debug!("the proximity sensor was not let go of: {error}");
    }
    near
}

fn call(bus: &gio::DBusConnection, method: &str) -> Result<(), glib::Error> {
    bus.call_sync(
        Some(SENSORS),
        SENSORS_PATH,
        SENSORS,
        method,
        None,
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        READING_LONGEST,
        gio::Cancellable::NONE,
    )
    .map(|_| ())
}

impl State {
    pub(crate) fn read_proximity_on(&mut self, reader: glib::MainContext) {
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
        reader.invoke(|| {
            READER.with_borrow(|reader| {
                if let Some(reader) = reader {
                    let _ = reader.sender.send(read(&reader.bus));
                }
            });
        });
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
