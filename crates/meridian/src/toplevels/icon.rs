//! xdg-toplevel-icon: the icon an app sets on a window of its, by a name
//! in the icon theme or as pictures of its own. The largest picture is
//! copied as the icon is set, so the window keeps it however the client
//! goes on with its buffers.

use std::sync::{Arc, Mutex, OnceLock};

use smithay::{
    reexports::{
        wayland_protocols::xdg::toplevel_icon::v1::server::{
            xdg_toplevel_icon_manager_v1::{self, XdgToplevelIconManagerV1},
            xdg_toplevel_icon_v1::{self, XdgToplevelIconV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource,
            protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
        },
    },
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{Cacheable, with_states},
        shm::with_buffer_contents,
    },
};

use crate::{control::Image, state::State};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, XdgToplevelIconManagerV1, _>(VERSION, Icons);
}

/// An icon as it was set, shared by the windows it was set on.
#[derive(Debug)]
pub struct ToplevelIcon {
    pub name: Option<String>,
    pub picture: Option<Arc<Image>>,
}

#[derive(Debug, Clone, Default)]
struct IconState(Option<Arc<ToplevelIcon>>);

impl Cacheable for IconState {
    fn commit(&mut self, _display: &DisplayHandle) -> Self {
        self.clone()
    }

    fn merge_into(self, into: &mut Self, _display: &DisplayHandle) {
        *into = self;
    }
}

/// The icon the toplevel `surface` is has set, if any.
pub fn icon_of(surface: &WlSurface) -> Option<Arc<ToplevelIcon>> {
    with_states(surface, |states| {
        states.cached_state.get::<IconState>().current().0.clone()
    })
}

#[derive(Debug)]
struct Icons;

impl GlobalDispatch2<XdgToplevelIconManagerV1, State> for Icons {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XdgToplevelIconManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        // No size is asked for: the largest picture is the one shown.
        data_init.init(resource, Icons).done();
    }
}

impl Dispatch2<XdgToplevelIconManagerV1, State> for Icons {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &XdgToplevelIconManagerV1,
        request: xdg_toplevel_icon_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            xdg_toplevel_icon_manager_v1::Request::CreateIcon { id } => {
                data_init.init(id, Icon::default());
            }
            xdg_toplevel_icon_manager_v1::Request::SetIcon { toplevel, icon } => {
                let set = match &icon {
                    Some(object) => {
                        let Some(icon) = object.data::<Icon>() else {
                            return;
                        };
                        let Ok(set) = icon.set(state, object) else {
                            return;
                        };
                        set
                    }
                    None => None,
                };
                // A toplevel already destroyed has no surface left to set
                // an icon on.
                let Some(toplevel) = state.xdg_shell_state.get_toplevel(&toplevel) else {
                    return;
                };
                with_states(toplevel.wl_surface(), |states| {
                    states.cached_state.get::<IconState>().pending().0 = set;
                });
            }
            _ => {}
        }
    }
}

#[derive(Debug, Default)]
struct Icon {
    building: Mutex<Building>,
    set: OnceLock<Option<Arc<ToplevelIcon>>>,
}

#[derive(Debug)]
struct BufferGone;

#[derive(Debug, Default)]
struct Building {
    name: Option<String>,
    pictures: Vec<(WlBuffer, i32, i32)>,
}

impl Icon {
    fn set(
        &self,
        state: &mut State,
        object: &XdgToplevelIconV1,
    ) -> Result<Option<Arc<ToplevelIcon>>, BufferGone> {
        if let Some(set) = self.set.get() {
            return Ok(set.clone());
        }
        let Building { name, pictures } =
            std::mem::take(&mut *self.building.lock().expect("the icon"));
        if pictures.iter().any(|(buffer, ..)| !buffer.is_alive()) {
            object.post_error(
                xdg_toplevel_icon_v1::Error::NoBuffer,
                "a buffer of the icon was destroyed before it",
            );
            return Err(BufferGone);
        }
        let picture = pictures
            .iter()
            .max_by_key(|&&(_, _, side)| side)
            .and_then(|(buffer, ..)| state.backend.gpu_mut().buffer_image(buffer))
            .map(Arc::new);
        let set =
            (name.is_some() || picture.is_some()).then(|| Arc::new(ToplevelIcon { name, picture }));
        Ok(self.set.get_or_init(|| set).clone())
    }

    fn immutable(&self, object: &XdgToplevelIconV1) -> bool {
        let set = self.set.get().is_some();
        if set {
            object.post_error(
                xdg_toplevel_icon_v1::Error::Immutable,
                "the icon was already set on a toplevel",
            );
        }
        set
    }
}

impl Dispatch2<XdgToplevelIconV1, State> for Icon {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &XdgToplevelIconV1,
        request: xdg_toplevel_icon_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            xdg_toplevel_icon_v1::Request::SetName { icon_name } => {
                if !self.immutable(resource) {
                    self.building.lock().expect("the icon").name = Some(icon_name);
                }
            }
            xdg_toplevel_icon_v1::Request::AddBuffer { buffer, scale } => {
                if self.immutable(resource) {
                    return;
                }
                let Ok((width, height)) =
                    with_buffer_contents(&buffer, |_, _, data| (data.width, data.height))
                else {
                    resource.post_error(
                        xdg_toplevel_icon_v1::Error::InvalidBuffer,
                        "the buffer is not in shared memory",
                    );
                    return;
                };
                if width != height {
                    resource.post_error(
                        xdg_toplevel_icon_v1::Error::InvalidBuffer,
                        format!("the buffer is {width}x{height}, not a square"),
                    );
                    return;
                }
                let mut building = self.building.lock().expect("the icon");
                building
                    .pictures
                    .retain(|&(_, held_scale, side)| (held_scale, side) != (scale, width));
                building.pictures.push((buffer, scale, width));
            }
            _ => {}
        }
    }
}
