//! A client of xdg-shell, xdg-decoration and xdg-dialog on a connection of
//! its own: windows and popups asked for wrongly, and windows, popups and
//! decorations used as the protocols allow.

use std::{
    collections::HashMap,
    io::Write,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
};

use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle,
    backend::{
        ObjectId, WaylandError,
        protocol::{Argument, Message, ProtocolError},
    },
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_output::WlOutput,
        wl_pointer::{self, ButtonState, WlPointer},
        wl_registry,
        wl_seat::WlSeat,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::{self, WlSurface},
    },
};
use wayland_protocols::xdg::{
    decoration::zv1::client::{
        zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
        zxdg_toplevel_decoration_v1::{self, Mode, ZxdgToplevelDecorationV1},
    },
    dialog::v1::client::{xdg_dialog_v1::XdgDialogV1, xdg_wm_dialog_v1::XdgWmDialogV1},
    shell::client::{
        xdg_popup::{self, XdgPopup},
        xdg_positioner::{self, Anchor, ConstraintAdjustment, Gravity, XdgPositioner},
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::{self, XdgToplevel},
        xdg_wm_base::{self, XdgWmBase},
    },
};

/// What is done wrong with xdg-shell, xdg-decoration or xdg-dialog.
#[derive(Debug, Clone, Copy)]
pub enum Misuse {
    /// An `xdg_surface` made of a surface that has one.
    SecondXdgSurface,
    /// An `xdg_surface` made of a surface showing a buffer.
    SurfaceWithBuffer,
    /// A second toplevel of one `xdg_surface`.
    SecondToplevel,
    /// A popup of an `xdg_surface` that was a toplevel.
    PopupAfterToplevel,
    /// A popup placed by a positioner with no size.
    IncompletePositioner,
    /// A popup open from its own `xdg_surface`.
    OwnPopupParent,
    /// An `xdg_surface` destroyed before its toplevel.
    SurfaceBeforeRoleObject,
    /// An `xdg_wm_base` destroyed before its `xdg_surfaces`.
    WmBaseBeforeSurfaces,
    /// A window geometry set before a role object.
    GeometryBeforeRole,
    /// A window geometry of no width.
    ZeroGeometry,
    /// A configure acked that was never sent.
    UnsentConfigure,
    /// A configure acked a second time.
    SameConfigureTwice,
    /// A commit of an `xdg_surface` without a role object.
    CommitWithoutRole,
    /// A buffer before the first configure is acked.
    BufferBeforeAck,
    /// A popup committed without a parent.
    PopupWithoutParent,
    /// A negative smallest size.
    NegativeMinSize,
    /// A largest size under the smallest.
    MaxUnderMin,
    /// A positioner given a size of no width.
    ZeroSizePositioner,
    /// A positioner given an anchor rectangle of negative height.
    NegativeAnchorRect,
    /// A positioner anchored to an edge no one knows.
    UnknownAnchor,
    /// A positioner given a gravity no one knows.
    UnknownGravity,
    /// A positioner given an adjustment no one knows.
    UnknownAdjustment,
    /// A resize from an edge no one knows.
    UnknownResizeEdge,
    /// A toplevel made its own parent.
    OwnParent,
    /// A toplevel made the child of one belonging to it.
    DescendantParent,
    /// A grab of a popup already mapped.
    GrabWhenMapped,
    /// A popup destroyed before one open from it.
    DestroyBeforeChildPopup,
    /// A grab of a popup another is open from.
    GrabWithChildPopup,
    /// A second decoration object of one toplevel.
    SecondDecoration,
    /// A toplevel destroyed before its decoration object.
    ToplevelBeforeDecoration,
    /// A decoration mode no one knows.
    UnknownMode,
    /// A decoration object of version 1 made for a window drawn already.
    DecorationAfterBuffer,
    /// A second dialog object of one toplevel.
    SecondDialog,
    /// Popups open one from another, more deep than may be.
    PopupsNestedTooDeep,
}

