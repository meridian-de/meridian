//! AV1 on the CPU through dav1d, for pictures and machines the GPU decodes
//! none of: the system's library, loaded when needed.
//!
//! Only the start of dav1d's structures is read and written, the part
//! that is the same in every version since 1.0; each is held in room to
//! spare for what later versions add after it.

#![expect(unsafe_code, reason = "dav1d is loaded from a library of the system's")]

use std::{
    ffi::{c_int, c_void},
    ptr::NonNull,
    sync::OnceLock,
};

use crate::planes::{Chroma, Colour, Plane, Planes, Siting};

const LIBRARIES: [&str; 2] = ["libdav1d.so.7", "libdav1d.so.6"];
/// What dav1d answers, -EAGAIN, while it holds bytes it cannot take yet,
/// or has no picture to hand out.
const AGAIN: c_int = -11;

#[derive(Debug, Clone, thiserror::Error)]
pub enum Dav1dError {
    #[error("cannot load dav1d: {0}")]
    Load(String),
    #[error("dav1d failed with error {0}")]
    Decode(c_int),
    #[error("{0} bytes are too many for dav1d")]
    TooLong(usize),
    #[error("dav1d decoded no picture")]
    NoPicture,
}

type Context = c_void;

#[repr(C, align(8))]
struct Settings {
    n_threads: c_int,
    max_frame_delay: c_int,
    _between: [u8; 48],
    logger_callback: *mut c_void,
    _rest: [u8; 256],
}

#[repr(C, align(8))]
struct Data {
    _data: *const u8,
    size: usize,
    _rest: [u8; 256],
}

#[repr(C, align(8))]
struct Picture {
    sequence: *const Sequence,
    _frame: *const c_void,
    data: [*mut u8; 3],
    stride: [isize; 2],
    width: c_int,
    height: c_int,
    layout: c_int,
    bits: c_int,
    _rest: [u8; 1024],
}

#[repr(C)]
struct Sequence {
    _before: [c_int; 4],
    primaries: c_int,
    transfer: c_int,
    matrix: c_int,
    chroma_position: c_int,
    _depth: u8,
    full_range: u8,
}

const VERTICAL: c_int = 1;
const COLOCATED: c_int = 2;

struct Api {
    default_settings: unsafe extern "C" fn(*mut Settings),
    open: unsafe extern "C" fn(*mut *mut Context, *const Settings) -> c_int,
    close: unsafe extern "C" fn(*mut *mut Context),
    data_create: unsafe extern "C" fn(*mut Data, usize) -> *mut u8,
    data_unref: unsafe extern "C" fn(*mut Data),
    send_data: unsafe extern "C" fn(*mut Context, *mut Data) -> c_int,
    get_picture: unsafe extern "C" fn(*mut Context, *mut Picture) -> c_int,
    picture_unref: unsafe extern "C" fn(*mut Picture),
    _library: libloading::Library,
}

fn api() -> Result<&'static Api, Dav1dError> {
    static API: OnceLock<Result<Api, Dav1dError>> = OnceLock::new();
    API.get_or_init(load_api).as_ref().map_err(Clone::clone)
}

/// Loads dav1d, as a sandbox that will open no more files must before it
/// decodes.
///
/// # Errors
/// When the library is not on this machine, or lacks what is called.
pub fn load() -> Result<(), Dav1dError> {
    api().map(|_| ())
}

fn load_api() -> Result<Api, Dav1dError> {
    let failed = |error: libloading::Error| Dav1dError::Load(error.to_string());
    let mut tried = Vec::new();
    let library = LIBRARIES
        .iter()
        // SAFETY: dav1d's initialisers set up nothing but its own tables.
        .find_map(|name| match unsafe { libloading::Library::new(name) } {
            Ok(library) => Some(library),
            Err(error) => {
                tried.push(error.to_string());
                None
            }
        })
        .ok_or_else(|| Dav1dError::Load(tried.join("; ")))?;
    // SAFETY: each name is dav1d's function of the type it is read as, as
    // dav1d.h, data.h and picture.h declare it since 1.0, its structures
    // read only as far as they are the same in each; the library outlives
    // the pointers, kept beside them.
    unsafe {
        Ok(Api {
            default_settings: *library.get(b"dav1d_default_settings\0").map_err(failed)?,
            open: *library.get(b"dav1d_open\0").map_err(failed)?,
            close: *library.get(b"dav1d_close\0").map_err(failed)?,
            data_create: *library.get(b"dav1d_data_create\0").map_err(failed)?,
            data_unref: *library.get(b"dav1d_data_unref\0").map_err(failed)?,
            send_data: *library.get(b"dav1d_send_data\0").map_err(failed)?,
            get_picture: *library.get(b"dav1d_get_picture\0").map_err(failed)?,
            picture_unref: *library.get(b"dav1d_picture_unref\0").map_err(failed)?,
            _library: library,
        })
    }
}

/// An AV1 decoder that hands out each picture as soon as it is decoded,
/// on as many as the threads it is made with.
pub struct Dav1d {
    api: &'static Api,
    context: NonNull<Context>,
}

