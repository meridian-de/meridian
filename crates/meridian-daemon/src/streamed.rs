//! The display a stream shows, lit by the screen of the device streaming: its
//! brightness is that screen's, told and set by the stream's server while it
//! is on the bus as `org.meridian.StreamDisplay`.

use std::{
    cell::RefCell,
    collections::HashMap,
    pin::pin,
    rc::{Rc, Weak},
};

use futures_util::{StreamExt, stream};
use zbus::{
    Connection, fdo::DBusProxy, names::BusName, proxy::CacheProperties, zvariant::OwnedValue,
};

use meridian_loop::Task;

const NAME: &str = "org.meridian.StreamDisplay";
const PATH: &str = "/org/meridian/StreamDisplay";
const INTERFACE: &str = "org.meridian.StreamDisplay";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

pub struct Streamed {
    connection: Connection,
    following: RefCell<Option<Task>>,
    shown: RefCell<Option<(String, f64)>>,
    changed: Box<dyn Fn()>,
}

enum Event {
    Told(HashMap<String, OwnedValue>),
    There(bool),
}

impl Streamed {
    /// Follows the display a stream shows, `changed` called as it comes, goes
    /// or its level moves.
    pub fn follow(connection: &Connection, changed: impl Fn() + 'static) -> Rc<Self> {
        let streamed = Rc::new(Self {
            connection: connection.clone(),
            following: RefCell::default(),
            shown: RefCell::default(),
            changed: Box::new(changed),
        });
        let following = Task::start(follow(connection.clone(), Rc::downgrade(&streamed)));
        streamed.following.replace(Some(following));
        streamed
    }

    /// The display shown and its level.
    pub fn shown(&self) -> Option<(String, f64)> {
        self.shown.borrow().clone()
    }

    /// Sets the display named `name`, if it is the one shown; whether it was.
    pub fn set(&self, name: &str, level: f64) -> bool {
        {
            let mut shown = self.shown.borrow_mut();
            match shown.as_mut() {
                Some((shown, kept)) if shown == name => *kept = level,
                _ => return false,
            }
        }
        let connection = self.connection.clone();
        meridian_loop::spawn(async move {
            let set = connection
                .call_method(
                    Some(NAME),
                    PATH,
                    Some(INTERFACE),
                    "SetBrightness",
                    &(level,),
                )
                .await;
            if let Err(error) = set {
                tracing::warn!("the streamed display's brightness was not set: {error}");
            }
        });
        true
    }

    fn told(&self, changed: &HashMap<String, OwnedValue>) {
        let moved = {
            let mut shown = self.shown.borrow_mut();
            let Some((name, level)) = shown.as_mut() else {
                return;
            };
            let mut moved = false;
            if let Some(told) = display(changed) {
                moved |= *name != told;
                *name = told;
            }
            if let Some(told) = brightness(changed) {
                moved |= (*level - told).abs() > f64::EPSILON;
                *level = told;
            }
            moved
        };
        if moved {
            (self.changed)();
        }
    }

    fn gone(&self) {
        if self.shown.take().is_some() {
            (self.changed)();
        }
    }
}

fn display(properties: &HashMap<String, OwnedValue>) -> Option<String> {
    String::try_from(properties.get("Display")?.try_clone().ok()?).ok()
}

fn brightness(properties: &HashMap<String, OwnedValue>) -> Option<f64> {
    f64::try_from(properties.get("Brightness")?).ok()
}

async fn follow(connection: Connection, streamed: Weak<Streamed>) {
    if let Err(error) = hear(&connection, &streamed).await {
        tracing::warn!("streamed displays are not followed: {error}");
    }
}

async fn hear(connection: &Connection, streamed: &Weak<Streamed>) -> zbus::Result<()> {
    let told = meridian_loop::bus::signals(
        connection,
        (Some(NAME), PATH, PROPERTIES),
        Some("PropertiesChanged"),
    )
    .await?
    .filter_map(|message| async move {
        let (interface, changed, _) = message
            .body()
            .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
            .ok()?;
        (interface == INTERFACE).then_some(Event::Told(changed))
    });
    let bus = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let owners = bus
        .receive_name_owner_changed_with_args(&[(0, NAME)])
        .await?
        .filter_map(|change| async move {
            let args = change.args().ok()?;
            Some(Event::There(args.new_owner().is_some()))
        });
    let mut heard = pin!(stream::select(told, owners));
    if bus.name_has_owner(BusName::try_from(NAME)?).await? {
        read(connection, streamed).await;
    }
    while let Some(heard) = heard.next().await {
        let Some(streamed) = streamed.upgrade() else {
            break;
        };
        match heard {
            Event::Told(changed) => streamed.told(&changed),
            Event::There(true) => read(connection, &Rc::downgrade(&streamed)).await,
            Event::There(false) => streamed.gone(),
        }
    }
    Ok(())
}

async fn read(connection: &Connection, streamed: &Weak<Streamed>) {
    let all = connection
        .call_method(Some(NAME), PATH, Some(PROPERTIES), "GetAll", &(INTERFACE,))
        .await
        .and_then(|reply| reply.body().deserialize::<HashMap<String, OwnedValue>>());
    let all = match all {
        Ok(all) => all,
        Err(error) => {
            tracing::warn!("the streamed display cannot be read: {error}");
            return;
        }
    };
    let Some(streamed) = streamed.upgrade() else {
        return;
    };
    if let (Some(name), Some(level)) = (display(&all), brightness(&all)) {
        streamed.shown.replace(Some((name, level)));
        (streamed.changed)();
    }
}