/// The error a misuse ends its client with: the interface and the code.
pub fn expected(misuse: Misuse) -> (&'static str, u32) {
    use Misuse::*;
    match misuse {
        SecondXdgSurface | PopupAfterToplevel => ("xdg_wm_base", 0),
        WmBaseBeforeSurfaces => ("xdg_wm_base", 1),
        DestroyBeforeChildPopup | GrabWithChildPopup => ("xdg_wm_base", 2),
        OwnPopupParent | PopupsNestedTooDeep => ("xdg_wm_base", 3),
        IncompletePositioner => ("xdg_wm_base", 5),
        GeometryBeforeRole | CommitWithoutRole | PopupWithoutParent => ("xdg_surface", 1),
        SecondToplevel => ("xdg_surface", 2),
        SurfaceWithBuffer | BufferBeforeAck => ("xdg_surface", 3),
        UnsentConfigure | SameConfigureTwice => ("xdg_surface", 4),
        ZeroGeometry => ("xdg_surface", 5),
        SurfaceBeforeRoleObject => ("xdg_surface", 6),
        UnknownResizeEdge => ("xdg_toplevel", 0),
        OwnParent | DescendantParent => ("xdg_toplevel", 1),
        NegativeMinSize | MaxUnderMin => ("xdg_toplevel", 2),
        ZeroSizePositioner | NegativeAnchorRect | UnknownAnchor | UnknownGravity
        | UnknownAdjustment => ("xdg_positioner", 0),
        GrabWhenMapped => ("xdg_popup", 0),
        DecorationAfterBuffer => ("zxdg_toplevel_decoration_v1", 0),
        SecondDecoration => ("zxdg_toplevel_decoration_v1", 1),
        ToplevelBeforeDecoration => ("zxdg_toplevel_decoration_v1", 2),
        UnknownMode => ("zxdg_toplevel_decoration_v1", 3),
        SecondDialog => ("xdg_wm_dialog_v1", 0),
    }
}

const UNKNOWN: u32 = 99;

