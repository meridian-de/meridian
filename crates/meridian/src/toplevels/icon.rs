//! xdg-toplevel-icon: the icon an app sets on a window of its, by a name
//! in the icon theme or as pictures of its own. The largest picture up to
//! [`MOST_ICON_SIDE`] is copied as the icon is set, so the window keeps it
//! however the client goes on with its buffers.

use std::sync::{Arc, Mutex, OnceLock};

use wayland_protocols::xdg::toplevel_icon::v1::server::{
    xdg_toplevel_icon_manager_v1::{self, XdgToplevelIconManagerV1},
    xdg_toplevel_icon_v1::{self, XdgToplevelIconV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource,
    protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
};

use crate::{
    compositor::{Cacheable, with_states},
    control::Image,
    dispatch::{Binds, Requests},
    state::State,
};

const VERSION: u32 = 1;
/// The largest side of a picture taken, 4 MiB of pixels: one is read
/// whole on the compositor's thread, and copied for each dock, at any
/// size its client gives. The dock draws icons far smaller.
const MOST_ICON_SIDE: i32 = 1024;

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
pub(crate) struct IconState(Option<Arc<ToplevelIcon>>);

impl Cacheable for IconState {
    fn commit(&mut self) -> Self {
        self.clone()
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

impl Binds<XdgToplevelIconManagerV1> for Icons {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XdgToplevelIconManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        // No size is asked for: the largest picture taken is the one shown.
        data_init.init(resource, Icons).done();
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl Requests<XdgToplevelIconManagerV1> for Icons {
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
                let Some(toplevel) = crate::xdg::Toplevel::from_object(&toplevel) else {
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
            .filter(|&&(_, _, side)| side <= MOST_ICON_SIDE)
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

impl Requests<XdgToplevelIconV1> for Icon {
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
                let Some((width, height)) =
                    crate::shm::buffer_of(&buffer).map(|shm| (shm.size().w, shm.size().h))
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
