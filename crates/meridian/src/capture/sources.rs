//! ext-image-capture-source: what a capture is of, an output or a window,
//! named by an object a client makes from its `wl_output` or from its handle
//! in the toplevel list.

use crate::dispatch::{Binds, Requests};
use wayland_protocols::ext::image_capture_source::v1::server::{
    ext_foreign_toplevel_image_capture_source_manager_v1::{
        self, ExtForeignToplevelImageCaptureSourceManagerV1,
    },
    ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1},
    ext_output_image_capture_source_manager_v1::{self, ExtOutputImageCaptureSourceManagerV1},
};
use wayland_server::{Client, DataInit, DisplayHandle, New, Resource};

use super::Target;
use crate::outputs::Output;
use crate::{security::unsandboxed, state::State};

const VERSION: u32 = 1;

pub fn create_globals(display: &DisplayHandle) {
    display.create_global::<State, ExtOutputImageCaptureSourceManagerV1, _>(VERSION, Managers);
    display.create_global::<State, ExtForeignToplevelImageCaptureSourceManagerV1, _>(
        VERSION, Managers,
    );
}

#[derive(Debug)]
struct Source(Option<Target>);

pub fn target_of(source: &ExtImageCaptureSourceV1) -> Option<Target> {
    source.data::<Source>()?.0.clone()
}

#[derive(Debug)]
struct Managers;

impl Binds<ExtOutputImageCaptureSourceManagerV1> for Managers {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ExtOutputImageCaptureSourceManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Managers);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

impl Binds<ExtForeignToplevelImageCaptureSourceManagerV1> for Managers {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ExtForeignToplevelImageCaptureSourceManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Managers);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

impl Requests<ExtOutputImageCaptureSourceManagerV1> for Managers {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ExtOutputImageCaptureSourceManagerV1,
        request: ext_output_image_capture_source_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_output_image_capture_source_manager_v1::Request::CreateSource {
            source,
            output,
        } = request
        {
            let target =
                Output::from_resource(&output).map(|output| Target::Output(output.downgrade()));
            data_init.init(source, Source(target));
        }
    }
}

impl Requests<ExtForeignToplevelImageCaptureSourceManagerV1> for Managers {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ExtForeignToplevelImageCaptureSourceManagerV1,
        request: ext_foreign_toplevel_image_capture_source_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_foreign_toplevel_image_capture_source_manager_v1::Request::CreateSource {
            source,
            toplevel_handle,
        } = request
        {
            let target = state
                .toplevels
                .window_of(&toplevel_handle)
                .map(Target::Window);
            data_init.init(source, Source(target));
        }
    }
}

impl Requests<ExtImageCaptureSourceV1> for Source {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ExtImageCaptureSourceV1,
        _request: ext_image_capture_source_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}