/// On a connection of its own, does `misuse`: the error that ends the
/// client for it, if any.
#[expect(
    clippy::too_many_lines,
    reason = "each misuse is set up at the step of the protocol it breaks"
)]
pub fn misuse(stream: UnixStream, misuse: Misuse) -> Option<ProtocolError> {
    use Misuse::*;
    let decoration_version = if let DecorationAfterBuffer = misuse {
        1
    } else {
        2
    };
    let mut client = Client::connect(stream, decoration_version);
    let surface = client.compositor.create_surface(&client.handle, ());
    if let SurfaceWithBuffer = misuse {
        let buffer = client.buffer((8, 8));
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
    }
    let xdg = client.wm_base.get_xdg_surface(&surface, &client.handle, ());
    match misuse {
        SecondXdgSurface => {
            client.wm_base.get_xdg_surface(&surface, &client.handle, ());
        }
        GeometryBeforeRole => xdg.set_window_geometry(0, 0, 10, 10),
        CommitWithoutRole => surface.commit(),
        IncompletePositioner => {
            let positioner = client.wm_base.create_positioner(&client.handle, ());
            positioner.set_anchor_rect(0, 0, 10, 10);
            xdg.get_popup(None, &positioner, &client.handle, ());
        }
        OwnPopupParent => {
            let positioner = client.positioner();
            xdg.get_popup(Some(&xdg), &positioner, &client.handle, ());
        }
        PopupWithoutParent => {
            let positioner = client.positioner();
            xdg.get_popup(None, &positioner, &client.handle, ());
            surface.commit();
        }
        ZeroSizePositioner => client
            .wm_base
            .create_positioner(&client.handle, ())
            .set_size(0, 10),
        NegativeAnchorRect => client
            .wm_base
            .create_positioner(&client.handle, ())
            .set_anchor_rect(0, 0, 10, -1),
        UnknownAnchor => send_numbers(
            &client.wm_base.create_positioner(&client.handle, ()),
            xdg_positioner::REQ_SET_ANCHOR_OPCODE,
            &[Argument::Uint(UNKNOWN)],
        ),
        UnknownGravity => send_numbers(
            &client.wm_base.create_positioner(&client.handle, ()),
            xdg_positioner::REQ_SET_GRAVITY_OPCODE,
            &[Argument::Uint(UNKNOWN)],
        ),
        UnknownAdjustment => client
            .wm_base
            .create_positioner(&client.handle, ())
            .set_constraint_adjustment(ConstraintAdjustment::from_bits_retain(64)),
        _ => {}
    }
    if let Some(error) = client.ended() {
        return Some(error);
    }
    let toplevel = xdg.get_toplevel(&client.handle, ());
    match misuse {
        SecondToplevel => {
            xdg.get_toplevel(&client.handle, ());
        }
        PopupAfterToplevel => {
            toplevel.destroy();
            let positioner = client.positioner();
            xdg.get_popup(None, &positioner, &client.handle, ());
        }
        SurfaceBeforeRoleObject => xdg.destroy(),
        WmBaseBeforeSurfaces => client.wm_base.destroy(),
        ZeroGeometry => xdg.set_window_geometry(0, 0, 0, 10),
        NegativeMinSize => {
            toplevel.set_min_size(-1, 10);
            surface.commit();
        }
        MaxUnderMin => {
            toplevel.set_min_size(100, 100);
            toplevel.set_max_size(50, 50);
            surface.commit();
        }
        UnknownResizeEdge => send_numbers(
            &toplevel,
            xdg_toplevel::REQ_RESIZE_OPCODE,
            &[
                Argument::Object(client.seat.id()),
                Argument::Uint(0),
                Argument::Uint(UNKNOWN),
            ],
        ),
        OwnParent => toplevel.set_parent(Some(&toplevel)),
        SecondDecoration => {
            client.decoration(&toplevel);
            client.decoration(&toplevel);
        }
        ToplevelBeforeDecoration => {
            client.decoration(&toplevel);
            toplevel.destroy();
        }
        UnknownMode => send_numbers(
            &client.decoration(&toplevel),
            zxdg_toplevel_decoration_v1::REQ_SET_MODE_OPCODE,
            &[Argument::Uint(UNKNOWN)],
        ),
        SecondDialog => {
            client.dialogs.get_xdg_dialog(&toplevel, &client.handle, ());
            client.dialogs.get_xdg_dialog(&toplevel, &client.handle, ());
        }
        _ => {}
    }
    if let Some(error) = client.ended() {
        return Some(error);
    }
    surface.commit();
    if let Some(error) = client.ended() {
        return Some(error);
    }
    let serial = client.told.configured(&xdg).expect("a configure");
    match misuse {
        UnsentConfigure => xdg.ack_configure(serial + 1000),
        BufferBeforeAck => {
            let buffer = client.buffer((100, 100));
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
        }
        _ => {}
    }
    if let Some(error) = client.ended() {
        return Some(error);
    }
    client.draw(&surface, &xdg, (100, 100));
    match misuse {
        SameConfigureTwice => xdg.ack_configure(serial),
        DescendantParent => {
            let (_, _, child) = client.mapped_toplevel();
            child.set_parent(Some(&toplevel));
            client.roundtrip();
            toplevel.set_parent(Some(&child));
        }
        DecorationAfterBuffer => {
            client.decoration(&toplevel);
        }
        PopupsNestedTooDeep => {
            let mut parent = xdg.clone();
            for _ in 0..=64 {
                let surface = client.compositor.create_surface(&client.handle, ());
                let xdg = client.wm_base.get_xdg_surface(&surface, &client.handle, ());
                xdg.get_popup(Some(&parent), &client.positioner(), &client.handle, ());
                parent = xdg;
            }
        }
        GrabWhenMapped | DestroyBeforeChildPopup | GrabWithChildPopup => {
            let (popup_surface, popup_xdg, popup) = client.popup(&xdg, &client.positioner());
            if let GrabWhenMapped = misuse {
                client.draw(&popup_surface, &popup_xdg, (20, 20));
                popup.grab(&client.seat, 0);
            } else {
                client.popup(&popup_xdg, &client.positioner());
                if let GrabWithChildPopup = misuse {
                    popup.grab(&client.seat, 0);
                } else {
                    popup.destroy();
                }
            }
        }
        _ => {}
    }
    client.ended()
}

