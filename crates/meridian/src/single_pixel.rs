//! single-pixel-buffer: buffers of one color, shown at a size of their
//! client's choosing.

use smithay::{
    reexports::{
        wayland_protocols::wp::single_pixel_buffer::v1::server::wp_single_pixel_buffer_manager_v1::{
            self, WpSinglePixelBufferManagerV1,
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource,
            protocol::wl_buffer::{self, WlBuffer},
        },
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::state::State;

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpSinglePixelBufferManagerV1, _>(VERSION, Manager);
}

#[derive(Debug)]
struct Pixel([u32; 4]);

/// The color of a single-pixel buffer, premultiplied, from 0 to 1.
pub fn pixel_of(buffer: &WlBuffer) -> Option<[f32; 4]> {
    let Pixel(channels) = buffer.data::<Pixel>()?;
    Some(channels.map(|channel| (f64::from(channel) / f64::from(u32::MAX)) as f32))
}

#[derive(Debug)]
struct Manager;

impl GlobalDispatch2<WpSinglePixelBufferManagerV1, State> for Manager {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpSinglePixelBufferManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

impl Dispatch2<WpSinglePixelBufferManagerV1, State> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpSinglePixelBufferManagerV1,
        request: wp_single_pixel_buffer_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let wp_single_pixel_buffer_manager_v1::Request::CreateU32RgbaBuffer { id, r, g, b, a } =
            request
        {
            data_init.init(id, Pixel([r, g, b, a]));
        }
    }
}

impl Dispatch2<WlBuffer, State> for Pixel {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WlBuffer,
        _request: wl_buffer::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}
