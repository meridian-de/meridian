//! The compositor's GPU, which buffers it copies into are made on.

use std::{cell::RefCell, collections::HashMap, fs::File, os::fd::AsFd, rc::Rc};

use drm::{Device as _, DriverCapability};

/// The GPU's render node.
pub struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl drm::control::Device for Card {}

pub struct Gpu {
    /// Its device number, as the compositor names it.
    pub device: u64,
    pub gbm: gbm::Device<Card>,
    /// Whether it has timelines, so apps may be offered explicit sync.
    pub timelines: bool,
}

thread_local! {
    static GPUS: RefCell<HashMap<u64, Option<Rc<Gpu>>>> = RefCell::default();
}

/// The GPU numbered `device`, opened once; none when it cannot be.
pub fn gpu(device: u64) -> Option<Rc<Gpu>> {
    GPUS.with_borrow_mut(|gpus| gpus.entry(device).or_insert_with(|| open(device)).clone())
}

fn open(device: u64) -> Option<Rc<Gpu>> {
    let path = drm::node::dev_path(device, drm::node::NodeType::Render).ok()?;
    let card = Card(File::options().read(true).write(true).open(path).ok()?);
    let timelines = card
        .get_driver_capability(DriverCapability::TimelineSyncObj)
        .is_ok_and(|supported| supported != 0);
    Some(Rc::new(Gpu {
        device,
        gbm: gbm::Device::new(card).ok()?,
        timelines,
    }))
}
