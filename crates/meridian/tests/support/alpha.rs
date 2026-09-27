//! A window's own surface made see-through over alpha-modifier, on the
//! connection of the client it is of, as players fade their controls.

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::GlobalListContents,
    protocol::{wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::wp::alpha_modifier::v1::client::{
    wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1, wp_alpha_modifier_v1::WpAlphaModifierV1,
};

use super::{handoff::beside, turns::Turns};

/// Draws `surface` at `opacity`, from 0 to 1, from its next commit on.
pub fn fade(surface: &WlSurface, opacity: f64) {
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

ignore_events!(WpAlphaModifierV1, WpAlphaModifierSurfaceV1);
