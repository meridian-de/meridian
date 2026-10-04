//! Pictures copied out of the compositor once, as textures GTK can draw.

use futures_channel::mpsc;
use futures_util::StreamExt;
use meridian_capture::{Buffer, CaptureError, Constraints, Picture};
use wayland_client::{WEnum, protocol::wl_output::Transform};
use wayland_protocols::ext::{
    image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1,
        ext_image_copy_capture_manager_v1::Options,
        ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
    },
};

use crate::wayland::{Sink, Wayland};

/// Copies what `source` shows once, with the cursor when `cursor`.
pub async fn capture(
    wayland: &Wayland,
    source: &ExtImageCaptureSourceV1,
    cursor: bool,
) -> Result<Picture, CaptureError> {
    let (sink, mut heard) = Sink::channel();
    let options = if cursor {
        Options::PaintCursors
    } else {
        Options::empty()
    };
    let session = wayland
        .globals
        .copy
        .create_session(source, options, &wayland.handle(), sink);
    wayland.flush();
    let picture = copy(wayland, &session, &mut heard).await;
    session.destroy();
    wayland.flush();
    picture
}

async fn copy(
    wayland: &Wayland,
    session: &ExtImageCopyCaptureSessionV1,
    heard: &mut mpsc::UnboundedReceiver<ext_image_copy_capture_session_v1::Event>,
) -> Result<Picture, CaptureError> {
    let constraints = heard_constraints(heard).await?;
    let handle = wayland.handle();
    let gpu = wayland
        .globals
        .dmabuf
        .as_ref()
        .and_then(|dmabuf| Buffer::gpu(dmabuf, &constraints, &handle));
    let buffer = match gpu {
        Some(buffer) => buffer,
        None => Buffer::shared(&wayland.globals.shm, &constraints, &handle)?,
    };

    let (sink, mut heard) = Sink::channel();
    let frame = session.create_frame(&wayland.handle(), sink);
    frame.attach_buffer(&buffer.proxy);
    frame.damage_buffer(0, 0, buffer.width, buffer.height);
    frame.capture();
    wayland.flush();
    let mut transform = Transform::Normal;
    let outcome = loop {
        match heard.next().await {
            Some(ext_image_copy_capture_frame_v1::Event::Transform {
                transform: WEnum::Value(turned),
            }) => transform = turned,
            Some(ext_image_copy_capture_frame_v1::Event::Ready) => break Ok(()),
            Some(ext_image_copy_capture_frame_v1::Event::Failed { reason }) => {
                break Err(CaptureError::Failed(reason));
            }
            Some(_) => {}
            None => break Err(CaptureError::Gone),
        }
    };
    frame.destroy();
    outcome?;
    Ok(Picture {
        texture: buffer.texture()?,
        transform,
    })
}

async fn heard_constraints(
    heard: &mut mpsc::UnboundedReceiver<ext_image_copy_capture_session_v1::Event>,
) -> Result<Constraints, CaptureError> {
    let mut constraints = Constraints::default();
    loop {
        let event = heard.next().await.ok_or(CaptureError::SourceGone)?;
        if let Some(done) = constraints.hear(event) {
            return done.map(|()| constraints);
        }
    }
}
