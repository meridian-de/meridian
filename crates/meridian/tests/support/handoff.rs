//! What clients hand each other through the compositor: activation tokens,
//! and windows exported for another app's dialogs to belong to. Each is
//! asked for over the connection of the client whose window it concerns.

use super::turns::Turns;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat::WlSeat, wl_surface::WlSurface},
};
use wayland_protocols::xdg::{
    activation::v1::client::{
        xdg_activation_token_v1::{self, XdgActivationTokenV1},
        xdg_activation_v1::XdgActivationV1,
    },
    foreign::zv2::client::{
        zxdg_exported_v2::{self, ZxdgExportedV2},
        zxdg_exporter_v2::ZxdgExporterV2,
        zxdg_imported_v2::{self, ZxdgImportedV2},
        zxdg_importer_v2::ZxdgImporterV2,
    },
};

/// A queue of its own on the connection a window was made on, for use
/// while holding its turns.
pub fn beside<D: Dispatch<wl_registry::WlRegistry, GlobalListContents> + 'static>(
    surface: &WlSurface,
) -> (GlobalList, EventQueue<D>) {
    let backend = surface
        .backend()
        .upgrade()
        .expect("the client is connected");
    registry_queue_init::<D>(&Connection::from_backend(backend)).expect("the globals")
}

/// A token for the input a window got with this serial, or for none.
pub fn token(surface: &WlSurface, serial: Option<u32>) -> String {
    let _turn = Turns::of(surface).hold();
    token_alone(surface, serial)
}

/// The same for a surface of a client no other thread reads for.
pub fn token_alone(surface: &WlSurface, serial: Option<u32>) -> String {
    app_token(surface, serial, None)
}

/// The same, for starting the app `app_id` when one is given.
pub fn app_token(surface: &WlSurface, serial: Option<u32>, app_id: Option<&str>) -> String {
    let (globals, mut queue) = beside::<Asking>(surface);
    let handle = queue.handle();
    let activation: XdgActivationV1 = globals.bind(&handle, 1..=1, ()).expect("xdg_activation_v1");
    let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
    let token = activation.get_activation_token(&handle, ());
    if let Some(serial) = serial {
        token.set_serial(serial, &seat);
    }
    if let Some(app_id) = app_id {
        token.set_app_id(app_id.to_owned());
    }
    token.set_surface(surface);
    token.commit();
    let mut asking = Asking::default();
    while asking.given.is_none() {
        queue
            .blocking_dispatch(&mut asking)
            .expect("the token given");
    }
    asking.given.unwrap()
}

/// Asks for a window to be activated with a token.
pub fn activate(surface: &WlSurface, token: &str) {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Asking>(surface);
    let handle = queue.handle();
    let activation: XdgActivationV1 = globals.bind(&handle, 1..=1, ()).expect("xdg_activation_v1");
    activation.activate(token.to_owned(), surface);
    queue
        .roundtrip(&mut Asking::default())
        .expect("the activation asked");
}

/// A window exported, for as long as this lives.
pub struct Exported {
    pub handle: String,
    exported: ZxdgExportedV2,
    queue: EventQueue<Asking>,
}

impl Drop for Exported {
    fn drop(&mut self) {
        self.exported.destroy();
        let _ = self.queue.flush();
    }
}

pub fn export(surface: &WlSurface) -> Exported {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Asking>(surface);
    let handle = queue.handle();
    let manager: ZxdgExporterV2 = globals.bind(&handle, 1..=1, ()).expect("zxdg_exporter_v2");
    let exported = manager.export_toplevel(surface, &handle, ());
    let mut asking = Asking::default();
    while asking.given.is_none() {
        queue
            .blocking_dispatch(&mut asking)
            .expect("the handle given");
    }
    Exported {
        handle: asking.given.unwrap(),
        exported,
        queue,
    }
}

/// A window of another client made the parent of one of this client's, for
/// as long as this lives.
pub struct Imported {
    imported: ZxdgImportedV2,
    queue: EventQueue<Asking>,
    asking: Asking,
}

impl Imported {
    /// Whether the compositor said the import is gone.
    pub fn told_gone(&mut self) -> bool {
        self.queue
            .roundtrip(&mut self.asking)
            .expect("the compositor asked");
        self.asking.gone
    }
}

impl Drop for Imported {
    fn drop(&mut self) {
        self.imported.destroy();
        let _ = self.queue.flush();
    }
}

pub fn import(handle: &str, child: &WlSurface) -> Imported {
    let _turn = Turns::of(child).hold();
    let (globals, mut queue) = beside::<Asking>(child);
    let queue_handle = queue.handle();
    let manager: ZxdgImporterV2 = globals
        .bind(&queue_handle, 1..=1, ())
        .expect("zxdg_importer_v2");
    let imported = manager.import_toplevel(handle.to_owned(), &queue_handle, ());
    imported.set_parent_of(child);
    let mut asking = Asking::default();
    queue.roundtrip(&mut asking).expect("the parent set");
    Imported {
        imported,
        queue,
        asking,
    }
}

#[derive(Default)]
struct Asking {
    given: Option<String>,
    gone: bool,
}

impl Dispatch<XdgActivationTokenV1, ()> for Asking {
    fn event(
        asking: &mut Self,
        _: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            asking.given = Some(token);
        }
    }
}

impl Dispatch<ZxdgExportedV2, ()> for Asking {
    fn event(
        asking: &mut Self,
        _: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            asking.given = Some(handle);
        }
    }
}

macro_rules! ignore_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Asking {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(XdgActivationV1, WlSeat, ZxdgExporterV2, ZxdgImporterV2,);

impl Dispatch<ZxdgImportedV2, ()> for Asking {
    fn event(
        asking: &mut Self,
        _: &ZxdgImportedV2,
        event: zxdg_imported_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, zxdg_imported_v2::Event::Destroyed) {
            asking.gone = true;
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
