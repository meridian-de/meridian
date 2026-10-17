//! The scale a window's own surface is told over wp-fractional-scale, asked
//! for on the connection of the client it is of.

use wayland_client::{
    Connection, Dispatch, DispatchError, Proxy, QueueHandle,
    backend::{WaylandError, protocol::ProtocolError},
    globals::GlobalListContents,
    protocol::{wl_compositor::WlCompositor, wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};

use super::{handoff::beside, turns::Turns};

/// Gives `surface` a fractional scale object and destroys it again: the
/// scale it was told meanwhile in 120ths, if any, or the error that ended
/// the client for it.
pub fn ask(surface: &WlSurface) -> Result<Option<u32>, ProtocolError> {
    ask_on(surface, None)
}

/// The same for a surface of its own made on the connection of
/// `beside_of`, which shows nowhere.
pub fn ask_for_a_new_surface(beside_of: &WlSurface) -> Result<Option<u32>, ProtocolError> {
    ask_on(beside_of, Some(()))
}

fn ask_on(beside_of: &WlSurface, new: Option<()>) -> Result<Option<u32>, ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Asking>(beside_of);
    let handle = queue.handle();
    let surface = match new {
        Some(()) => {
            let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
            &compositor.create_surface(&handle, ())
        }
        None => beside_of,
    };
    let manager: WpFractionalScaleManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_fractional_scale_manager_v1");
    let object = manager.get_fractional_scale(surface, &handle, ());
    let mut asking = Asking(None);
    let asked = queue.roundtrip(&mut asking);
    object.destroy();
    match asked {
        Err(DispatchError::Backend(WaylandError::Protocol(error))) => Err(error),
        _ => Ok(asking.0),
    }
}

struct Asking(Option<u32>);

impl Dispatch<WpFractionalScaleV1, ()> for Asking {
    fn event(
        asking: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            asking.0 = Some(scale);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Asking {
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
        impl Dispatch<$interface, ()> for Asking {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(WpFractionalScaleManagerV1, WlCompositor, WlSurface);
