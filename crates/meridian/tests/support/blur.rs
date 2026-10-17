//! What is behind a window blurred as its app asks, over
//! ext-background-effect, on the connection of the client it is of.

use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle,
    backend::{WaylandError, protocol::ProtocolError},
    globals::{GlobalList, GlobalListContents},
    protocol::{
        wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry, wl_surface::WlSurface,
    },
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};

use super::{
    glass::{
        meridian_glass_manager_v1::MeridianGlassManagerV1, meridian_glass_v1::MeridianGlassV1,
    },
    handoff::beside,
    turns::Turns,
};

/// A surface's background effect.
pub struct Blurred {
    surface: WlSurface,
    effect: ExtBackgroundEffectSurfaceV1,
    globals: GlobalList,
    queue: EventQueue<Blurring>,
    glass: Vec<MeridianGlassV1>,
}

fn ended(queue: &mut EventQueue<Blurring>) -> Option<ProtocolError> {
    match queue.roundtrip(&mut Blurring) {
        Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
        _ => None,
    }
}

fn manager(globals: &GlobalList, handle: &QueueHandle<Blurring>) -> ExtBackgroundEffectManagerV1 {
    globals
        .bind(handle, 1..=1, ())
        .expect("ext_background_effect_manager_v1")
}

/// Blurs what is behind `surface` within x, y, width and height of it,
/// from its next commit on.
pub fn blur_behind(surface: &WlSurface, (x, y, width, height): (i32, i32, i32, i32)) -> Blurred {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Blurring>(surface);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 1..=6, ()).expect("wl_compositor");
    let region = compositor.create_region(&handle, ());
    region.add(x, y, width, height);
    let effect = manager(&globals, &handle).get_background_effect(surface, &handle, ());
    effect.set_blur_region(Some(&region));
    surface.commit();
    queue.roundtrip(&mut Blurring).expect("the blur asked for");
    Blurred {
        surface: surface.clone(),
        effect,
        globals,
        queue,
        glass: Vec::new(),
    }
}

impl Blurred {
    /// Gives the surface a second background effect: the error that ends
    /// the client for it, if any.
    pub fn again(&mut self) -> Option<ProtocolError> {
        let _turn = Turns::of(&self.surface).hold();
        let handle = self.queue.handle();
        manager(&self.globals, &handle).get_background_effect(&self.surface, &handle, ());
        ended(&mut self.queue)
    }

    /// Gives the surface glass too: the error that ends the client for it,
    /// if any.
    pub fn add_glass(&mut self) -> Option<ProtocolError> {
        let _turn = Turns::of(&self.surface).hold();
        let handle = self.queue.handle();
        let glass: MeridianGlassManagerV1 = self
            .globals
            .bind(&handle, 1..=2, ())
            .expect("meridian_glass_manager_v1");
        self.glass.push(glass.get_glass(&self.surface, &handle, ()));
        ended(&mut self.queue)
    }

    /// Destroys the glass given, and commits the surface.
    pub fn drop_glass(&mut self) {
        let _turn = Turns::of(&self.surface).hold();
        for glass in self.glass.drain(..) {
            glass.destroy();
        }
        self.surface.commit();
        self.queue
            .roundtrip(&mut Blurring)
            .expect("the glass destroyed");
    }

    /// Destroys the effect, and commits the surface.
    pub fn destroy(mut self) {
        let _turn = Turns::of(&self.surface).hold();
        self.effect.destroy();
        self.surface.commit();
        self.queue
            .roundtrip(&mut Blurring)
            .expect("the effect destroyed");
    }
}

/// On the connection of `beside_of`, makes a surface of its own and a
/// background effect for it, destroys the surface, sets the region again if
/// `set_after`, and destroys the effect: the error that ends the client for
/// it, if any.
pub fn outlive_surface(beside_of: &WlSurface, set_after: bool) -> Option<ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Blurring>(beside_of);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 1..=6, ()).expect("wl_compositor");
    let surface = compositor.create_surface(&handle, ());
    let effect = manager(&globals, &handle).get_background_effect(&surface, &handle, ());
    effect.set_blur_region(None);
    surface.destroy();
    if set_after {
        effect.set_blur_region(None);
    }
    effect.destroy();
    ended(&mut queue)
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
    WlSurface,
    ExtBackgroundEffectManagerV1,
    ExtBackgroundEffectSurfaceV1,
    MeridianGlassManagerV1,
    MeridianGlassV1,
);
