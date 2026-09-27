//! The dialog's card as a pane of glass while glass is on in Settings, as
//! the shell's cards are: meridian blurs what is behind it. Its shape goes
//! to the compositor each time the window is laid out.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use gdk_wayland::prelude::*;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry::WlRegistry,
};

use crate::LOG_DOMAIN;

use self::protocol::{
    meridian_glass_manager_v1::MeridianGlassManagerV1,
    meridian_glass_v1::{Contrast, MeridianGlassV1},
};

const FROST: u32 = 4;

#[allow(clippy::all, clippy::pedantic, non_upper_case_globals)]
mod protocol {
    use wayland_client::{self, protocol::*};

    pub mod __interfaces {
        use wayland_client::{backend as wayland_backend, protocol::__interfaces::*};
        wayland_scanner::generate_interfaces!("../../protocols/meridian-glass-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-glass-v1.xml");
}

struct State;

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore MeridianGlassManagerV1);
delegate_noop!(State: ignore MeridianGlassV1);

thread_local! {
    static GLASS: Option<Rc<Glass>> = Glass::new();
}

/// The glass on GTK's connection, made the first time it is wanted.
pub fn shared() -> Option<Rc<Glass>> {
    GLASS.with(Clone::clone)
}

pub struct Glass {
    connection: Connection,
    queue: RefCell<EventQueue<State>>,
    manager: MeridianGlassManagerV1,
    appearance: Option<gio::Settings>,
}

impl Glass {
    fn new() -> Option<Rc<Self>> {
        let display = gtk::gdk::Display::default()?;
        let display = display.downcast_ref::<gdk_wayland::WaylandDisplay>()?;
        let backend = display.wl_display()?.backend().upgrade()?;
        let connection = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<State>(&connection)
            .inspect_err(|error| {
                glib::g_warning!(LOG_DOMAIN, "cannot list the compositor's globals: {error}");
            })
            .ok()?;
        let manager = globals.bind(&queue.handle(), 1..=1, ()).ok()?;
        let appearance = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup("org.meridian.appearance", true))
            .filter(|schema| schema.has_key("glass"))
            .map(|_| gio::Settings::new("org.meridian.appearance"));
        Some(Rc::new(Self {
            connection,
            queue: RefCell::new(queue),
            manager,
            appearance,
        }))
    }

    fn on(&self) -> bool {
        self.appearance
            .as_ref()
            .is_none_or(|settings| settings.boolean("glass"))
    }

    /// Makes `card`, in `window`, glass with corners of `radius`, while
    /// glass is on.
    pub fn glaze(self: &Rc<Self>, window: &gtk::Window, card: &gtk::Widget, radius: i32) {
        if !self.on() {
            return;
        }
        card.add_css_class("glass");
        if !adw::StyleManager::default().is_dark() {
            card.add_css_class("light");
        }
        let sent: Rc<RefCell<Option<MeridianGlassV1>>> = Rc::default();
        let (glass, pane, shaped) = (Rc::clone(self), Rc::clone(&sent), card.downgrade());
        window.connect_realize(move |window| {
            let Some(surface) = window.surface() else {
                return;
            };
            let Some(wl_surface) = surface
                .downcast_ref::<gdk_wayland::WaylandSurface>()
                .and_then(gdk_wayland::WaylandSurface::wl_surface)
            else {
                return;
            };
            let handle = glass.queue.borrow().handle();
            let made = glass.manager.get_glass(&wl_surface, &handle, ());
            made.set_frost(FROST);
            made.set_contrast(if adw::StyleManager::default().is_dark() {
                Contrast::Dark
            } else {
                Contrast::Light
            });
            pane.replace(Some(made));
            let (glass, pane, shaped, window) = (
                Rc::clone(&glass),
                Rc::clone(&pane),
                shaped.clone(),
                window.downgrade(),
            );
            surface.connect_layout(move |_, _, _| {
                if let (Some(window), Some(card), Some(made)) =
                    (window.upgrade(), shaped.upgrade(), pane.borrow().as_ref())
                {
                    glass.shape(made, &window, &card, radius);
                }
            });
        });
        window.connect_unrealize(move |_| {
            if let Some(made) = sent.take() {
                made.destroy();
            }
        });
    }

    fn shape(&self, made: &MeridianGlassV1, window: &gtk::Window, card: &gtk::Widget, radius: i32) {
        let Some(bounds) = card.compute_bounds(window) else {
            return;
        };
        let (x, y) = window.surface_transform();
        made.clear();
        made.add(
            (f64::from(bounds.x()) + x).round() as i32,
            (f64::from(bounds.y()) + y).round() as i32,
            f64::from(bounds.width()).round() as i32,
            f64::from(bounds.height()).round() as i32,
            radius,
            1.0,
        );
        window.queue_draw();
        let _ = self.queue.borrow_mut().dispatch_pending(&mut State);
        if let Err(error) = self.connection.flush() {
            glib::g_warning!(LOG_DOMAIN, "cannot reach the compositor: {error}");
        }
    }
}