/// On a connection of its own, opens a popup anchored to a rectangle of no
/// height, a line, as the protocol allows: the error that ends the client
/// for it, if any.
pub fn anchor_to_a_line(stream: UnixStream) -> Option<ProtocolError> {
    let mut client = Client::connect(stream, 2);
    let (_, xdg, _) = client.mapped_toplevel();
    let positioner = client.positioner();
    positioner.set_anchor_rect(0, 10, 40, 0);
    client.popup(&xdg, &positioner);
    client.ended()
}

fn send_numbers(object: &impl Proxy, opcode: u16, args: &[Argument<ObjectId, OwnedFd>]) {
    let backend = object.backend().upgrade().expect("the connection");
    let args = args
        .iter()
        .map(|arg| match arg {
            Argument::Uint(value) => Argument::Uint(*value),
            Argument::Object(id) => Argument::Object(id.clone()),
            _ => unreachable!("numbers and objects only"),
        })
        .collect();
    backend
        .send_request(
            Message {
                sender_id: object.id(),
                opcode,
                args,
            },
            None,
            None,
        )
        .expect("the request sent");
}

/// A window drawn in gray, with what it was told.
pub struct Window {
    client: Client,
    surface: WlSurface,
    xdg: XdgSurface,
    toplevel: XdgToplevel,
    decoration: Option<ZxdgToplevelDecorationV1>,
    pointer: Option<WlPointer>,
    size: (i32, i32),
    app_id: String,
}

impl Window {
    /// On a connection of its own, a window `app_id` of `size`, asking for
    /// Meridian's frame if `framed`, drawn.
    pub fn new(stream: UnixStream, app_id: &str, size: (i32, i32), framed: bool) -> Self {
        Self::opened(stream, app_id, size, framed, false)
    }

    /// Fullscreen, so that its window geometry starts at the output's top
    /// left.
    pub fn fullscreen(stream: UnixStream, app_id: &str) -> Self {
        Self::opened(stream, app_id, (100, 100), false, true)
    }

    fn opened(
        stream: UnixStream,
        app_id: &str,
        size: (i32, i32),
        framed: bool,
        fullscreen: bool,
    ) -> Self {
        let client = Client::connect(stream, 2);
        let surface = client.compositor.create_surface(&client.handle, ());
        let xdg = client.wm_base.get_xdg_surface(&surface, &client.handle, ());
        let toplevel = xdg.get_toplevel(&client.handle, ());
        toplevel.set_app_id(app_id.to_owned());
        if fullscreen {
            toplevel.set_fullscreen(None);
        }
        let decoration = framed.then(|| {
            let decoration = client.decoration(&toplevel);
            decoration.set_mode(Mode::ServerSide);
            decoration
        });
        let mut window = Self {
            client,
            surface,
            xdg,
            toplevel,
            decoration,
            pointer: None,
            size,
            app_id: app_id.to_owned(),
        };
        window.surface.commit();
        window.draw();
        window
    }

