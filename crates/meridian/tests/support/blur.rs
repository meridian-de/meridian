//! What is behind a window blurred as its app asks, over
//! ext-background-effect, on the connection of the client it is of.

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::GlobalListContents,
    protocol::{
        wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry, wl_surface::WlSurface,
    },
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};

use super::{handoff::beside, turns::Turns};

/// Blurs what is behind `surface` within x, y, width and height of it,
/// from its next commit on.
pub fn blur_behind(surface: &WlSurface, (x, y, width, height): (i32, i32, i32, i32)) {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Blurring>(surface);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 1..=6, ()).expect("wl_compositor");
    let manager: ExtBackgroundEffectManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("ext_background_effect_manager_v1");
    let region = compositor.create_region(&handle, ());
    region.add(x, y, width, height);
    let effect = manager.get_background_effect(surface, &handle, ());
    effect.set_blur_region(Some(&region));
    surface.commit();
    queue.roundtrip(&mut Blurring).expect("the blur asked for");
}

struct Blurring;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Blurring {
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
        impl Dispatch<$interface, ()> for Blurring {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    WlCompositor,
    WlRegion,
    ExtBackgroundEffectManagerV1,
    ExtBackgroundEffectSurfaceV1,
);
