//! org.meridian.Sharing: whether an app controls input through a remote
//! desktop session, for the panel, which can also end every session from
//! here.

use std::{collections::HashMap, rc::Rc};

use zbus::zvariant::Value;

use crate::{
    portal::{self, Bus, Refusal, Registration, Return},
    session::Sessions,
};

pub const PATH: &str = "/org/meridian/Sharing";
const NAME: &str = "org.meridian.Sharing";
const INTERFACE: &str = r#"<node>
  <interface name="org.meridian.Sharing">
    <method name="Stop"/>
    <property name="Controlled" type="b" access="read"/>
  </interface>
</node>"#;

pub struct Sharing {
    _registration: Registration,
}

impl Sharing {
    pub fn export(bus: &Bus, sessions: &Rc<Sessions>) -> Result<Self, Refusal> {
        let (stopping, reading) = (Rc::downgrade(sessions), Rc::downgrade(sessions));
        let registration = bus.register(
            PATH,
            (NAME, INTERFACE),
            move |name| {
                (name == "Controlled").then(|| {
                    portal::owned(
                        reading
                            .upgrade()
                            .is_some_and(|sessions| sessions.controlled()),
                    )
                })
            },
            move |call| {
                call.reply(Ok(Return::empty()));
                if let Some(sessions) = stopping.upgrade() {
                    sessions.close_all();
                }
            },
        )?;
        Ok(Self {
            _registration: registration,
        })
    }
}

/// Tells the panel whether an app controls input now.
pub fn announce(bus: &Bus, controlled: bool) {
    let changed = HashMap::from([("Controlled", Value::from(controlled))]);
    bus.emit(
        PATH,
        meridian_loop::bus::PROPERTIES,
        "PropertiesChanged",
        &(NAME, changed, Vec::<&str>::new()),
    );
}