    /// Acks the last configure and draws at the size it was told, or its
    /// own.
    pub fn draw(&mut self) {
        self.client.roundtrip();
        while self.client.told.configured(&self.xdg).is_none() {
            self.client.roundtrip();
        }
        let told = self.client.told.toplevel.get(&self.toplevel.id()).copied();
        let size = match told {
            Some((width, height)) if width > 0 && height > 0 => (width, height),
            _ => self.size,
        };
        self.client.draw(&self.surface, &self.xdg, size);
    }

    /// Binds every display there is, as a client hearing of them late does:
    /// how many its surface was then told it entered.
    pub fn bind_outputs(&mut self) -> usize {
        let before = self.client.told.entered.get(&self.surface.id()).copied();
        for global in self.client.globals.contents().clone_list() {
            if global.interface == "wl_output" {
                let _: WlOutput =
                    self.client
                        .globals
                        .registry()
                        .bind(global.name, 4, &self.client.handle, ());
            }
        }
        self.client.roundtrip();
        let after = self.client.told.entered.get(&self.surface.id()).copied();
        after.unwrap_or_default() - before.unwrap_or_default()
    }

    /// Takes its buffer away.
    pub fn unmap(&mut self) {
        self.surface.attach(None, 0, 0);
        self.surface.commit();
        self.client.roundtrip();
    }

    /// Commits without a buffer, as a window does to map again, its app id
    /// set again as unmapping forgot it, and draws once configured.
    pub fn remap(&mut self) {
        self.client.told.forget(&self.xdg);
        self.toplevel.set_app_id(self.app_id.clone());
        self.surface.commit();
        self.draw();
    }

    /// Opens another window of the same client, belonging to `parent`, or
    /// to this one.
    pub fn child(&mut self, app_id: &str, parent: Option<&Child>) -> Child {
        let (surface, xdg, toplevel) = self.client.mapped_toplevel();
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_parent(Some(
            parent.map_or(&self.toplevel, |parent| &parent.toplevel),
        ));
        surface.commit();
        self.client.roundtrip();
        Child {
            surface,
            xdg,
            toplevel,
            app_id: app_id.to_owned(),
        }
    }

    /// Makes a child belong to `parent`.
    pub fn set_child_parent(&mut self, child: &Child, parent: &Child) {
        child.toplevel.set_parent(Some(&parent.toplevel));
        self.client.roundtrip();
    }

    /// Acks the last configure heard of: the error that ends the client
    /// for it, if any.
    pub fn ack_last(&mut self) -> Option<ProtocolError> {
        self.client.roundtrip();
        let serial = self.client.told.configured(&self.xdg).expect("a configure");
        self.xdg.ack_configure(serial);
        self.client.ended()
    }

    /// Takes a child's buffer away.
    pub fn unmap_child(&mut self, child: &Child) {
        child.surface.attach(None, 0, 0);
        child.surface.commit();
        self.client.roundtrip();
    }

    /// Maps an unmapped child again, as `remap` does the window.
    pub fn remap_child(&mut self, child: &Child) {
        self.client.told.forget(&child.xdg);
        child.toplevel.set_app_id(child.app_id.clone());
        child.surface.commit();
        self.client.draw(&child.surface, &child.xdg, (100, 100));
    }

    /// Asks for a dialog object, modal if `modal`.
    pub fn dialog(&mut self, modal: bool) -> XdgDialogV1 {
        let dialog = self
            .client
            .dialogs
            .get_xdg_dialog(&self.toplevel, &self.client.handle, ());
        if modal {
            dialog.set_modal();
        }
        self.client.roundtrip();
        dialog
    }

    pub fn destroy_dialog(&mut self, dialog: &XdgDialogV1) {
        dialog.destroy();
        self.client.roundtrip();
    }

    /// Destroys its decoration object, then commits.
    pub fn drop_decoration(&mut self) {
        if let Some(decoration) = self.decoration.take() {
            decoration.destroy();
        }
        self.surface.commit();
        self.draw();
    }

