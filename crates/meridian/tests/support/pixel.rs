//! A subsurface of a single pixel stretched over viewporter, on the
//! connection of the client a window is of.

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::GlobalListContents,
    protocol::{
        wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_registry,
        wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::{
    single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1,
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

use super::{handoff::beside, turns::Turns};

/// A subsurface showing one color, kept while held.
pub struct Painted {
    _surface: WlSurface,
    _subsurface: WlSubsurface,
    _queue: EventQueue<Painting>,
}

/// On the connection of `parent`, a subsurface of it at its corner showing
/// `rgba`, premultiplied, at `size`, and `parent` committed with it.
pub fn subsurface(parent: &WlSurface, rgba: [u8; 4], (width, height): (i32, i32)) -> Painted {
    let _turn = Turns::of(parent).hold();
    let (globals, mut queue) = beside::<Painting>(parent);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let subcompositor: WlSubcompositor =
        globals.bind(&handle, 1..=1, ()).expect("wl_subcompositor");
    let pixels: WpSinglePixelBufferManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_single_pixel_buffer_manager_v1");
    let viewporter: WpViewporter = globals.bind(&handle, 1..=1, ()).expect("wp_viewporter");
    let surface = compositor.create_surface(&handle, ());
    let subsurface = subcompositor.get_subsurface(&surface, parent, &handle, ());
    let channel = |value: u8| u32::from(value) * (u32::MAX / 0xFF);
    let [r, g, b, a] = rgba.map(channel);
    let buffer = pixels.create_u32_rgba_buffer(r, g, b, a, &handle, ());
    viewporter
        .get_viewport(&surface, &handle, ())
        .set_destination(width, height);
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, 1, 1);
    surface.commit();
    parent.commit();
    queue
        .roundtrip(&mut Painting)
        .expect("the subsurface committed");
    Painted {
        _surface: surface,
        _subsurface: subsurface,
        _queue: queue,
    }
}

struct Painting;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Painting {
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
        impl Dispatch<$interface, ()> for Painting {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    WlBuffer,
    WlCompositor,
    WlSubcompositor,
    WlSubsurface,
    WlSurface,
    WpSinglePixelBufferManagerV1,
    WpViewport,
    WpViewporter,
);
