//! The client's screen brightness as the stream display's, on the PC's session
//! bus for its brightness controls to show and set, from when the client tells
//! it until the stream ends.

use std::{cell::RefCell, io, os::fd::OwnedFd, sync::mpsc::Sender, thread};

use gio::prelude::*;

const NAME: &str = "org.meridian.StreamDisplay";
const PATH: &str = "/org/meridian/StreamDisplay";
const INTERFACE: &str = "org.meridian.StreamDisplay";
const INTROSPECTION: &str = r#"<node><interface name="org.meridian.StreamDisplay">
  <method name="SetBrightness"><arg name="brightness" type="d" direction="in"/></method>
  <property name="Display" type="s" access="read"/>
  <property name="Brightness" type="d" access="read"/>
</interface></node>"#;

/// The stream display's brightness, on the bus while kept.
pub struct DisplayBrightness {
    context: glib::MainContext,
    thread: Option<thread::JoinHandle<()>>,
}

impl DisplayBrightness {
    /// Puts `display` on the bus at the client's `level`. What the PC sets it
    /// to goes to `set`, waking `wake`.
    ///
    /// # Errors
    /// When the thread cannot be started.
    pub fn start(display: String, level: f32, set: Sender<f32>, wake: OwnedFd) -> io::Result<Self> {
        let context = glib::MainContext::new();
        let running = context.clone();
        let thread = thread::Builder::new()
            .name("brightness".to_owned())
            .spawn(move || {
                let shown =
                    running.with_thread_default(|| show(&running, display, level, set, wake));
                match shown {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::warn!("the client's brightness is not the PC's to set: {error}");
                    }
                    Err(error) => {
                        tracing::warn!("the client's brightness cannot be shown: {error}");
                    }
                }
            })?;
        Ok(Self {
            context,
            thread: Some(thread),
        })
    }

    /// The client's brightness was set there.
    pub fn tell(&self, level: f32) {
        self.context.invoke(move || {
            with_shown(|shown| shown.told(level));
        });
    }
}

impl Drop for DisplayBrightness {
    fn drop(&mut self) {
        self.context
            .invoke(|| with_shown(|shown| shown.main_loop.quit()));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Shown {
    bus: gio::DBusConnection,
    display: String,
    level: f32,
    set: Sender<f32>,
    wake: OwnedFd,
    main_loop: glib::MainLoop,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
}

fn with_shown(act: impl FnOnce(&mut Shown)) {
    SHOWN.with_borrow_mut(|shown| {
        if let Some(shown) = shown {
            act(shown);
        }
    });
}

fn show(
    context: &glib::MainContext,
    display: String,
    level: f32,
    set: Sender<f32>,
    wake: OwnedFd,
) -> Result<(), glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let node = gio::DBusNodeInfo::for_xml(INTROSPECTION)?;
    let interface = node
        .lookup_interface(INTERFACE)
        .expect("the interface is in the introspection");
    let main_loop = glib::MainLoop::new(Some(context), false);
    SHOWN.set(Some(Shown {
        bus: bus.clone(),
        display,
        level,
        set,
        wake,
        main_loop: main_loop.clone(),
    }));
    let registration = bus
        .register_object(PATH, &interface)
        .method_call(|_, _, _, _, method, parameters, invocation| {
            let level = parameters.get::<(f64,)>().map(|(level,)| level);
            match (method, level) {
                ("SetBrightness", Some(level)) => {
                    #[expect(clippy::cast_possible_truncation, reason = "a brightness")]
                    with_shown(|shown| shown.set_by_pc(level.clamp(0.0, 1.0) as f32));
                    invocation.return_value(None);
                }
                _ => invocation.return_dbus_error(
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    &format!("no {method} with {parameters}"),
                ),
            }
        })
        .property(|_, _, _, _, property| {
            SHOWN.with_borrow(|shown| match (shown, property) {
                (Some(shown), "Display") => shown.display.to_variant(),
                (Some(shown), _) => f64::from(shown.level).to_variant(),
                (None, _) => 0.0.to_variant(),
            })
        })
        .build();
    let registration = match registration {
        Ok(registration) => registration,
        Err(error) => {
            SHOWN.take();
            return Err(error);
        }
    };
    // Owned once the object is there, for whoever sees the name to read it.
    let owner = gio::bus_own_name_on_connection(
        &bus,
        NAME,
        gio::BusNameOwnerFlags::DO_NOT_QUEUE,
        |_, _| {},
        |_, name| tracing::warn!("{name} is taken: the PC cannot set the client's brightness"),
    );
    main_loop.run();
    gio::bus_unown_name(owner);
    let _ = bus.unregister_object(registration);
    SHOWN.take();
    Ok(())
}

impl Shown {
    fn set_by_pc(&mut self, level: f32) {
        self.announce(level);
        if self.set.send(level).is_ok() {
            let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
        }
    }

    fn told(&mut self, level: f32) {
        self.announce(level);
    }

    fn announce(&mut self, level: f32) {
        self.level = level;
        let changed = glib::VariantDict::new(None);
        changed.insert_value("Brightness", &f64::from(level).to_variant());
        let _ = self.bus.emit_signal(
            None,
            PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            Some(&glib::Variant::tuple_from_iter([
                INTERFACE.to_variant(),
                changed.end(),
                Vec::<String>::new().to_variant(),
            ])),
        );
    }
}
