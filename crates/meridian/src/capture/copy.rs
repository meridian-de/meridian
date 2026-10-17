//! The objects of ext-image-copy-capture as clients hold them: sessions
//! asked of the manager, a frame at a time asked of a session, and what a
//! frame may be asked before its capture and not after.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use smithay::{
    reexports::{
        wayland_protocols::ext::image_copy_capture::v1::server::{
            ext_image_copy_capture_cursor_session_v1::{self, ExtImageCopyCaptureCursorSessionV1},
            ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
            ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1, Options},
            ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, WEnum, Weak, backend::ClientId,
            protocol::wl_buffer::WlBuffer,
        },
    },
    utils::{Buffer as BufferCoords, Rectangle, Transform},
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::sources::target_of;
use crate::{security::unsandboxed, state::State};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ExtImageCopyCaptureManagerV1, _>(VERSION, ManagerGlobal);
}

/// What a session's frames show.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// The source's picture, with the cursor in it or not.
    Picture { cursor: bool },
    /// The cursor's own image, for the cursor session it was got from.
    Cursor(ExtImageCopyCaptureCursorSessionV1),
}

/// A frame whose capture was asked for, until it is told it is ready or
/// failed.
#[derive(Debug)]
pub struct Asked {
    frame: ExtImageCopyCaptureFrameV1,
    pub buffer: WlBuffer,
    told: bool,
}

impl Asked {
    pub fn frame(&self) -> &ExtImageCopyCaptureFrameV1 {
        &self.frame
    }

    pub fn ready(
        mut self,
        transform: Transform,
        damage: &[Rectangle<i32, BufferCoords>],
        presented: Duration,
    ) {
        self.frame.transform(transform.into());
        for rect in damage {
            self.frame
                .damage(rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
        }
        let seconds = presented.as_secs();
        self.frame.presentation_time(
            (seconds >> 32) as u32,
            seconds as u32,
            presented.subsec_nanos(),
        );
        self.frame.ready();
        self.told = true;
    }

    pub fn fail(mut self, reason: FailureReason) {
        self.frame.failed(reason);
        self.told = true;
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if !self.told {
            self.frame.failed(FailureReason::Unknown);
        }
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ExtImageCopyCaptureManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ExtImageCopyCaptureManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<ExtImageCopyCaptureManagerV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ExtImageCopyCaptureManagerV1,
        request: ext_image_copy_capture_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use ext_image_copy_capture_manager_v1::Request;
        match request {
            Request::CreateSession {
                session,
                source,
                options,
            } => {
                let session = data_init.init(session, SessionData::default());
                let WEnum::Value(options) = options else {
                    resource.post_error(
                        ext_image_copy_capture_manager_v1::Error::InvalidOption,
                        "the options hold an unknown one",
                    );
                    return;
                };
                let cursor = options.contains(Options::PaintCursors);
                state.start_capture(session, target_of(&source), Kind::Picture { cursor });
            }
            Request::CreatePointerCursorSession {
                session, source, ..
            } => {
                // Meridian has one seat, whose pointer every wl_pointer is.
                let session = data_init.init(session, CursorData::default());
                state.follow_cursor_for(session, target_of(&source));
            }
            _ => {}
        }
    }
}

#[derive(Debug, Default)]
struct SessionData {
    frame: Mutex<Option<Weak<ExtImageCopyCaptureFrameV1>>>,
}

impl Dispatch2<ExtImageCopyCaptureSessionV1, State> for SessionData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &ExtImageCopyCaptureSessionV1,
        request: ext_image_copy_capture_session_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_image_copy_capture_session_v1::Request::CreateFrame { frame } = request {
            let frame = data_init.init(
                frame,
                FrameData {
                    session: resource.downgrade(),
                    asked: Mutex::default(),
                },
            );
            let mut current = self.frame.lock().expect("the session's frame");
            if current
                .as_ref()
                .is_some_and(|frame| frame.upgrade().is_ok())
            {
                resource.post_error(
                    ext_image_copy_capture_session_v1::Error::DuplicateFrame,
                    "the session's last frame is still there",
                );
                return;
            }
            *current = Some(frame.downgrade());
        }
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &ExtImageCopyCaptureSessionV1,
    ) {
        state.capture_ended(resource);
    }
}

#[derive(Debug, Default)]
struct CursorData {
    got_session: AtomicBool,
}

impl Dispatch2<ExtImageCopyCaptureCursorSessionV1, State> for CursorData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ExtImageCopyCaptureCursorSessionV1,
        request: ext_image_copy_capture_cursor_session_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_image_copy_capture_cursor_session_v1::Request::GetCaptureSession { session } =
            request
        {
            let session = data_init.init(session, SessionData::default());
            if self.got_session.swap(true, Ordering::Relaxed) {
                resource.post_error(
                    ext_image_copy_capture_cursor_session_v1::Error::DuplicateSession,
                    "the cursor session has its capture session",
                );
                return;
            }
            let target = state.followed_cursor_target(resource);
            state.start_capture(session, target, Kind::Cursor(resource.clone()));
        }
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &ExtImageCopyCaptureCursorSessionV1,
    ) {
        state.cursor_unfollowed(resource);
    }
}

#[derive(Debug)]
struct FrameData {
    session: Weak<ExtImageCopyCaptureSessionV1>,
    asked: Mutex<Frame>,
}

#[derive(Debug, Default)]
struct Frame {
    buffer: Option<WlBuffer>,
    captured: bool,
}

impl Dispatch2<ExtImageCopyCaptureFrameV1, State> for FrameData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ExtImageCopyCaptureFrameV1,
        request: ext_image_copy_capture_frame_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use ext_image_copy_capture_frame_v1::{Error, Request};
        let mut frame = self.asked.lock().expect("the frame's buffer");
        if frame.captured && !matches!(request, Request::Destroy) {
            resource.post_error(Error::AlreadyCaptured, "the frame was captured already");
            return;
        }
        match request {
            Request::AttachBuffer { buffer } => frame.buffer = Some(buffer),
            // Every capture draws the whole buffer, which covers any damage
            // the client tells of, so its damage is only checked.
            Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } => {
                if x < 0 || y < 0 || width <= 0 || height <= 0 {
                    resource.post_error(
                        Error::InvalidBufferDamage,
                        format!("damage {width}x{height} at {x},{y}"),
                    );
                }
            }
            Request::Capture => {
                let Some(buffer) = frame.buffer.clone() else {
                    resource.post_error(Error::NoBuffer, "no buffer to capture into");
                    return;
                };
                frame.captured = true;
                drop(frame);
                let asked = Asked {
                    frame: resource.clone(),
                    buffer,
                    told: false,
                };
                match self.session.upgrade() {
                    Ok(session) => state.capture(&session, asked),
                    Err(_) => asked.fail(FailureReason::Stopped),
                }
            }
            _ => {}
        }
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &ExtImageCopyCaptureFrameV1,
    ) {
        state.frame_dropped(resource);
    }
}
