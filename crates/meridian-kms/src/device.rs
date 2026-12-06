//! A GPU's card node, opened for mode setting, and the properties of its
//! objects by name.

use std::{
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    sync::{Arc, OnceLock},
    time::Duration,
};

use drm::{
    ClientCapability, Device as _, DriverCapability,
    control::{self, Device as _, Event, ResourceHandle, crtc, property},
};

use crate::KmsError;

/// The size of cursor buffers a driver that does not say takes.
const CURSOR_SIZE: u32 = 64;

/// The descriptor of a card node, shared by everything made on it.
#[derive(Debug)]
pub struct Card(OwnedFd);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl control::Device for Card {}

/// What the driver of a card can do beyond atomic mode setting, which
/// Meridian needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// Framebuffers made with the modifiers of their buffers.
    pub modifiers: bool,
    /// Atomic commits that flip immediately without waiting for vblank.
    pub async_flips: bool,
    /// Flip events stamped on the monotonic clock.
    pub monotonic: bool,
    /// The size of the buffers cursor planes show.
    pub cursor: (u32, u32),
    /// Its planes read YUV as BT.601 in limited range, with no property to
    /// ask for anything else: msm's display engine.
    pub fixed_bt601: bool,
}

#[derive(Clone)]
pub struct Device {
    card: Arc<Card>,
    gbm: Option<Arc<gbm::Device<Arc<Card>>>>,
    imports: Arc<OnceLock<Arc<Card>>>,
    caps: Caps,
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Device")
            .field("card", &self.card)
            .field("caps", &self.caps)
            .finish_non_exhaustive()
    }
}

impl Device {
    /// Takes `fd`, a card node opened as the seat allows, for atomic mode
    /// setting with every plane listed.
    ///
    /// # Errors
    /// When the driver has no atomic mode setting.
    pub fn new(fd: OwnedFd) -> Result<Self, KmsError> {
        let card = Card(fd);
        card.set_client_capability(ClientCapability::UniversalPlanes, true)
            .map_err(|error| KmsError::Call("listing every plane", error))?;
        card.set_client_capability(ClientCapability::Atomic, true)
            .map_err(|_| KmsError::Missing("atomic mode setting"))?;
        let has = |cap| {
            card.get_driver_capability(cap)
                .is_ok_and(|value| value != 0)
        };
        let length = |cap| {
            card.get_driver_capability(cap)
                .ok()
                .and_then(|value| u32::try_from(value).ok())
                .filter(|&value| value > 0)
                .unwrap_or(CURSOR_SIZE)
        };
        let caps = Caps {
            modifiers: has(DriverCapability::AddFB2Modifiers),
            async_flips: has(DriverCapability::AtomicASyncPageFlip),
            monotonic: has(DriverCapability::MonotonicTimestamp),
            cursor: (
                length(DriverCapability::CursorWidth),
                length(DriverCapability::CursorHeight),
            ),
            fixed_bt601: card
                .get_driver()
                .is_ok_and(|driver| driver.name().to_str() == Some("msm")),
        };
        let card = Arc::new(card);
        let gbm = gbm::Device::new(Arc::clone(&card))
            .inspect_err(|error| tracing::warn!("nothing allocates on the card: {error}"))
            .ok();
        Ok(Self {
            card,
            gbm: gbm.map(Arc::new),
            imports: Arc::default(),
            caps,
        })
    }

    pub fn card(&self) -> &Arc<Card> {
        &self.card
    }

