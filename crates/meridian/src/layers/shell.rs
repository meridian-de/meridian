//! wlr-layer-shell: what a layer surface asks for, checked as the protocol
//! asks, and the configures it is sent and acks.

use std::sync::{Arc, Mutex};

use smithay::{
    output::Output,
    reexports::wayland_protocols::xdg::shell::server::xdg_popup::XdgPopup,
    reexports::{
        wayland_protocols_wlr::layer_shell::v1::server::{
            zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
            zwlr_layer_surface_v1::{self, Anchor, ZwlrLayerSurfaceV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, WEnum, Weak, backend::ClientId,
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Rectangle, SERIAL_COUNTER, Serial, Size},
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{
            BufferAssignment, Cacheable, SurfaceAttributes, add_pre_commit_hook, get_role,
            give_role, with_states,
        },
        shell::xdg::XdgPopupSurfaceData,
    },
};

use super::has_buffer;
use crate::{security::unsandboxed, state::State};

const VERSION: u32 = 5;
const ROLE: &str = "zwlr_layer_surface_v1";
const ON_DEMAND_SINCE: u32 = 4;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwlrLayerShellV1, _>(VERSION, ShellGlobal);
}

/// The layers of an output, bottom-most first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Background,
    Bottom,
    Top,
    Overlay,
}

impl Layer {
    fn of(layer: zwlr_layer_shell_v1::Layer) -> Option<Self> {
        match layer {
            zwlr_layer_shell_v1::Layer::Background => Some(Self::Background),
            zwlr_layer_shell_v1::Layer::Bottom => Some(Self::Bottom),
            zwlr_layer_shell_v1::Layer::Top => Some(Self::Top),
            zwlr_layer_shell_v1::Layer::Overlay => Some(Self::Overlay),
            _ => None,
        }
    }
}

/// How a layer surface takes the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardInteractivity {
    None,
    /// Above the windows, it holds the keyboard; below, it is pressed on to
    /// take it.
    Exclusive,
    /// It is pressed on to take it.
    OnDemand,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Margins {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

/// What a layer surface asks for, taken as it commits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Asked {
    /// Its size, of which a side of 0 is left to Meridian.
    pub size: Size<i32, Logical>,
    pub anchor: Anchor,
    pub exclusive_zone: i32,
    pub exclusive_edge: Option<Anchor>,
    pub margin: Margins,
    pub keyboard_interactivity: KeyboardInteractivity,
    pub layer: Layer,
}

impl Default for Asked {
    fn default() -> Self {
        Self {
            size: Size::default(),
            anchor: Anchor::empty(),
            exclusive_zone: 0,
            exclusive_edge: None,
            margin: Margins::default(),
            keyboard_interactivity: KeyboardInteractivity::None,
            layer: Layer::Background,
        }
    }
}

impl Cacheable for Asked {
    fn commit(&mut self, _display: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _display: &DisplayHandle) {
        *into = self;
    }
}

impl Asked {
    /// The edge whose zone it keeps windows and the other layer surfaces
    /// out of, if it keeps one: the edge it names, or the one its anchors
    /// make plain.
    pub fn exclusive_edge(&self) -> Option<Anchor> {
        if self.exclusive_zone <= 0 {
            return None;
        }
        self.exclusive_edge.or_else(|| {
            let anchor = self.anchor;
            match anchor.bits().count_ones() {
                1 => Some(anchor),
                // Along a whole edge, reaching both of its corners.
                3 => [
                    (Anchor::Top, Anchor::Bottom),
                    (Anchor::Bottom, Anchor::Top),
                    (Anchor::Left, Anchor::Right),
                    (Anchor::Right, Anchor::Left),
                ]
                .into_iter()
                .find_map(|(edge, opposite)| (!anchor.contains(opposite)).then_some(edge)),
                _ => None,
            }
        })
    }
}

/// A layer surface, from its creation until its client destroys it.
#[derive(Debug, Clone)]
pub struct LayerSurface(Arc<Layered>);

#[derive(Debug)]
struct Layered {
    surface: WlSurface,
    object: ZwlrLayerSurfaceV1,
    namespace: String,
    on_primary: bool,
    prompt: bool,
    stacked: Mutex<Stacked>,
    placed: Mutex<Option<Rectangle<i32, Logical>>>,
}

#[derive(Debug)]
struct Stacked {
    layer: Option<Layer>,
    at: u64,
}

impl PartialEq for LayerSurface {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl LayerSurface {
    pub fn wl_surface(&self) -> &WlSurface {
        &self.0.surface
    }

