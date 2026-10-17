//! What protocol objects and globals do with what clients ask of them,
//! decided by each object's user data instead of one handler per
//! interface.

use wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, backend::ClientId,
};

use crate::state::State;

/// The data of an object of interface `I`, which handles its requests.
pub trait Requests<I: Resource> {
    fn request(
        &self,
        state: &mut State,
        client: &Client,
        resource: &I,
        request: I::Request,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    );

    /// The object is gone, destroyed by its client or with it.
    fn destroyed(&self, _state: &mut State, _client: ClientId, _resource: &I) {}
}

/// The data of a global of interface `I`, which clients bind.
pub trait Binds<I: Resource> {
    fn bind(
        &self,
        state: &mut State,
        display: &DisplayHandle,
        client: &Client,
        resource: New<I>,
        data_init: &mut DataInit<'_, State>,
    );

    /// Whether `client` is told of the global.
    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl<I: Resource, Data: Requests<I>> Dispatch<I, Data> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &I,
        request: I::Request,
        data: &Data,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        data.request(state, client, resource, request, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, resource: &I, data: &Data) {
        data.destroyed(state, client, resource);
    }
}

impl<I: Resource, Data: Binds<I>> GlobalDispatch<I, Data> for State {
    fn bind(
        state: &mut Self,
        display: &DisplayHandle,
        client: &Client,
        resource: New<I>,
        data: &Data,
        data_init: &mut DataInit<'_, Self>,
    ) {
        data.bind(state, display, client, resource, data_init);
    }

    fn can_view(client: Client, data: &Data) -> bool {
        data.can_view(&client)
    }
}
