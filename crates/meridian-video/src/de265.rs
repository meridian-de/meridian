//! H.265 on the CPU through libde265, for pictures and machines the GPU
//! decodes none of: the system's library, loaded when needed.

#![expect(
    unsafe_code,
    reason = "libde265 is loaded from a library of the system's"
)]

use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr::NonNull,
    sync::OnceLock,
};

const LIBRARY: &str = "libde265.so.0";
const WAITING_FOR_INPUT_DATA: c_int = 13;

#[derive(Debug, Clone, thiserror::Error)]
pub enum De265Error {
    #[error("cannot load {LIBRARY}: {0}")]
    Load(String),
    #[error("libde265 made no decoder")]
    NoDecoder,
    #[error("libde265 failed: {0}")]
    Decode(String),
}

type Context = c_void;
type Image = c_void;

struct Api {
    new_decoder: unsafe extern "C" fn() -> *mut Context,
    free_decoder: unsafe extern "C" fn(*mut Context) -> c_int,
    push_nal: unsafe extern "C" fn(*mut Context, *const c_void, c_int, i64, *mut c_void) -> c_int,
    flush_data: unsafe extern "C" fn(*mut Context) -> c_int,
    decode: unsafe extern "C" fn(*mut Context, *mut c_int) -> c_int,
    next_picture: unsafe extern "C" fn(*mut Context) -> *const Image,
    release_next_picture: unsafe extern "C" fn(*mut Context),
    is_ok: unsafe extern "C" fn(c_int) -> c_int,
    error_text: unsafe extern "C" fn(c_int) -> *const c_char,
    width: unsafe extern "C" fn(*const Image, c_int) -> c_int,
    height: unsafe extern "C" fn(*const Image, c_int) -> c_int,
    chroma_format: unsafe extern "C" fn(*const Image) -> c_int,
    bits_per_pixel: unsafe extern "C" fn(*const Image, c_int) -> c_int,
    plane: unsafe extern "C" fn(*const Image, c_int, *mut c_int) -> *const u8,
    colour: Option<ColourApi>,
    _library: libloading::Library,
}

struct ColourApi {
    full_range: unsafe extern "C" fn(*const Image) -> c_int,
    primaries: unsafe extern "C" fn(*const Image) -> c_int,
    transfer: unsafe extern "C" fn(*const Image) -> c_int,
    matrix: unsafe extern "C" fn(*const Image) -> c_int,
}

fn api() -> Result<&'static Api, De265Error> {
    static API: OnceLock<Result<Api, De265Error>> = OnceLock::new();
    API.get_or_init(load_api).as_ref().map_err(Clone::clone)
}

/// Loads libde265, as a sandbox that will open no more files must before
/// it decodes.
///
/// # Errors
/// When the library is not on this machine, or lacks what is called.
pub fn load() -> Result<(), De265Error> {
    api().map(|_| ())
}