    pub fn namespace(&self) -> &str {
        &self.0.namespace
    }

    pub fn on_primary(&self) -> bool {
        self.0.on_primary
    }

    pub fn prompt(&self) -> bool {
        self.0.prompt
    }

    pub fn alive(&self) -> bool {
        self.0.object.is_alive() && self.0.surface.is_alive()
    }

    fn is(&self, object: &ZwlrLayerSurfaceV1) -> bool {
        self.0.object == *object
    }

    /// What it asked for as of its last commit.
    pub fn asked(&self) -> Asked {
        if !self.0.surface.is_alive() {
            return Asked::default();
        }
        with_states(&self.0.surface, |states| {
            *states.cached_state.get::<Asked>().current()
        })
    }

    pub fn layer(&self) -> Layer {
        self.asked().layer
    }

    pub fn close(&self) {
        self.0.object.closed();
    }

    /// Puts it over the others on its layer as it first commits, and again
    /// as it moves to another.
    pub fn restack(&self, next: impl FnOnce() -> u64) {
        let layer = self.layer();
        let mut stacked = self.0.stacked.lock().expect("a layer surface's stacking");
        if stacked.layer != Some(layer) {
            *stacked = Stacked {
                layer: Some(layer),
                at: next(),
            };
        }
    }

    /// When it last went over the others on its layer; the greater, the
    /// higher.
    pub fn stacked_at(&self) -> u64 {
        self.0
            .stacked
            .lock()
            .expect("a layer surface's stacking")
            .at
    }

    pub fn placed(&self) -> Option<Rectangle<i32, Logical>> {
        *self.0.placed.lock().expect("a layer surface's place")
    }

    pub(super) fn place(&self, place: Option<Rectangle<i32, Logical>>) {
        *self.0.placed.lock().expect("a layer surface's place") = place;
    }

    /// Sends it the size it is placed at, if it was told another, or the
    /// first configure when `first` and none went out yet: that one only
    /// answers its first commit.
    pub fn configure(&self, first: bool) {
        let Some(size) = self.placed().map(|placed| placed.size) else {
            return;
        };
        if !self.alive() {
            return;
        }
        let serial = with_states(&self.0.surface, |states| {
            let role = states.data_map.get::<Role>()?;
            let mut role = role.0.lock().expect("a layer surface's role");
            let due = if role.configured {
                role.told != Some(size)
            } else {
                first
            };
            if !due {
                return None;
            }
            let serial = SERIAL_COUNTER.next_serial();
            role.configured = true;
            role.told = Some(size);
            role.sent.push(serial);
            Some(serial)
        });
        if let Some(serial) = serial {
            self.0
                .object
                .configure(serial.into(), size.w.unsigned_abs(), size.h.unsigned_abs());
        }
    }
}

#[derive(Debug)]
struct Role(Mutex<Configures>);

#[derive(Debug)]
struct Configures {
    object: Weak<ZwlrLayerSurfaceV1>,
    made_on: Layer,
    configured: bool,
    told: Option<Size<i32, Logical>>,
    sent: Vec<Serial>,
    acked: bool,
    mapped: bool,
}

impl Configures {
    fn new(object: &ZwlrLayerSurfaceV1, made_on: Layer) -> Self {
        Self {
            object: object.downgrade(),
            made_on,
            configured: false,
            told: None,
            sent: Vec::new(),
            acked: false,
            mapped: false,
        }
    }
}

fn object_of(surface: &WlSurface) -> Option<ZwlrLayerSurfaceV1> {
    with_states(surface, |states| {
        let role = states.data_map.get::<Role>()?;
        let role = role.0.lock().expect("a layer surface's role");
        role.object.upgrade().ok()
    })
}

fn check_commit(_state: &mut State, _display: &DisplayHandle, surface: &WlSurface) {
    use zwlr_layer_surface_v1::Error;
    with_states(surface, |states| {
        let Some(role) = states.data_map.get::<Role>() else {
            return;
        };
        let mut role = role.0.lock().expect("a layer surface's role");
        let Ok(object) = role.object.upgrade() else {
            return;
        };
        let mut asked = states.cached_state.get::<Asked>();
        let pending = asked.pending();
        let refusal = if pending.size.w == 0
            && !pending.anchor.contains(Anchor::Left | Anchor::Right)
        {
            Some((Error::InvalidSize, "a width of 0 without both side anchors"))
        } else if pending.size.h == 0 && !pending.anchor.contains(Anchor::Top | Anchor::Bottom) {
            Some((
                Error::InvalidSize,
                "a height of 0 without top and bottom anchors",
            ))
        } else if pending
            .exclusive_edge
            .is_some_and(|edge| !pending.anchor.contains(edge))
        {
            Some((
                Error::InvalidExclusiveEdge,
                "an exclusive edge not anchored to",
            ))
        } else {
            None
        };
        if let Some((error, message)) = refusal {
            object.post_error(error, message);
            return;
        }
        let mapped = match states
            .cached_state
            .get::<SurfaceAttributes>()
            .pending()
            .buffer
        {
            Some(BufferAssignment::NewBuffer(_)) => true,
            Some(BufferAssignment::Removed) => false,
            None => role.mapped,
        };
        if mapped && !role.acked {
            object.post_error(
                Error::InvalidSurfaceState,
                "a buffer before a configure was acked",
            );
            return;
        }
        if role.mapped && !mapped {
            // A late ack of what was sent before stays valid.
            let (made_on, sent) = (role.made_on, std::mem::take(&mut role.sent));
            *role = Configures::new(&object, made_on);
            role.sent = sent;
            *pending = Asked {
                layer: made_on,
                ..Asked::default()
            };
        }
        role.mapped = mapped;
    });
}

#[derive(Debug)]
struct ShellGlobal;

impl GlobalDispatch2<ZwlrLayerShellV1, State> for ShellGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrLayerShellV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Shell);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Shell;

