//! Displays in HDR whose own brightness cannot be set, dimmed in the
//! picture instead: the compositor draws them at a share of their light,
//! as display settings follow and switch HDR through `meridian_hdr_v1`.

use std::{
    cell::{Cell, RefCell},
    os::fd::AsFd,
    rc::Rc,
};

use meridian_displays::client::Outputs;

use meridian_loop::Source;

const DIMMEST: f64 = 0.05;

pub struct Picture {
    outputs: RefCell<Outputs>,
    watch: RefCell<Option<Source>>,
    lost: Cell<bool>,
}

impl Picture {
    /// Follows the displays, `changed` called as they change; none where
    /// there is no compositor to ask.
    pub fn connect(changed: impl Fn() + 'static) -> Option<Rc<Self>> {
        let outputs = Outputs::connect().ok()?;
        let fd = outputs.as_fd().try_clone_to_owned().ok()?;
        let picture = Rc::new(Self {
            outputs: RefCell::new(outputs),
            watch: RefCell::default(),
            lost: Cell::new(false),
        });
        let weak = Rc::downgrade(&picture);
        let watch = meridian_loop::readable(fd, move || {
            let Some(picture) = weak.upgrade() else {
                return false;
            };
            let dispatched = picture.outputs.borrow_mut().dispatch();
            let Ok(described) = dispatched else {
                picture.lost.set(true);
                changed();
                return false;
            };
            if described {
                changed();
            }
            true
        })
        .ok()?;
        picture.watch.replace(Some(watch));
        Some(picture)
    }

    pub fn lost(&self) -> bool {
        self.lost.get()
    }

    /// Each display on in HDR, and how much of its light it shows.
    pub fn displays(&self) -> Vec<(String, f64)> {
        if self.lost() {
            return Vec::new();
        }
        self.outputs
            .borrow()
            .heads()
            .into_iter()
            .filter(|head| head.enabled && head.hdr)
            .filter_map(|head| Some((head.name, f64::from(head.picture_brightness?) / 1000.0)))
            .collect()
    }

    /// Every display on in HDR, by name, dimmed in the picture or not.
    pub fn in_hdr(&self) -> Vec<String> {
        self.outputs
            .borrow()
            .heads()
            .into_iter()
            .filter(|head| head.enabled && head.hdr)
            .map(|head| head.name)
            .collect()
    }

    pub fn set(&self, name: &str, level: f64) {
        let level = (level.clamp(DIMMEST, 1.0) * 1000.0).round() as u32;
        let set = self
            .outputs
            .borrow_mut()
            .set_picture_brightness(name, level);
        if let Err(error) = set {
            tracing::warn!("the picture of {name} is not dimmed: {error}");
        }
    }
}