    /// Asks for a decoration object again: the mode it is told, once told.
    pub fn decorate_again(&mut self) -> Option<Mode> {
        if let Some(decoration) = self.decoration.take() {
            decoration.destroy();
        }
        let decoration = self.client.decoration(&self.toplevel);
        self.client.roundtrip();
        let told = self
            .client
            .told
            .modes
            .get(&decoration.id())
            .and_then(|modes| modes.last().copied());
        self.decoration = Some(decoration);
        told
    }

    /// Every mode its decoration object was told, oldest first.
    pub fn modes_told(&mut self) -> Vec<Mode> {
        self.client.roundtrip();
        self.decoration
            .as_ref()
            .and_then(|decoration| self.client.told.modes.get(&decoration.id()))
            .cloned()
            .unwrap_or_default()
    }

    /// A popup of `size` open from its window geometry's top left `anchor`
    /// rectangle, its right edge, going right and down, slid and flipped as
    /// `adjustment` allows: where it was told it is, from the window
    /// geometry.
    pub fn popup(
        &mut self,
        anchor: (i32, i32, i32, i32),
        size: (i32, i32),
        adjustment: ConstraintAdjustment,
    ) -> Popup {
        let positioner = self.client.positioner_at(anchor, size, adjustment);
        let (surface, xdg, popup) = self.client.popup(&self.xdg, &positioner);
        let mut popup = Popup {
            surface,
            xdg,
            popup,
        };
        self.client.draw(&popup.surface, &popup.xdg, size);
        popup.told(self);
        popup
    }

    /// A popup open from `parent`, as [`Window::popup`].
    pub fn nested_popup(
        &mut self,
        parent: &Popup,
        anchor: (i32, i32, i32, i32),
        size: (i32, i32),
        adjustment: ConstraintAdjustment,
    ) -> Popup {
        let positioner = self.client.positioner_at(anchor, size, adjustment);
        let (surface, xdg, popup) = self.client.popup(&parent.xdg, &positioner);
        let popup = Popup {
            surface,
            xdg,
            popup,
        };
        self.client.draw(&popup.surface, &popup.xdg, size);
        popup
    }

    /// Where `popup` was last told it is, from its parent's window geometry.
    pub fn placed(&mut self, popup: &Popup) -> (i32, i32, i32, i32) {
        self.client.roundtrip();
        self.client.told.popups[&popup.popup.id()]
    }

    pub fn dismissed(&mut self, popup: &Popup) -> bool {
        self.client.roundtrip();
        self.client.told.dismissed.contains(&popup.popup.id())
    }

    /// Takes the popup's buffer away and commits again without one: the
    /// error that ends the client, if any, else where it is told it is.
    pub fn remap_popup(&mut self, popup: &Popup) -> Result<(i32, i32, i32, i32), ProtocolError> {
        popup.surface.attach(None, 0, 0);
        popup.surface.commit();
        self.client.told.forget(&popup.xdg);
        popup.surface.commit();
        if let Some(error) = self.client.ended() {
            return Err(error);
        }
        match self.client.told.configured(&popup.xdg) {
            Some(_) => Ok(self.client.told.popups[&popup.popup.id()]),
            None => panic!("no configure after the popup's commit"),
        }
    }

    pub fn ended(&mut self) -> Option<ProtocolError> {
        self.client.ended()
    }

    pub fn listen_pointer(&mut self) {
        self.pointer = Some(self.client.seat.get_pointer(&self.client.handle, ()));
        self.client.roundtrip();
    }

    pub fn last_press_serial(&mut self) -> Option<u32> {
        self.client.roundtrip();
        self.client.told.press_serial
    }

    pub fn button_releases(&mut self) -> usize {
        self.client.roundtrip();
        self.client.told.button_releases
    }

    pub fn show_window_menu(&mut self, serial: u32, x: i32, y: i32) {
        self.toplevel
            .show_window_menu(&self.client.seat, serial, x, y);
        self.client.roundtrip();
    }
}

