//! What a window's own surface says it shows, told over content-type on the
//! connection of the client it is of.

use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle,
    backend::{WaylandError, protocol::ProtocolError},
    globals::GlobalListContents,
    protocol::{wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::wp::content_type::v1::client::{
    wp_content_type_manager_v1::WpContentTypeManagerV1,
    wp_content_type_v1::{Type, WpContentTypeV1},
};

use super::{handoff::beside, turns::Turns};

/// A surface's content type object.
pub struct Marked {
    surface: WlSurface,
    object: WpContentTypeV1,
    queue: EventQueue<Marking>,
}

/// Gives `surface` a content type object saying it shows `content`, from
/// its next commit on, which this makes.
pub fn mark(surface: &WlSurface, content: Type) -> Marked {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Marking>(surface);
    let handle = queue.handle();
    let manager: WpContentTypeManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_content_type_manager_v1");
    let object = manager.get_surface_content_type(surface, &handle, ());
    object.set_content_type(content);
    surface.commit();
    queue.roundtrip(&mut Marking).expect("the content set");
    Marked {
        surface: surface.clone(),
        object,
        queue,
    }
}

impl Marked {
    /// Gives the surface a second content type object, and hears the error
    /// that ends the client for it, if any.
    pub fn again(&mut self) -> Option<ProtocolError> {
        let _turn = Turns::of(&self.surface).hold();
        let (globals, mut queue) = beside::<Marking>(&self.surface);
        let handle = queue.handle();
        let manager: WpContentTypeManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("wp_content_type_manager_v1");
        manager.get_surface_content_type(&self.surface, &handle, ());
        match queue.roundtrip(&mut Marking) {
            Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
            _ => None,
        }
    }

    /// Destroys the object, and commits the surface.
    pub fn destroy(mut self) {
        let _turn = Turns::of(&self.surface).hold();
        self.object.destroy();
        self.surface.commit();
        self.queue
            .roundtrip(&mut Marking)
            .expect("the object destroyed");
    }
}

struct Marking;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Marking {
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
        impl Dispatch<$interface, ()> for Marking {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(WpContentTypeManagerV1, WpContentTypeV1);
