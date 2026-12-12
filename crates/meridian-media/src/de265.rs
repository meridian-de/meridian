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

use crate::planes::{Chroma, Colour, Plane, Planes, Siting};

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
    peek_next_picture: unsafe extern "C" fn(*mut Context) -> *const Image,
    release_next_picture: unsafe extern "C" fn(*mut Context),
    is_ok: unsafe extern "C" fn(c_int) -> c_int,
    error_text: unsafe extern "C" fn(c_int) -> *const c_char,
    width: unsafe extern "C" fn(*const Image, c_int) -> c_int,
    height: unsafe extern "C" fn(*const Image, c_int) -> c_int,
    chroma_format: unsafe extern "C" fn(*const Image) -> c_int,
    bits_per_pixel: unsafe extern "C" fn(*const Image, c_int) -> c_int,
    plane: unsafe extern "C" fn(*const Image, c_int, *mut c_int) -> *const u8,
    pts: unsafe extern "C" fn(*const Image) -> i64,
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

/// Whether `libde265.so.0` can be loaded on this machine.
pub fn available() -> bool {
    load().is_ok()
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
            peek_next_picture: *library.get(b"de265_peek_next_picture\0").map_err(failed)?,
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
            pts: *library.get(b"de265_get_image_PTS\0").map_err(failed)?,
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
        self.push_pts(unit, 0)
    }

    /// Takes one NAL unit with a presentation timestamp carried through to
    /// [`De265Picture::pts`].
    ///
    /// # Errors
    /// When the unit is too long to tell libde265 or it refuses it.
    pub fn push_pts(&mut self, unit: &[u8], pts: i64) -> Result<(), De265Error> {
        let length = c_int::try_from(unit.len())
            .map_err(|_| De265Error::Decode(format!("a unit of {} bytes", unit.len())))?;
        // SAFETY: libde265 copies the unit before it returns.
        let pushed = unsafe {
            (self.api.push_nal)(
                self.context.as_ptr(),
                unit.as_ptr().cast(),
                length,
                pts,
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
            // SAFETY: the context is this one's; peeking keeps the head image
            // alive until `De265Picture::drop` releases it before another call.
            let image = unsafe { (self.api.peek_next_picture)(self.context.as_ptr()) };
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

/// A picture decoded, held by its decoder until it is dropped.
pub struct De265Picture<'a> {
    decoder: &'a mut De265,
    image: NonNull<Image>,
}

impl De265Picture<'_> {
    fn image(&self) -> *const Image {
        self.image.as_ptr()
    }

    /// Presentation timestamp pushed with the NAL unit that produced this picture.
    pub fn pts(&self) -> i64 {
        // SAFETY: the image is held until this picture is dropped.
        unsafe { (self.decoder.api.pts)(self.image()) }
    }

    /// Its planes, held until it is dropped.
    pub fn planes(&self) -> Planes<'_> {
        let api = self.decoder.api;
        let image = self.image();
        let plane = |channel: c_int| {
            let mut stride = 0;
            // SAFETY: the image is held, and each takes any channel;
            // libde265 keeps a plane of `stride` bytes a row, as high as
            // the plane, until the image is released.
            unsafe {
                let samples = (api.plane)(image, channel, &raw mut stride);
                let width = u32::try_from((api.width)(image, channel)).unwrap_or(0);
                let height = u32::try_from((api.height)(image, channel)).unwrap_or(0);
                Plane::of(samples, usize::try_from(stride).unwrap_or(0), width, height)
            }
        };
        // SAFETY: the image is held.
        let layout = match unsafe { (api.chroma_format)(image) } {
            0 => Chroma::Mono,
            1 => Chroma::Half,
            2 => Chroma::HalfWidth,
            _ => Chroma::Full,
        };
        // SAFETY: as above.
        let depth = unsafe { (api.bits_per_pixel)(image, 0) };
        Planes {
            luma: plane(0),
            chroma: (layout != Chroma::Mono).then(|| [plane(1), plane(2)]),
            layout,
            depth: u8::try_from(depth).unwrap_or(0),
            // As H.265 places chroma where its stream does not say.
            siting: Siting::Left,
            colour: self.colour(),
        }
    }

    fn colour(&self) -> Colour {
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

#[cfg(test)]
mod tests {
    use super::*;

    const REORDERED_STREAM: &[(&[u8], i64)] = &[
        (
            &[
                0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00,
                0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x1e, 0x95, 0x90, 0x09,
            ],
            0,
        ),
        (
            &[
                0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00,
                0x00, 0x03, 0x00, 0x1e, 0xa0, 0x20, 0x81, 0x05, 0x96, 0x56, 0x49, 0x24, 0xca, 0xf0,
                0x16, 0x80, 0x80, 0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x0f, 0x04,
            ],
            0,
        ),
        (&[0x44, 0x01, 0xc1, 0x72, 0xb4, 0x22, 0x40], 0),
        (
            &[
                0x28, 0x01, 0xaf, 0x08, 0x60, 0xf9, 0x2a, 0x5c, 0xf3, 0x65, 0x62, 0xe8,
            ],
            0,
        ),
        (
            &[
                0x02, 0x01, 0xd0, 0x19, 0x5f, 0x84, 0x31, 0x84, 0x10, 0xfb, 0x8c,
            ],
            30,
        ),
        (
            &[0x02, 0x01, 0xe0, 0x44, 0x97, 0xe1, 0x84, 0x90, 0xc5, 0x60],
            20,
        ),
        (
            &[
                0x00, 0x01, 0xe0, 0x24, 0xff, 0xfa, 0x2c, 0x29, 0x80, 0xc8, 0x20,
            ],
            10,
        ),
    ];

    #[test]
    fn flush_drains_every_queued_bframe_picture_in_order() {
        if !available() {
            return;
        }
        let mut decoder = De265::new().expect("libde265 opens");
        for &(unit, pts) in REORDERED_STREAM {
            decoder.push_pts(unit, pts).expect("NAL accepted");
        }
        decoder.flush().expect("flush accepted");

        let mut decoded_pts = Vec::new();
        while let Some(picture) = decoder.picture().expect("decode succeeds") {
            let planes = picture.planes();
            assert_eq!((planes.luma.width, planes.luma.height), (64, 64));
            decoded_pts.push(picture.pts());
        }
        assert_eq!(decoded_pts, [0, 10, 20, 30]);
    }
}