    pub(crate) fn importing(&self) -> Result<&Arc<Card>, KmsError> {
        if let Some(card) = self.imports.get() {
            return Ok(card);
        }
        let path = format!("/proc/self/fd/{}", self.card.as_fd().as_raw_fd());
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|error| KmsError::Call("opening the card again", error))?;
        Ok(self
            .imports
            .get_or_init(|| Arc::new(Card(OwnedFd::from(file)))))
    }

    /// Where the buffers displays scan out are made for the GPU to draw
    /// into, if anywhere.
    pub fn allocator(&self) -> Option<&gbm::Device<Arc<Card>>> {
        self.gbm.as_deref()
    }

    pub fn caps(&self) -> Caps {
        self.caps
    }

    /// The name of the driver, as `amdgpu`.
    pub fn driver(&self) -> Option<String> {
        let driver = self.card.get_driver().ok()?;
        driver.name().to_str().map(str::to_owned)
    }

    /// The properties of `object` and their values now.
    ///
    /// # Errors
    /// When the object is gone.
    pub fn props(&self, object: impl ResourceHandle) -> Result<Props, KmsError> {
        let set = self
            .card
            .get_properties(object)
            .map_err(|error| KmsError::Call("reading properties", error))?;
        let (handles, values) = set.as_props_and_values();
        let mut props = Vec::with_capacity(handles.len());
        for (&handle, &value) in handles.iter().zip(values) {
            let info = self
                .card
                .get_property(handle)
                .map_err(|error| KmsError::Call("reading a property", error))?;
            let Ok(name) = info.name().to_str() else {
                continue;
            };
            props.push(Prop {
                name: name.to_owned(),
                handle,
                value,
                kind: info.value_type(),
                mutable: info.mutable(),
            });
        }
        Ok(Props(props))
    }

    /// The bytes of the blob `id`.
    ///
    /// # Errors
    /// When there is no such blob.
    pub fn blob_bytes(&self, id: u64) -> Result<Vec<u8>, KmsError> {
        self.card
            .get_property_blob(id)
            .map_err(|error| KmsError::Call("reading a blob", error))
    }

    /// A blob holding the bytes of `data`, a struct of the kernel's, there
    /// until dropped.
    ///
    /// # Errors
    /// When the kernel refuses it.
    pub fn blob_of<T: 'static>(&self, data: &T) -> Result<Blob, KmsError> {
        let id = match self.card.create_property_blob(data) {
            Ok(property::Value::Blob(id)) => id,
            Ok(_) => unreachable!("a blob is made as one"),
            Err(error) => return Err(KmsError::Call("making a blob", error)),
        };
        Ok(Blob {
            card: Arc::clone(&self.card),
            id,
        })
    }

    /// A blob holding `bytes`, as a LUT's entries, there until dropped.
    ///
    /// # Errors
    /// When the kernel refuses it.
    pub fn blob(&self, bytes: &[u8]) -> Result<Blob, KmsError> {
        let made = drm_ffi::mode::create_property_blob(self.card.as_fd(), &mut bytes.to_vec())
            .map_err(|error| KmsError::Call("making a blob", error))?;
        Ok(Blob {
            card: Arc::clone(&self.card),
            id: u64::from(made.blob_id),
        })
    }
}

/// A display showed what a commit queued for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flip {
    pub crtc: crtc::Handle,
    /// The refresh it was shown at, counted by the CRTC.
    pub sequence: u32,
    /// When that refresh began, on the monotonic clock where the driver
    /// stamps it so.
    pub time: Duration,
}

impl Device {
    /// The flips that happened since last asked, read off the card without
    /// waiting for one.
    ///
    /// # Errors
    /// When reading the card fails.
    pub fn flips(&self) -> Result<Vec<Flip>, KmsError> {
        let events = match self.card.receive_events() {
            Ok(events) => events,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(Vec::new()),
            Err(error) => return Err(KmsError::Call("reading flips", error)),
        };
        Ok(events
            .filter_map(|event| match event {
                Event::PageFlip(flip) => Some(Flip {
                    crtc: flip.crtc,
                    sequence: flip.frame,
                    time: flip.duration,
                }),
                Event::Vblank(_) | Event::Unknown(_) => None,
            })
            .collect())
    }
}

/// A property of an object and its value as read.
#[derive(Debug, Clone)]
pub struct Prop {
    pub name: String,
    pub handle: property::Handle,
    pub value: property::RawValue,
    pub kind: property::ValueType,
    pub mutable: bool,
}

impl Prop {
    /// The value an enum property gives the entry `name`.
    pub fn enum_value(&self, name: &str) -> Option<property::RawValue> {
        let property::ValueType::Enum(values) = &self.kind else {
            return None;
        };
        let (raw, entries) = values.values();
        raw.iter()
            .zip(entries)
            .find(|(_, entry)| entry.name().to_str() == Ok(name))
            .map(|(&value, _)| value)
    }

    /// The bounds of a range property.
    pub fn range(&self) -> Option<(u64, u64)> {
        match self.kind {
            property::ValueType::UnsignedRange(low, high) => Some((low, high)),
            _ => None,
        }
    }
}

/// The properties of an object.
#[derive(Debug, Clone, Default)]
pub struct Props(Vec<Prop>);

impl Props {
    pub fn get(&self, name: &str) -> Option<&Prop> {
        self.0.iter().find(|prop| prop.name == name)
    }

    pub fn handle(&self, name: &str) -> Option<property::Handle> {
        self.get(name).map(|prop| prop.handle)
    }

    pub fn value(&self, name: &str) -> Option<property::RawValue> {
        self.get(name).map(|prop| prop.value)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Prop> {
        self.0.iter()
    }
}

/// A property blob of Meridian's, destroyed once dropped. The kernel keeps
/// a blob a commit set for as long as it is in use, so one can go as soon
/// as a later commit replaced it.
#[derive(Debug)]
pub struct Blob {
    card: Arc<Card>,
    id: u64,
}

impl Blob {
    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for Blob {
    fn drop(&mut self) {
        if let Err(error) = self.card.destroy_property_blob(self.id) {
            tracing::warn!("blob {} stays: {error}", self.id);
        }
    }
}
