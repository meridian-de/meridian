//! A window's own surface made see-through over alpha-modifier, on the
//! connection of the client it is of, as players fade their controls.

use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle,
    backend::{WaylandError, protocol::ProtocolError},
    globals::GlobalListContents,
    protocol::{wl_compositor::WlCompositor, wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::wp::alpha_modifier::v1::client::{
    wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1, wp_alpha_modifier_v1::WpAlphaModifierV1,
};

use super::{handoff::beside, turns::Turns};

/// A surface's alpha modifier.
pub struct Faded {
    surface: WlSurface,
    modifier: WpAlphaModifierSurfaceV1,
    queue: EventQueue<Fading>,
}

/// Draws `surface` at `opacity`, from 0 to 1, from its next commit on,
/// which this makes.
pub fn fade(surface: &WlSurface, opacity: f64) -> Faded {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Fading>(surface);
    let handle = queue.handle();
    let modifier: WpAlphaModifierV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_alpha_modifier_v1");
    let faded = modifier.get_surface(surface, &handle, ());
    faded.set_multiplier((opacity * f64::from(u32::MAX)).round() as u32);
    surface.commit();
    queue.roundtrip(&mut Fading).expect("the surface faded");
    Faded {
        surface: surface.clone(),
        modifier: faded,
        queue,
    }
}

impl Faded {
    /// Gives the surface a second modifier, and hears the error that ends
    /// the client for it, if any.
    pub fn again(&mut self) -> Option<ProtocolError> {
        let _turn = Turns::of(&self.surface).hold();
        let (globals, mut queue) = beside::<Fading>(&self.surface);
        let handle = queue.handle();
        let modifier: WpAlphaModifierV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("wp_alpha_modifier_v1");
        modifier.get_surface(&self.surface, &handle, ());
        match queue.roundtrip(&mut Fading) {
            Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
            _ => None,
        }
    }

    /// Destroys the modifier, and commits the surface.
    pub fn destroy(mut self) {
        let _turn = Turns::of(&self.surface).hold();
        self.modifier.destroy();
        self.surface.commit();
        self.queue
            .roundtrip(&mut Fading)
            .expect("the modifier destroyed");
    }
}

/// On the connection of `beside_of`, makes a surface of its own and a
/// modifier for it, destroys the surface, sets the multiplier again if
/// `set_after`, and destroys the modifier: the error that ends the client
/// for it, if any.
pub fn outlive_surface(beside_of: &WlSurface, set_after: bool) -> Option<ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Fading>(beside_of);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let modifier: WpAlphaModifierV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_alpha_modifier_v1");
    let surface = compositor.create_surface(&handle, ());
    let faded = modifier.get_surface(&surface, &handle, ());
    faded.set_multiplier(u32::MAX / 2);
    surface.destroy();
    if set_after {
        faded.set_multiplier(u32::MAX / 4);
    }
    faded.destroy();
    match queue.roundtrip(&mut Fading) {
        Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
        _ => None,
    }
}

struct Fading;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Fading {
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
        impl Dispatch<$interface, ()> for Fading {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    WpAlphaModifierV1,
    WpAlphaModifierSurfaceV1,
    WlCompositor,
    WlSurface
);