impl Dav1d {
    /// # Errors
    /// When dav1d cannot be loaded or makes no decoder.
    pub fn new(threads: usize) -> Result<Self, Dav1dError> {
        let api = api()?;
        // SAFETY: zeroed, the room is filled in by dav1d itself.
        let mut settings: Settings = unsafe { std::mem::zeroed() };
        // SAFETY: the room holds a whole Dav1dSettings.
        unsafe { (api.default_settings)(&raw mut settings) };
        settings.n_threads = c_int::try_from(threads.max(1)).unwrap_or(c_int::MAX);
        settings.max_frame_delay = 1;
        // What goes wrong is told by the error returned, not printed.
        settings.logger_callback = std::ptr::null_mut();
        let mut context = std::ptr::null_mut();
        // SAFETY: the settings are whole; a context made is closed when
        // this is dropped.
        let opened = unsafe { (api.open)(&raw mut context, &raw const settings) };
        if opened < 0 {
            return Err(Dav1dError::Decode(opened));
        }
        let context = NonNull::new(context).ok_or(Dav1dError::Decode(opened))?;
        Ok(Self { api, context })
    }

    /// Decodes `coded`, the OBUs of one picture, and hands the picture out.
    ///
    /// # Errors
    /// When the picture cannot be decoded or comes to none.
    pub fn decode(&mut self, coded: &[u8]) -> Result<Dav1dPicture<'_>, Dav1dError> {
        let api = self.api;
        let context = self.context.as_ptr();
        // SAFETY: zeroed is an empty Dav1dData.
        let mut data: Data = unsafe { std::mem::zeroed() };
        // SAFETY: dav1d makes room for the bytes, which are copied in; the
        // data is let go of below whatever becomes of it.
        unsafe {
            let room = (api.data_create)(&raw mut data, coded.len());
            if room.is_null() {
                return Err(Dav1dError::TooLong(coded.len()));
            }
            std::ptr::copy_nonoverlapping(coded.as_ptr(), room, coded.len());
        }
        // SAFETY: zeroed is an empty Dav1dPicture.
        let mut picture: Box<Picture> = Box::new(unsafe { std::mem::zeroed() });
        let mut drained = false;
        let got = loop {
            if data.size > 0 {
                // SAFETY: the context and data are this one's.
                let sent = unsafe { (api.send_data)(context, &raw mut data) };
                if sent < 0 && sent != AGAIN {
                    break Err(Dav1dError::Decode(sent));
                }
            }
            // SAFETY: as above; a picture got is held by the one returned.
            match unsafe { (api.get_picture)(context, &raw mut *picture) } {
                0 => break Ok(()),
                AGAIN if data.size > 0 => {}
                // Asked once more with every byte taken, dav1d hands out
                // what it still holds.
                AGAIN if !drained => drained = true,
                AGAIN => break Err(Dav1dError::NoPicture),
                failed => break Err(Dav1dError::Decode(failed)),
            }
        };
        // SAFETY: what dav1d did not take is let go of; an empty one is
        // left as it is.
        unsafe { (api.data_unref)(&raw mut data) };
        got?;
        Ok(Dav1dPicture {
            decoder: self,
            picture,
        })
    }
}

impl Drop for Dav1d {
    fn drop(&mut self) {
        let mut context = self.context.as_ptr();
        // SAFETY: the context is this one's and no picture of it is held.
        unsafe { (self.api.close)(&raw mut context) };
    }
}

/// A picture decoded, held until it is dropped.
pub struct Dav1dPicture<'a> {
    decoder: &'a mut Dav1d,
    picture: Box<Picture>,
}

impl Dav1dPicture<'_> {
    /// Its planes, held until it is dropped.
    pub fn planes(&self) -> Planes<'_> {
        let picture = &*self.picture;
        let (width, height) = (
            u32::try_from(picture.width).unwrap_or(0),
            u32::try_from(picture.height).unwrap_or(0),
        );
        let layout = match picture.layout {
            0 => Chroma::Mono,
            1 => Chroma::Half,
            2 => Chroma::HalfWidth,
            _ => Chroma::Full,
        };
        let (chroma_width, chroma_height) = match layout {
            Chroma::Half => (width.div_ceil(2), height.div_ceil(2)),
            Chroma::HalfWidth => (width.div_ceil(2), height),
            _ => (width, height),
        };
        let stride = |at: usize| usize::try_from(picture.stride[at]).unwrap_or(0);
        // SAFETY: dav1d keeps each plane, as many rows as it is high of
        // its stride, until the picture is let go of.
        let plane = |at: usize, stride: usize, width: u32, height: u32| unsafe {
            Plane::of(picture.data[at], stride, width, height)
        };
        // SAFETY: a picture handed out has its sequence header, kept as
        // long as it is.
        let sequence = unsafe { picture.sequence.as_ref() };
        let colour = sequence.map_or_else(Colour::default, |sequence| {
            let number = |number: c_int| u8::try_from(number).unwrap_or(2);
            Colour {
                primaries: number(sequence.primaries),
                transfer: number(sequence.transfer),
                matrix: number(sequence.matrix),
                full_range: sequence.full_range != 0,
            }
        });
        Planes {
            luma: plane(0, stride(0), width, height),
            chroma: (layout != Chroma::Mono).then(|| {
                [
                    plane(1, stride(1), chroma_width, chroma_height),
                    plane(2, stride(1), chroma_width, chroma_height),
                ]
            }),
            layout,
            depth: u8::try_from(picture.bits).unwrap_or(0),
            // Where AV1 does not say, as pictures are made: centered.
            siting: match sequence.map(|sequence| sequence.chroma_position) {
                Some(VERTICAL) => Siting::Left,
                Some(COLOCATED) => Siting::TopLeft,
                _ => Siting::Centre,
            },
            colour,
        }
    }
}

impl Drop for Dav1dPicture<'_> {
    fn drop(&mut self) {
        // SAFETY: the picture is the decoder's, let go of once.
        unsafe { (self.decoder.api.picture_unref)(&raw mut *self.picture) };
    }
}