fn load_api() -> Result<Api, De265Error> {
    let failed = |error: libloading::Error| De265Error::Load(error.to_string());
    // SAFETY: libde265's initialisers only set up its own tables.
    let library = unsafe { libloading::Library::new(LIBRARY) }.map_err(failed)?;
    // SAFETY: each name is libde265's function of the type it is read as,
    // as de265.h declares it since 1.0; the library outlives the pointers,
    // kept beside them.
    unsafe {
        // Initialized once for good, the tables libde265 shares between
        // its decoders are made neither again for each nor freed as each
        // goes.
        let init: unsafe extern "C" fn() -> c_int =
            *library.get(b"de265_init\0").map_err(failed)?;
        let colour = (|| {
            Ok::<_, libloading::Error>(ColourApi {
                full_range: *library.get(b"de265_get_image_full_range_flag\0")?,
                primaries: *library.get(b"de265_get_image_colour_primaries\0")?,
                transfer: *library.get(b"de265_get_image_transfer_characteristics\0")?,
                matrix: *library.get(b"de265_get_image_matrix_coefficients\0")?,
            })
        })()
        .ok();
        let api = Api {
            new_decoder: *library.get(b"de265_new_decoder\0").map_err(failed)?,
            free_decoder: *library.get(b"de265_free_decoder\0").map_err(failed)?,
            push_nal: *library.get(b"de265_push_NAL\0").map_err(failed)?,
            flush_data: *library.get(b"de265_flush_data\0").map_err(failed)?,
            decode: *library.get(b"de265_decode\0").map_err(failed)?,
            next_picture: *library.get(b"de265_get_next_picture\0").map_err(failed)?,
            release_next_picture: *library
                .get(b"de265_release_next_picture\0")
                .map_err(failed)?,
            is_ok: *library.get(b"de265_isOK\0").map_err(failed)?,
            error_text: *library.get(b"de265_get_error_text\0").map_err(failed)?,
            width: *library.get(b"de265_get_image_width\0").map_err(failed)?,
            height: *library.get(b"de265_get_image_height\0").map_err(failed)?,
            chroma_format: *library.get(b"de265_get_chroma_format\0").map_err(failed)?,
            bits_per_pixel: *library.get(b"de265_get_bits_per_pixel\0").map_err(failed)?,
            plane: *library.get(b"de265_get_image_plane\0").map_err(failed)?,
            colour,
            _library: library,
        };
        api.checked(init())?;
        Ok(api)
    }
}

impl Api {
    fn checked(&self, error: c_int) -> Result<(), De265Error> {
        // SAFETY: both take any number.
        if unsafe { (self.is_ok)(error) } != 0 {
            return Ok(());
        }
        // SAFETY: as above; the text is static.
        let text = unsafe { CStr::from_ptr((self.error_text)(error)) };
        Err(De265Error::Decode(text.to_string_lossy().into_owned()))
    }
}

/// An H.265 decoder on the thread it is called on, starting no threads
/// of its own.
pub struct De265 {
    api: &'static Api,
    context: NonNull<Context>,
}

impl De265 {
    /// # Errors
    /// When libde265 cannot be loaded or makes no decoder.
    pub fn new() -> Result<Self, De265Error> {
        let api = api()?;
        // SAFETY: a decoder made is freed when this is dropped.
        let context = NonNull::new(unsafe { (api.new_decoder)() }).ok_or(De265Error::NoDecoder)?;
        Ok(Self { api, context })
    }

    /// Takes one NAL unit, without its start code or length.
    ///
    /// # Errors
    /// When the unit is too long to tell libde265 or it refuses it.
    pub fn push(&mut self, unit: &[u8]) -> Result<(), De265Error> {
        let length = c_int::try_from(unit.len())
            .map_err(|_| De265Error::Decode(format!("a unit of {} bytes", unit.len())))?;
        // SAFETY: libde265 copies the unit before it returns.
        let pushed = unsafe {
            (self.api.push_nal)(
                self.context.as_ptr(),
                unit.as_ptr().cast(),
                length,
                0,
                std::ptr::null_mut(),
            )
        };
        self.api.checked(pushed)
    }

    /// Has the units taken decoded through to the last, which no more
    /// follow.
    ///
    /// # Errors
    /// When libde265 refuses.
    pub fn flush(&mut self) -> Result<(), De265Error> {
        // SAFETY: the context is this one's.
        let flushed = unsafe { (self.api.flush_data)(self.context.as_ptr()) };
        self.api.checked(flushed)
    }

    /// Decodes until the next picture is out; none once what was taken is
    /// decoded and no picture came of it.
    ///
    /// # Errors
    /// When the stream cannot be decoded.
    pub fn picture(&mut self) -> Result<Option<De265Picture<'_>>, De265Error> {
        let mut more = 1;
        loop {
            // SAFETY: the context is this one's; a picture it hands out is
            // released before the next is asked for, the one returned
            // borrowing this.
            let image = unsafe { (self.api.next_picture)(self.context.as_ptr()) };
            if let Some(image) = NonNull::new(image.cast_mut()) {
                return Ok(Some(De265Picture {
                    decoder: self,
                    image,
                }));
            }
            if more == 0 {
                return Ok(None);
            }
            // SAFETY: as above.
            let decoded = unsafe { (self.api.decode)(self.context.as_ptr(), &raw mut more) };
            if decoded == WAITING_FOR_INPUT_DATA {
                more = 0;
            } else {
                self.api.checked(decoded)?;
            }
        }
    }
}