impl Dispatch2<ZwlrLayerShellV1, State> for Shell {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrLayerShellV1,
        request: zwlr_layer_shell_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use zwlr_layer_shell_v1::Error;
        let zwlr_layer_shell_v1::Request::GetLayerSurface {
            id,
            surface,
            output,
            layer,
            namespace,
        } = request
        else {
            return;
        };
        let object = data_init.init(
            id,
            Object {
                surface: surface.clone(),
                shell: resource.downgrade(),
            },
        );
        let known = match layer {
            WEnum::Value(layer) => Layer::of(layer),
            WEnum::Unknown(_) => None,
        };
        let Some(layer) = known else {
            resource.post_error(Error::InvalidLayer, format!("layer {layer:?}"));
            return;
        };
        if get_role(&surface).is_some_and(|role| role != ROLE) || object_of(&surface).is_some() {
            resource.post_error(Error::Role, "the surface has a role");
            return;
        }
        let attached = with_states(&surface, |states| {
            matches!(
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer,
                Some(BufferAssignment::NewBuffer(_))
            )
        });
        if attached || has_buffer(&surface) {
            resource.post_error(Error::AlreadyConstructed, "the surface has a buffer");
            return;
        }
        give_role(&surface, ROLE).expect("a surface with no other role");
        let first = with_states(&surface, |states| {
            let first = states
                .data_map
                .insert_if_missing_threadsafe(|| Role(Mutex::new(Configures::new(&object, layer))));
            if !first {
                let role = states.data_map.get::<Role>().expect("the layer role");
                *role.0.lock().expect("a layer surface's role") = Configures::new(&object, layer);
            }
            *states.cached_state.get::<Asked>().pending() = Asked {
                layer,
                ..Asked::default()
            };
            first
        });
        if first {
            add_pre_commit_hook::<State, _>(&surface, check_commit);
        }
        let chosen = output.as_ref().and_then(Output::from_resource);
        let prompt = surface
            .client()
            .is_some_and(|client| state.is_prompt(&client));
        let layer = LayerSurface(Arc::new(Layered {
            surface,
            object,
            namespace,
            on_primary: chosen.is_none(),
            prompt,
            stacked: Mutex::new(Stacked { layer: None, at: 0 }),
            placed: Mutex::new(None),
        }));
        state.layer_surface_made(&layer, chosen);
    }
}

#[derive(Debug)]
struct Object {
    surface: WlSurface,
    shell: Weak<ZwlrLayerShellV1>,
}

impl Object {
    fn pending(&self, change: impl FnOnce(&mut Asked)) {
        if self.surface.is_alive() {
            with_states(&self.surface, |states| {
                change(states.cached_state.get::<Asked>().pending());
            });
        }
    }

