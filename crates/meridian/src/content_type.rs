//! content-type: what a surface says it shows, still pictures, a video or
//! a game.

use smithay::{
    reexports::{
        wayland_protocols::wp::content_type::v1::server::{
            wp_content_type_manager_v1::{self, WpContentTypeManagerV1},
            wp_content_type_v1::{self, Type, WpContentTypeV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, WEnum, protocol::wl_surface::WlSurface,
        },
    },
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{Cacheable, with_states},
    },
};

use crate::{extension::attach, state::State};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpContentTypeManagerV1, _>(VERSION, Manager);
}

#[derive(Debug, Clone, Copy)]
struct Content(Type);

impl Default for Content {
    fn default() -> Self {
        Self(Type::None)
    }
}

impl Cacheable for Content {
    fn commit(&mut self, _display: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _display: &DisplayHandle) {
        *into = self;
    }
}

/// What the surface says it shows.
pub fn content_of(surface: &WlSurface) -> Type {
    with_states(surface, |states| {
        states.cached_state.get::<Content>().current().0
    })
}

/// How a window's info names what it shows.
pub fn name(content: Type) -> &'static str {
    match content {
        Type::Photo => "photo",
        Type::Video => "video",
        Type::Game => "game",
        _ => "none",
    }
}

#[derive(Debug)]
struct Manager;

impl GlobalDispatch2<WpContentTypeManagerV1, State> for Manager {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpContentTypeManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

impl Dispatch2<WpContentTypeManagerV1, State> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpContentTypeManagerV1,
        request: wp_content_type_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_content_type_manager_v1::Request::GetSurfaceContentType { id, surface } = request
        else {
            return;
        };
        let object = data_init.init(id, Marking(surface.clone()));
        if !attach(&surface, &object) {
            resource.post_error(
                wp_content_type_manager_v1::Error::AlreadyConstructed,
                "the surface has a content type object",
            );
        }
    }
}

#[derive(Debug)]
struct Marking(WlSurface);

impl Marking {
    fn set(&self, content: Type) {
        if self.0.is_alive() {
            with_states(&self.0, |states| {
                states.cached_state.get::<Content>().pending().0 = content;
            });
        }
    }
}

impl Dispatch2<WpContentTypeV1, State> for Marking {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpContentTypeV1,
        request: wp_content_type_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wp_content_type_v1::Request::SetContentType {
                content_type: WEnum::Value(content),
            } => self.set(content),
            // The surface shows nothing in particular from its next commit.
            wp_content_type_v1::Request::Destroy => self.set(Type::None),
            _ => {}
        }
    }
}