impl Drop for De265 {
    fn drop(&mut self) {
        // SAFETY: the context is this one's and no picture of it is held.
        unsafe { (self.api.free_decoder)(self.context.as_ptr()) };
    }
}

/// How a picture's samples are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chroma {
    Mono,
    /// Half as wide and half as high.
    Half,
    /// Half as wide.
    HalfWidth,
    Full,
}

/// What a stream says of its colors, as H.273 numbers them; 2 is
/// unspecified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colour {
    pub primaries: u8,
    pub transfer: u8,
    pub matrix: u8,
    pub full_range: bool,
}

impl Default for Colour {
    fn default() -> Self {
        Self {
            primaries: 2,
            transfer: 2,
            matrix: 2,
            full_range: false,
        }
    }
}

/// A picture decoded, held by its decoder until it is dropped.
pub struct De265Picture<'a> {
    decoder: &'a mut De265,
    image: NonNull<Image>,
}

impl De265Picture<'_> {
    fn image(&self) -> *const Image {
        self.image.as_ptr()
    }

    /// The width and height of plane `plane`: 0 luma, 1 and 2 chroma.
    pub fn size(&self, plane: u8) -> (u32, u32) {
        let api = self.decoder.api;
        let channel = c_int::from(plane);
        // SAFETY: the image is held, and both take any channel.
        let (width, height) = unsafe {
            (
                (api.width)(self.image(), channel),
                (api.height)(self.image(), channel),
            )
        };
        (
            u32::try_from(width).unwrap_or(0),
            u32::try_from(height).unwrap_or(0),
        )
    }

    pub fn chroma(&self) -> Chroma {
        // SAFETY: the image is held.
        match unsafe { (self.decoder.api.chroma_format)(self.image()) } {
            0 => Chroma::Mono,
            1 => Chroma::Half,
            2 => Chroma::HalfWidth,
            _ => Chroma::Full,
        }
    }

    /// Bits a sample of plane `plane` takes; past 8 each is held in two
    /// bytes, low first.
    pub fn depth(&self, plane: u8) -> u8 {
        // SAFETY: the image is held.
        let bits = unsafe { (self.decoder.api.bits_per_pixel)(self.image(), c_int::from(plane)) };
        u8::try_from(bits).unwrap_or(0)
    }

    /// The samples of plane `plane`, row after row, and the bytes from one
    /// row's start to the next.
    pub fn plane(&self, plane: u8) -> (&[u8], usize) {
        let mut stride = 0;
        // SAFETY: the image is held; libde265 keeps a plane of `stride`
        // bytes a row, as high as the plane, until it is released.
        unsafe {
            let samples =
                (self.decoder.api.plane)(self.image(), c_int::from(plane), &raw mut stride);
            let stride = usize::try_from(stride).unwrap_or(0);
            let rows = self.size(plane).1 as usize;
            if samples.is_null() || stride == 0 {
                return (&[], 0);
            }
            (std::slice::from_raw_parts(samples, stride * rows), stride)
        }
    }

    pub fn colour(&self) -> Colour {
        let Some(colour) = &self.decoder.api.colour else {
            return Colour::default();
        };
        let number = |read: unsafe extern "C" fn(*const Image) -> c_int| {
            // SAFETY: the image is held.
            u8::try_from(unsafe { read(self.image()) }).unwrap_or(2)
        };
        Colour {
            primaries: number(colour.primaries),
            transfer: number(colour.transfer),
            matrix: number(colour.matrix),
            full_range: number(colour.full_range) != 0,
        }
    }
}

impl Drop for De265Picture<'_> {
    fn drop(&mut self) {
        // SAFETY: the picture released is the next one, this.
        unsafe { (self.decoder.api.release_next_picture)(self.decoder.context.as_ptr()) };
    }
}
