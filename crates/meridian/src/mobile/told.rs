//! Telling the shell's parts which display is in the Mobile layout, so that
//! the bar, the dock, the keys and Settings change on the same frame as the
//! windows, by Meridian's word rather than each working it out from the
//! settings and the displays' names.

use wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId};

use crate::{
    dispatch::{Binds, Requests},
    protocols::layout::meridian_layout_v1::{self, MeridianLayoutV1},
    security::unsandboxed,
    state::State,
};

const VERSION: u32 = 1;

/// Who is told, and what they were told last.
#[derive(Debug, Default)]
pub struct Told {
    bound: Vec<MeridianLayoutV1>,
    mobile: String,
}

impl Told {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, MeridianLayoutV1, _>(VERSION, Global);
        Self::default()
    }
}

impl State {
    pub(crate) fn tell_mobile_output(&mut self) {
        let mobile = self
            .mobile_output()
            .map(|output| output.name())
            .unwrap_or_default();
        if self.mobile_told.mobile == mobile {
            return;
        }
        for bound in &self.mobile_told.bound {
            bound.mobile(mobile.clone());
        }
        self.mobile_told.mobile = mobile;
    }
}

#[derive(Debug)]
struct Global;

impl Binds<MeridianLayoutV1> for Global {
    fn bind(
        &self,
        state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianLayoutV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let bound = data_init.init(resource, Bound);
        bound.mobile(state.mobile_told.mobile.clone());
        state.mobile_told.bound.push(bound);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Bound;

impl Requests<MeridianLayoutV1> for Bound {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &MeridianLayoutV1,
        request: meridian_layout_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let meridian_layout_v1::Request::Destroy = request else {
            return;
        };
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianLayoutV1) {
        state
            .mobile_told
            .bound
            .retain(|bound| bound.id() != resource.id());
    }
}
