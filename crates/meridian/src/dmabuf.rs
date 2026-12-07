//! linux-dmabuf: buffers on the GPU a client shares as dmabufs, and the
//! formats and devices it is best to make them in, for all of its surfaces
//! and for each one.

use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Write},
    os::fd::{AsFd, OwnedFd},
    sync::{Arc, Mutex},
};

use meridian_vulkan::{DmabufFormat, Texture};
use rustix::fs::{MemfdFlags, SealFlags, SeekFrom, fcntl_add_seals, memfd_create, seek};
use wayland_protocols::wp::linux_dmabuf::zv1::server::{
    zwp_linux_buffer_params_v1::{self, Flags, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_feedback_v1::{self, TrancheFlags, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, WEnum, Weak,
    protocol::wl_buffer::{self, WlBuffer},
};

pub use self::buffer::{Dmabuf, Plane as DmabufPlane, WeakDmabuf, Written};
use crate::{
    buffers::Refused,
    compositor::{SurfaceData, with_states},
    dispatch::{Binds, Requests},
    geometry::Size,
    state::State,
};

mod buffer;

const VERSION: u32 = 6;
const SAMPLING_SINCE: u32 = 6;
/// The version before feedback, whose clients are told the formats as
/// they bind.
const WITHOUT_FEEDBACK: u32 = 3;
const MAX_PLANES: u32 = 4;

/// Offers buffers on the GPU in `formats`, and `feedback` on what to make
/// them in where there is one.
pub fn create_global(
    display: &DisplayHandle,
    formats: Vec<DmabufFormat>,
    feedback: Option<Feedback>,
) {
    let version = if feedback.is_some() {
        VERSION
    } else {
        WITHOUT_FEEDBACK
    };
    display.create_global::<State, ZwpLinuxDmabufV1, _>(
        version,
        Offered {
            formats: formats.into(),
            feedback,
        },
    );
}

/// What clients are told to make their buffers in: devices, and formats in
/// tranches of preference, the formats listed in a table they map.
#[derive(Debug, Clone)]
pub struct Feedback(Arc<Preferences>);

#[derive(Debug)]
struct Preferences {
    main: libc::dev_t,
    tranches: Vec<Tranche>,
    table: OwnedFd,
    table_size: u32,
}

#[derive(Debug, PartialEq)]
struct Tranche {
    device: libc::dev_t,
    flags: TrancheFlags,
    formats: Vec<(u32, u64)>,
    indices: Vec<u8>,
}

impl PartialEq for Feedback {
    fn eq(&self, other: &Self) -> bool {
        self.0.main == other.0.main && self.0.tranches == other.0.tranches
    }
}

fn pairs(formats: &[DmabufFormat]) -> Vec<(u32, u64)> {
    formats
        .iter()
        .map(|format| (format.fourcc, format.modifier))
        .collect()
}

impl Feedback {
    /// Buffers in `formats`, which the GPU `main` reads.
    ///
    /// # Errors
    /// When the table of formats cannot be made.
    pub fn sampled(main: libc::dev_t, formats: &[DmabufFormat]) -> io::Result<Self> {
        Self::new(main, formats, None)
    }

    /// As [`Feedback::sampled`], those of `shown` that the display on
    /// `device` shows as they are, without drawing them, preferred.
    ///
    /// # Errors
    /// When the table of formats cannot be made.
    pub fn scanned_out(
        main: libc::dev_t,
        formats: &[DmabufFormat],
        device: libc::dev_t,
        shown: &[(u32, u64)],
    ) -> io::Result<Self> {
        let scanned: Vec<(u32, u64)> = pairs(formats)
            .into_iter()
            .filter(|pair| shown.contains(pair))
            .collect();
        Self::new(
            main,
            formats,
            (!scanned.is_empty()).then_some((device, scanned)),
        )
    }

    fn new(
        main: libc::dev_t,
        formats: &[DmabufFormat],
        scanout: Option<(libc::dev_t, Vec<(u32, u64)>)>,
    ) -> io::Result<Self> {
        let preferred = scanout
            .into_iter()
            .map(|(device, formats)| (device, TrancheFlags::Scanout, formats))
            .chain([(main, TrancheFlags::Sampling, pairs(formats))]);
        let mut entries: Vec<(u32, u64)> = Vec::new();
        let mut tranches = Vec::new();
        for (device, flags, formats) in preferred {
            let mut indices = Vec::with_capacity(formats.len() * 2);
            for pair in &formats {
                let at = entries
                    .iter()
                    .position(|entry| entry == pair)
                    .unwrap_or_else(|| {
                        entries.push(*pair);
                        entries.len() - 1
                    });
                let at = u16::try_from(at)
                    .map_err(|_| io::Error::other("more formats than a table indexes"))?;
                indices.extend(at.to_ne_bytes());
            }
            tranches.push(Tranche {
                device,
                flags,
                formats,
                indices,
            });
        }
        Ok(Self(Arc::new(Preferences {
            main,
            tranches,
            table_size: u32::try_from(entries.len() * ENTRY)
                .map_err(|_| io::Error::other("a table of formats too large"))?,
            table: table(&entries)?,
        })))
    }

    fn tell(&self, feedback: &ZwpLinuxDmabufFeedbackV1) {
        let preferences = &self.0;
        let version = feedback.version();
        if version < SAMPLING_SINCE {
            feedback.main_device(preferences.main.to_ne_bytes().to_vec());
        }
        feedback.format_table(preferences.table.as_fd(), preferences.table_size);
        for tranche in &preferences.tranches {
            feedback.tranche_target_device(tranche.device.to_ne_bytes().to_vec());
            let flags = if version < SAMPLING_SINCE {
                tranche.flags.difference(TrancheFlags::Sampling)
            } else {
                tranche.flags
            };
            feedback.tranche_flags(flags);
            feedback.tranche_formats(tranche.indices.clone());
            feedback.tranche_done();
        }
        feedback.done();
    }
}

/// A table entry: the format, four bytes of padding, the modifier.
const ENTRY: usize = 16;

/// The table of `entries` clients map, sealed so that it never changes
/// under them.
fn table(entries: &[(u32, u64)]) -> io::Result<OwnedFd> {
    let bytes: Vec<u8> = entries
        .iter()
        .flat_map(|&(fourcc, modifier)| {
            let mut entry = [0; ENTRY];
            entry[..4].copy_from_slice(&fourcc.to_ne_bytes());
            entry[8..].copy_from_slice(&modifier.to_ne_bytes());
            entry
        })
        .collect();
    let file = memfd_create(
        "meridian-dmabuf-formats",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )?;
    let mut file = File::from(file);
    file.write_all(&bytes)?;
    fcntl_add_seals(
        &file,
        SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
    )?;
    Ok(file.into())
}

fn update_asked(asking: &mut Asking, feedback: &Feedback) {
    asking.objects.retain(|object| object.upgrade().is_ok());
    if asking.told == *feedback {
        return;
    }
    for object in asking
        .objects
        .iter()
        .filter_map(|object| object.upgrade().ok())
    {
        feedback.tell(&object);
    }
    asking.told = feedback.clone();
}

/// Tells the clients that asked what to make a surface's buffers in, by
/// its `states`, to make them as `feedback` says, unless they were told so
/// last.
pub fn prefer(states: &SurfaceData, feedback: &Feedback) {
    let Some(asked) = states.data_map.get::<Asked>() else {
        return;
    };
    let mut asked = asked.0.lock().expect("a surface's feedback");
    update_asked(&mut asked, feedback);
}

#[derive(Debug)]
struct Asked(Mutex<Asking>);

#[derive(Debug)]
struct Asking {
    told: Feedback,
    objects: Vec<Weak<ZwpLinuxDmabufFeedbackV1>>,
}

// Enough for dozens of multi-buffered client swapchains while capping unused
// validation textures kept in VRAM before a client samples or destroys them.
const MAX_PREIMPORTED: usize = 256;

#[derive(Debug, Default)]
pub struct Preimported {
    buffers: VecDeque<WeakDmabuf>,
}

impl Preimported {
    pub fn track(&mut self, dmabuf: &Dmabuf) {
        if self.buffers.len() >= MAX_PREIMPORTED {
            self.buffers.retain(WeakDmabuf::has_imported);
        }
        while self.buffers.len() >= MAX_PREIMPORTED {
            if let Some(oldest) = self.buffers.pop_front() {
                oldest.drop_imported();
            }
        }
        self.buffers.push_back(dmabuf.weak());
    }

    pub fn drop_all(&mut self) {
        for weak in self.buffers.drain(..) {
            weak.drop_imported();
        }
    }
}

struct GpuBuffer {
    dmabuf: Dmabuf,
}

impl GpuBuffer {
    fn new(dmabuf: Dmabuf, texture: Texture) -> Self {
        dmabuf.set_imported(texture);
        Self { dmabuf }
    }
}

/// The dmabuf a buffer on the GPU is, if `buffer` is one.
pub fn dmabuf_of(buffer: &WlBuffer) -> Option<&Dmabuf> {
    buffer.data::<GpuBuffer>().map(|buffer| &buffer.dmabuf)
}

/// Takes the default-encoding texture validated at buffer creation, if unused.
pub fn take_imported(buffer: &WlBuffer) -> Option<Texture> {
    dmabuf_of(buffer).and_then(Dmabuf::take_imported)
}

impl Requests<WlBuffer> for GpuBuffer {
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

#[derive(Debug)]
struct Offered {
    formats: Arc<[DmabufFormat]>,
    feedback: Option<Feedback>,
}

impl Binds<ZwpLinuxDmabufV1> for Offered {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpLinuxDmabufV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let factory = data_init.init(
            resource,
            Offered {
                formats: Arc::clone(&self.formats),
                feedback: self.feedback.clone(),
            },
        );
        let version = factory.version();
        if version >= zwp_linux_dmabuf_v1::REQ_GET_DEFAULT_FEEDBACK_SINCE {
            return;
        }
        let mut told: Vec<u32> = Vec::new();
        for format in self.formats.iter() {
            if version >= zwp_linux_dmabuf_v1::EVT_MODIFIER_SINCE {
                factory.modifier(
                    format.fourcc,
                    (format.modifier >> 32) as u32,
                    format.modifier as u32,
                );
            // Without modifiers, a client's buffers are linear.
            } else if format.modifier == meridian_kms::MOD_LINEAR && !told.contains(&format.fourcc)
            {
                factory.format(format.fourcc);
                told.push(format.fourcc);
            }
        }
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl Requests<ZwpLinuxDmabufV1> for Offered {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpLinuxDmabufV1,
        request: zwp_linux_dmabuf_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            zwp_linux_dmabuf_v1::Request::CreateParams { params_id } => {
                data_init.init(
                    params_id,
                    Params {
                        formats: Arc::clone(&self.formats),
                        collected: Mutex::default(),
                    },
                );
            }
            zwp_linux_dmabuf_v1::Request::GetDefaultFeedback { id } => {
                let object = data_init.init(id, FeedbackObject);
                if let Some(feedback) = &self.feedback {
                    feedback.tell(&object);
                }
            }
            zwp_linux_dmabuf_v1::Request::GetSurfaceFeedback { id, surface } => {
                let object = data_init.init(id, FeedbackObject);
                let Some(feedback) = state
                    .preferred_dmabuf_feedback(&surface)
                    .or(self.feedback.as_ref())
                else {
                    return;
                };
                let told = with_states(&surface, |states| {
                    states.data_map.insert_if_missing(|| {
                        Asked(Mutex::new(Asking {
                            told: feedback.clone(),
                            objects: Vec::new(),
                        }))
                    });
                    let asked = states.data_map.get::<Asked>().expect("inserted above");
                    let mut asked = asked.0.lock().expect("a surface's feedback");
                    update_asked(&mut asked, feedback);
                    asked.objects.push(object.downgrade());
                    asked.told.clone()
                });
                told.tell(&object);
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct FeedbackObject;

impl Requests<ZwpLinuxDmabufFeedbackV1> for FeedbackObject {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpLinuxDmabufFeedbackV1,
        _request: zwp_linux_dmabuf_feedback_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}

#[derive(Debug)]
struct Params {
    formats: Arc<[DmabufFormat]>,
    collected: Mutex<Collected>,
}

#[derive(Debug, Default)]
struct Collected {
    used: bool,
    planes: Vec<Plane>,
}

#[derive(Debug)]
struct Plane {
    fd: OwnedFd,
    index: u32,
    offset: u32,
    stride: u32,
    modifier: u64,
}

type Refusal = (zwp_linux_buffer_params_v1::Error, String);

impl Params {
    fn add(&self, version: u32, plane: Plane) -> Result<(), Refusal> {
        use zwp_linux_buffer_params_v1::Error;
        let mut collected = self.collected.lock().expect("the planes added");
        if collected.used {
            return Err((Error::AlreadyUsed, "a buffer was made already".to_owned()));
        }
        if plane.index >= MAX_PLANES {
            return Err((Error::PlaneIdx, format!("plane {}", plane.index)));
        }
        if collected
            .planes
            .iter()
            .any(|kept| kept.index == plane.index)
        {
            return Err((Error::PlaneSet, format!("plane {} again", plane.index)));
        }
        if version >= 5
            && let Some(kept) = collected
                .planes
                .iter()
                .find(|kept| kept.modifier != plane.modifier)
        {
            return Err((
                Error::InvalidFormat,
                format!(
                    "plane {} has modifier {:#x}, plane {} {:#x}",
                    plane.index, plane.modifier, kept.index, kept.modifier
                ),
            ));
        }
        collected.planes.push(plane);
        Ok(())
    }

    fn make(
        &self,
        version: u32,
        (width, height): (i32, i32),
        format: u32,
        flags: WEnum<Flags>,
    ) -> Result<Option<Dmabuf>, Refusal> {
        use zwp_linux_buffer_params_v1::Error;
        let mut planes = {
            let mut collected = self.collected.lock().expect("the planes added");
            if collected.used {
                return Err((Error::AlreadyUsed, "a buffer was made already".to_owned()));
            }
            collected.used = true;
            std::mem::take(&mut collected.planes)
        };
        if width < 1 || height < 1 {
            return Err((Error::InvalidDimensions, format!("{width}x{height}")));
        }
        planes.sort_by_key(|plane| plane.index);
        let Some(modifier) = planes.first().map(|plane| plane.modifier) else {
            return Err((Error::Incomplete, "no planes".to_owned()));
        };
        if !self.formats.iter().any(|offered| offered.fourcc == format) {
            return Err((Error::InvalidFormat, format!("format {format:#010x}")));
        }
        let layout = self
            .formats
            .iter()
            .find(|offered| offered.fourcc == format && offered.modifier == modifier);
        if version >= 4 && layout.is_none() {
            return Err((
                Error::InvalidFormat,
                format!("format {format:#010x} with modifier {modifier:#x}"),
            ));
        }
        let consecutive = (0..)
            .zip(&planes)
            .all(|(index, plane)| plane.index == index);
        let counted = layout.is_none_or(|layout| layout.planes as usize == planes.len());
        if !consecutive || !counted {
            let indices: Vec<u32> = planes.iter().map(|plane| plane.index).collect();
            return Err((Error::Incomplete, format!("planes {indices:?}")));
        }
        for plane in &planes {
            within_file(plane, height)?;
        }
        // Drawn as it comes, an interlaced picture would show its two
        // fields woven, so it is refused, as the protocol recommends.
        let flags = match flags {
            WEnum::Value(flags) if !flags.contains(Flags::Interlaced) => flags,
            _ => return Ok(None),
        };
        let planes = planes
            .into_iter()
            .map(|plane| DmabufPlane {
                fd: plane.fd,
                offset: plane.offset,
                stride: plane.stride,
            })
            .collect();
        Ok(Dmabuf::new(
            Size::new(width, height),
            meridian_kms::Format {
                fourcc: format,
                modifier,
            },
            flags.contains(Flags::YInvert),
            planes,
        ))
    }
}

/// Whether a plane lies within its file, as far as its size is known: a
/// file that cannot tell its size is left to the GPU to refuse.
fn within_file(plane: &Plane, height: i32) -> Result<(), Refusal> {
    let Ok(size) = seek(&plane.fd, SeekFrom::End(0)) else {
        return Ok(());
    };
    let _ = seek(&plane.fd, SeekFrom::Start(0));
    let (offset, stride) = (u64::from(plane.offset), u64::from(plane.stride));
    // The other planes may be smaller than the first, as for subsampled
    // color; only the first is known to span the height.
    let rows = if plane.index == 0 {
        u64::from(height.unsigned_abs())
    } else {
        1
    };
    if stride
        .checked_mul(rows)
        .and_then(|bytes| offset.checked_add(bytes))
        .is_none_or(|end| end > size)
    {
        return Err((
            zwp_linux_buffer_params_v1::Error::OutOfBounds,
            format!(
                "plane {} of {rows} rows of {stride} bytes at {offset} in {size} bytes",
                plane.index
            ),
        ));
    }
    Ok(())
}

impl Requests<ZwpLinuxBufferParamsV1> for Params {
    fn request(
        &self,
        state: &mut State,
        client: &Client,
        resource: &ZwpLinuxBufferParamsV1,
        request: zwp_linux_buffer_params_v1::Request,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use zwp_linux_buffer_params_v1::{Error, Request};
        let version = resource.version();
        match request {
            Request::Add {
                fd,
                plane_idx,
                offset,
                stride,
                modifier_hi,
                modifier_lo,
            } => {
                let plane = Plane {
                    fd,
                    index: plane_idx,
                    offset,
                    stride,
                    modifier: u64::from(modifier_hi) << 32 | u64::from(modifier_lo),
                };
                if let Err((error, message)) = self.add(version, plane) {
                    resource.post_error(error, message);
                }
            }
            // Meridian reads buffers on one GPU, whichever device is asked
            // for.
            Request::SetSamplingDevice { device } => {
                if device.len() != size_of::<libc::dev_t>() {
                    resource.post_error(
                        Error::InvalidDevTSize,
                        format!("a device of {} bytes", device.len()),
                    );
                }
            }
            Request::Create {
                width,
                height,
                format,
                flags,
            } => match self.make(version, (width, height), format, flags) {
                Err((error, message)) => resource.post_error(error, message),
                Ok(dmabuf) => {
                    let buffer = validate_gpu_buffer(state, dmabuf).and_then(|gpu_buffer| {
                        let dmabuf = gpu_buffer.dmabuf.clone();
                        let created = client
                            .create_resource::<WlBuffer, _, State>(display, 1, gpu_buffer)
                            .ok()?;
                        state.dmabuf_imports.track(&dmabuf);
                        Some(created)
                    });
                    match buffer {
                        Some(buffer) => resource.created(&buffer),
                        None => resource.failed(),
                    }
                }
            },
            Request::CreateImmed {
                buffer_id,
                width,
                height,
                format,
                flags,
            } => match self.make(version, (width, height), format, flags) {
                Err((error, message)) => {
                    data_init.init(buffer_id, Refused);
                    resource.post_error(error, message);
                }
                Ok(dmabuf) => {
                    if let Some(gpu_buffer) = validate_gpu_buffer(state, dmabuf) {
                        let dmabuf = gpu_buffer.dmabuf.clone();
                        data_init.init(buffer_id, gpu_buffer);
                        state.dmabuf_imports.track(&dmabuf);
                    } else {
                        data_init.init(buffer_id, Refused);
                        resource
                            .post_error(Error::InvalidWlBuffer, "the GPU does not take the buffer");
                    }
                }
            },
            _ => {}
        }
    }
}

fn validate_gpu_buffer(state: &mut State, dmabuf: Option<Dmabuf>) -> Option<GpuBuffer> {
    let dmabuf = dmabuf?;
    let texture = state.backend.gpu_mut().import_dmabuf(&dmabuf)?;
    Some(GpuBuffer::new(dmabuf, texture))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_feedback_registration_replaces_stale_sampled_preference() {
        let formats = [DmabufFormat {
            fourcc: 0x3432_5258,
            modifier: 0,
            planes: 1,
        }];
        let sampled = Feedback::sampled(1, &formats).expect("sampled feedback");
        let scanout =
            Feedback::scanned_out(1, &formats, 1, &[(0x3432_5258, 0)]).expect("scanout feedback");
        assert_ne!(sampled, scanout);
        let mut asking = Asking {
            told: sampled,
            objects: Vec::new(),
        };
        update_asked(&mut asking, &scanout);
        assert_eq!(asking.told, scanout);
    }

    #[test]
    fn gpu_target_drops_preimported_validation_texture() {
        use std::os::unix::net::UnixStream;

        use calloop::EventLoop;

        use crate::{
            config::{BackendKind, Config, SettingsSource},
            geometry::Size,
            state::ClientState,
        };

        let mut event_loop = EventLoop::try_new().expect("event loop");
        let config = Config {
            backend: BackendKind::Headless { outputs: 1 },
            output_size: Some(Size::from((64, 48))),
            settings: SettingsSource::Fixed,
            ..Config::default()
        };
        let mut state = State::new(&config, &mut event_loop, false).expect("headless state");
        let Some(dmabuf) = state.backend.gpu_mut().picture_buffer(Size::from((32, 32))) else {
            return;
        };
        let texture = state
            .backend
            .gpu_mut()
            .import_dmabuf(&dmabuf)
            .expect("import dmabuf");
        let (server_end, _client_end) = UnixStream::pair().expect("socket pair");
        let client = state
            .display
            .insert_client(server_end, Arc::new(ClientState::default()))
            .expect("insert client");
        let buffer = client
            .create_resource::<WlBuffer, _, State>(
                &state.display,
                1,
                GpuBuffer::new(dmabuf.clone(), texture),
            )
            .expect("create wl_buffer");

        let _target = state
            .backend
            .gpu_mut()
            .target(&dmabuf)
            .expect("capture target");
        assert!(take_imported(&buffer).is_none());
    }
}
