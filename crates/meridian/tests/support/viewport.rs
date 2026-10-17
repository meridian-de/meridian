//! A window's own surface cropped and scaled over viewporter, on the
//! connection of the client it is of.

use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle,
    backend::{WaylandError, protocol::ProtocolError},
    globals::GlobalListContents,
    protocol::{wl_compositor::WlCompositor, wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use super::{handoff::beside, turns::Turns};

/// A surface's viewport.
pub struct Viewed {
    surface: WlSurface,
    viewport: WpViewport,
    queue: EventQueue<Viewing>,
}

fn ended(queue: &mut EventQueue<Viewing>) -> Option<ProtocolError> {
    match queue.roundtrip(&mut Viewing) {
        Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
        _ => None,
    }
}

/// Shows the part `src` (x, y, width, height) of `surface`'s buffer, at
/// `dst` when given, from its next commit on, which this makes: the error
/// that ends its client for it, if any.
pub fn crop(
    surface: &WlSurface,
    src: (f64, f64, f64, f64),
    dst: Option<(i32, i32)>,
) -> Result<Viewed, ProtocolError> {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Viewing>(surface);
    let handle = queue.handle();
    let viewporter: WpViewporter = globals.bind(&handle, 1..=1, ()).expect("wp_viewporter");
    let viewport = viewporter.get_viewport(surface, &handle, ());
    let (x, y, width, height) = src;
    viewport.set_source(x, y, width, height);
    if let Some((width, height)) = dst {
        viewport.set_destination(width, height);
    }
    surface.commit();
    match ended(&mut queue) {
        Some(error) => Err(error),
        None => Ok(Viewed {
            surface: surface.clone(),
            viewport,
            queue,
        }),
    }
}

impl Viewed {
    /// Destroys the viewport, and commits the surface.
    pub fn destroy(mut self) {
        let _turn = Turns::of(&self.surface).hold();
        self.viewport.destroy();
        self.surface.commit();
        self.queue
            .roundtrip(&mut Viewing)
            .expect("the viewport destroyed");
    }

    /// Gives the surface a second viewport: the error that ends the client
    /// for it, if any.
    pub fn again(&mut self) -> Option<ProtocolError> {
        let _turn = Turns::of(&self.surface).hold();
        let handle = self.queue.handle();
        let (globals, _) = beside::<Viewing>(&self.surface);
        let viewporter: WpViewporter = globals.bind(&handle, 1..=1, ()).expect("wp_viewporter");
        viewporter.get_viewport(&self.surface, &handle, ());
        ended(&mut self.queue)
    }
}

/// On the connection of `beside_of`, makes a surface of its own and a
/// viewport for it, destroys the surface, sets the destination again if
/// `set_after`, and destroys the viewport: the error that ends the client
/// for it, if any.
pub fn outlive_surface(beside_of: &WlSurface, set_after: bool) -> Option<ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Viewing>(beside_of);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let viewporter: WpViewporter = globals.bind(&handle, 1..=1, ()).expect("wp_viewporter");
    let surface = compositor.create_surface(&handle, ());
    let viewport = viewporter.get_viewport(&surface, &handle, ());
    viewport.set_destination(20, 20);
    surface.destroy();
    if set_after {
        viewport.set_destination(30, 30);
    }
    viewport.destroy();
    ended(&mut queue)
}

struct Viewing;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Viewing {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! ignore_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Viewing {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(WpViewporter, WpViewport, WlCompositor, WlSurface);