/// Another window of a [`Window`]'s client.
pub struct Child {
    surface: WlSurface,
    xdg: XdgSurface,
    toplevel: XdgToplevel,
    app_id: String,
}

pub struct Popup {
    surface: WlSurface,
    xdg: XdgSurface,
    popup: XdgPopup,
}

impl Popup {
    fn told(&mut self, window: &mut Window) {
        while !window.client.told.popups.contains_key(&self.popup.id()) {
            window.client.roundtrip();
        }
    }
}

struct Client {
    queue: EventQueue<Told>,
    handle: QueueHandle<Told>,
    compositor: WlCompositor,
    shm: WlShm,
    seat: WlSeat,
    wm_base: XdgWmBase,
    decorations: ZxdgDecorationManagerV1,
    dialogs: XdgWmDialogV1,
    globals: GlobalList,
    told: Told,
}

#[derive(Default)]
struct Told {
    configures: HashMap<ObjectId, u32>,
    toplevel: HashMap<ObjectId, (i32, i32)>,
    popups: HashMap<ObjectId, (i32, i32, i32, i32)>,
    dismissed: Vec<ObjectId>,
    modes: HashMap<ObjectId, Vec<Mode>>,
    entered: HashMap<ObjectId, usize>,
    press_serial: Option<u32>,
    button_releases: usize,
}

impl Told {
    fn configured(&self, xdg: &XdgSurface) -> Option<u32> {
        self.configures.get(&xdg.id()).copied()
    }

    fn forget(&mut self, xdg: &XdgSurface) {
        self.configures.remove(&xdg.id());
    }
}

impl Client {
    fn connect(stream: UnixStream, decoration_version: u32) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, queue) = registry_queue_init::<Told>(&connection).expect("the globals");
        let handle = queue.handle();
        let mut client = Self {
            compositor: globals.bind(&handle, 1..=6, ()).expect("wl_compositor"),
            shm: globals.bind(&handle, 1..=1, ()).expect("wl_shm"),
            seat: globals.bind(&handle, 1..=1, ()).expect("wl_seat"),
            wm_base: globals.bind(&handle, 7..=7, ()).expect("xdg_wm_base"),
            decorations: globals
                .bind(&handle, decoration_version..=decoration_version, ())
                .expect("zxdg_decoration_manager_v1"),
            dialogs: globals.bind(&handle, 1..=1, ()).expect("xdg_wm_dialog_v1"),
            globals,
            queue,
            handle,
            told: Told::default(),
        };
        client.roundtrip();
        client
    }

    fn decoration(&self, toplevel: &XdgToplevel) -> ZxdgToplevelDecorationV1 {
        self.decorations
            .get_toplevel_decoration(toplevel, &self.handle, ())
    }

    fn positioner(&self) -> XdgPositioner {
        self.positioner_at((0, 0, 1, 1), (20, 20), ConstraintAdjustment::empty())
    }

    fn positioner_at(
        &self,
        (x, y, width, height): (i32, i32, i32, i32),
        (popup_width, popup_height): (i32, i32),
        adjustment: ConstraintAdjustment,
    ) -> XdgPositioner {
        let positioner = self.wm_base.create_positioner(&self.handle, ());
        positioner.set_size(popup_width, popup_height);
        positioner.set_anchor_rect(x, y, width, height);
        positioner.set_anchor(Anchor::TopRight);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_constraint_adjustment(adjustment);
        positioner
    }

    fn mapped_toplevel(&mut self) -> (WlSurface, XdgSurface, XdgToplevel) {
        let surface = self.compositor.create_surface(&self.handle, ());
        let xdg = self.wm_base.get_xdg_surface(&surface, &self.handle, ());
        let toplevel = xdg.get_toplevel(&self.handle, ());
        surface.commit();
        self.draw(&surface, &xdg, (100, 100));
        (surface, xdg, toplevel)
    }

    fn popup(
        &mut self,
        parent: &XdgSurface,
        positioner: &XdgPositioner,
    ) -> (WlSurface, XdgSurface, XdgPopup) {
        let surface = self.compositor.create_surface(&self.handle, ());
        let xdg = self.wm_base.get_xdg_surface(&surface, &self.handle, ());
        let popup = xdg.get_popup(Some(parent), positioner, &self.handle, ());
        positioner.destroy();
        surface.commit();
        self.roundtrip();
        (surface, xdg, popup)
    }

    fn draw(&mut self, surface: &WlSurface, xdg: &XdgSurface, size: (i32, i32)) {
        while self.told.configured(xdg).is_none() {
            self.roundtrip();
        }
        let serial = self.told.configured(xdg).expect("a configure");
        xdg.ack_configure(serial);
        let buffer = self.buffer(size);
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        self.roundtrip();
    }

    fn buffer(&self, (width, height): (i32, i32)) -> WlBuffer {
        let length = width * height * 4;
        let mut file = tempfile::tempfile().expect("a file for the pool");
        file.write_all(&[0x80; 4].repeat(usize::try_from(width * height).expect("a size")))
            .expect("room for the pool");
        let pool = self.shm.create_pool(file.as_fd(), length, &self.handle, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            width * 4,
            wl_shm::Format::Xrgb8888,
            &self.handle,
            (),
        );
        pool.destroy();
        buffer
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.told).expect("a roundtrip");
    }

    fn ended(&mut self) -> Option<ProtocolError> {
        match self.queue.roundtrip(&mut self.told) {
            Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
            Err(error) => panic!("the connection broke: {error}"),
            Ok(_) => None,
        }
    }
}