    fn adopt(&self, state: &mut State, resource: &ZwlrLayerSurfaceV1, popup: &XdgPopup) {
        let Some(popup) = state.xdg_shell_state.get_popup(popup) else {
            return;
        };
        if !self.surface.is_alive() {
            return;
        }
        let adopted = with_states(popup.wl_surface(), |states| {
            let attributes = states.data_map.get::<XdgPopupSurfaceData>()?;
            let mut attributes = attributes.lock().expect("a popup's state");
            if attributes.parent.is_some() || attributes.initial_configure_sent {
                return None;
            }
            attributes.parent = Some(self.surface.clone());
            Some(())
        });
        if adopted.is_none() {
            resource.post_error(
                zwlr_layer_surface_v1::Error::InvalidSurfaceState,
                "the popup has a parent or was committed",
            );
            return;
        }
        state.unconstrain_popup(&popup);
    }

    fn ack(&self, resource: &ZwlrLayerSurfaceV1, serial: Serial) {
        if !self.surface.is_alive() {
            return;
        }
        let acked = with_states(&self.surface, |states| {
            let role = states.data_map.get::<Role>()?;
            let mut role = role.0.lock().expect("a layer surface's role");
            let at = role.sent.iter().position(|&sent| sent == serial)?;
            role.sent.drain(..=at);
            role.acked = true;
            Some(())
        });
        if acked.is_none() {
            resource.post_error(
                zwlr_layer_surface_v1::Error::InvalidSurfaceState,
                format!("no configure {}", u32::from(serial)),
            );
        }
    }
}

impl Dispatch2<ZwlrLayerSurfaceV1, State> for Object {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrLayerSurfaceV1,
        request: zwlr_layer_surface_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use zwlr_layer_surface_v1::{Error, Request};
        match request {
            Request::SetSize { width, height } => {
                let side = |side: u32| i32::try_from(side).unwrap_or(i32::MAX);
                self.pending(|asked| asked.size = Size::from((side(width), side(height))));
            }
            Request::SetAnchor { anchor } => match anchor {
                WEnum::Value(anchor) => self.pending(|asked| asked.anchor = anchor),
                WEnum::Unknown(bits) => {
                    resource.post_error(Error::InvalidAnchor, format!("anchor {bits:#x}"));
                }
            },
            Request::SetExclusiveZone { zone } => self.pending(|asked| asked.exclusive_zone = zone),
            Request::SetMargin {
                top,
                right,
                bottom,
                left,
            } => self.pending(|asked| {
                asked.margin = Margins {
                    top,
                    right,
                    bottom,
                    left,
                };
            }),
            Request::SetKeyboardInteractivity {
                keyboard_interactivity,
            } => {
                use zwlr_layer_surface_v1::KeyboardInteractivity as Wanted;
                let interactivity = match keyboard_interactivity {
                    WEnum::Value(Wanted::None) => Some(KeyboardInteractivity::None),
                    WEnum::Value(Wanted::Exclusive) => Some(KeyboardInteractivity::Exclusive),
                    WEnum::Value(Wanted::OnDemand) if resource.version() >= ON_DEMAND_SINCE => {
                        Some(KeyboardInteractivity::OnDemand)
                    }
                    _ => None,
                };
                match interactivity {
                    Some(interactivity) => {
                        self.pending(|asked| asked.keyboard_interactivity = interactivity);
                    }
                    None => resource.post_error(
                        Error::InvalidKeyboardInteractivity,
                        format!("keyboard interactivity {keyboard_interactivity:?}"),
                    ),
                }
            }
            Request::SetLayer { layer } => {
                let known = match layer {
                    WEnum::Value(layer) => Layer::of(layer),
                    WEnum::Unknown(_) => None,
                };
                match known {
                    Some(layer) => self.pending(|asked| asked.layer = layer),
                    // The error is the shell's; one destroyed leaves the
                    // surface's own.
                    None => match self.shell.upgrade() {
                        Ok(shell) => shell.post_error(
                            zwlr_layer_shell_v1::Error::InvalidLayer,
                            format!("layer {layer:?}"),
                        ),
                        Err(_) => resource
                            .post_error(Error::InvalidSurfaceState, format!("layer {layer:?}")),
                    },
                }
            }
            Request::SetExclusiveEdge { edge } => match edge {
                WEnum::Value(edge) if edge.bits().count_ones() <= 1 => {
                    self.pending(|asked| asked.exclusive_edge = (!edge.is_empty()).then_some(edge));
                }
                _ => resource.post_error(
                    Error::InvalidExclusiveEdge,
                    format!("exclusive edge {edge:?}"),
                ),
            },
            Request::GetPopup { popup } => self.adopt(state, resource, &popup),
            Request::AckConfigure { serial } => self.ack(resource, Serial::from(serial)),
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrLayerSurfaceV1) {
        state.layer_surface_destroyed(|layer| layer.is(resource));
    }
}