impl Dispatch<XdgSurface, ()> for Told {
    fn event(
        told: &mut Self,
        xdg: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            told.configures.insert(xdg.id(), serial);
        }
    }
}

impl Dispatch<XdgToplevel, ()> for Told {
    fn event(
        told: &mut Self,
        toplevel: &XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            told.toplevel.insert(toplevel.id(), (width, height));
        }
    }
}

impl Dispatch<XdgPopup, ()> for Told {
    fn event(
        told: &mut Self,
        popup: &XdgPopup,
        event: xdg_popup::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::Configure {
                x,
                y,
                width,
                height,
            } => {
                told.popups.insert(popup.id(), (x, y, width, height));
            }
            xdg_popup::Event::PopupDone => told.dismissed.push(popup.id()),
            _ => {}
        }
    }
}

impl Dispatch<ZxdgToplevelDecorationV1, ()> for Told {
    fn event(
        told: &mut Self,
        decoration: &ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_toplevel_decoration_v1::Event::Configure {
            mode: wayland_client::WEnum::Value(mode),
        } = event
        {
            told.modes.entry(decoration.id()).or_default().push(mode);
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Told {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Told {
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
        impl Dispatch<$interface, ()> for Told {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

impl Dispatch<WlSurface, ()> for Told {
    fn event(
        told: &mut Self,
        surface: &WlSurface,
        event: wl_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::Enter { .. } = event {
            *told.entered.entry(surface.id()).or_default() += 1;
        }
    }
}

impl Dispatch<WlPointer, ()> for Told {
    fn event(
        told: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button { serial, state, .. } = event {
            match state {
                wayland_client::WEnum::Value(ButtonState::Pressed) => {
                    told.press_serial = Some(serial);
                }
                wayland_client::WEnum::Value(ButtonState::Released) => {
                    told.button_releases += 1;
                }
                _ => {}
            }
        }
    }
}

ignore_events!(
    WlCompositor,
    WlOutput,
    WlShm,
    WlShmPool,
    WlBuffer,
    WlSeat,
    XdgPositioner,
    ZxdgDecorationManagerV1,
    XdgWmDialogV1,
    XdgDialogV1,
);
