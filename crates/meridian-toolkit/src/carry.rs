//! Text carried by drags: off a view of the toolkit's, under an icon the
//! toolkit draws, to whatever takes it; and onto the views of the
//! toolkit's that take what is carried over them, from wherever.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{
        wl_data_device,
        wl_data_device_manager::DndAction,
        wl_data_offer::WlDataOffer,
        wl_data_source::{self, WlDataSource},
        wl_surface::WlSurface,
    },
};

use crate::{
    clipboard::{TEXT, action_of, text_of, write_out},
    display::{Display, Heard},
    seat::{self, Input},
    view::{Carry, CarryPhase},
};

#[derive(Default)]
pub(crate) struct Taking {
    over: Option<Over>,
    dropped: Option<Over>,
    reading: Option<glib::Source>,
}

struct Over {
    offer: WlDataOffer,
    surface: WlSurface,
    serial: u32,
    at: (f32, f32),
    text: Option<&'static str>,
    taken: Option<&'static str>,
}

impl Over {
    fn tell(&self, heard: &mut Heard, phase: CarryPhase) {
        // A drag of something else than text is nothing to the views.
        if self.text.is_some() {
            let (x, y) = self.at;
            seat::queue(heard, &self.surface, Input::Carried(Carry { phase, x, y }));
        }
    }
}

pub(crate) struct Carried {
    text: String,
    ended: AtomicBool,
}

pub(crate) struct Lifted {
    source: WlDataSource,
    carried: Arc<Carried>,
}

impl Lifted {
    pub(crate) fn ended(&self) -> bool {
        self.carried.ended.load(Ordering::Relaxed)
    }
}

impl Drop for Lifted {
    fn drop(&mut self) {
        self.source.destroy();
    }
}

impl Display {
    pub(crate) fn lift(
        &self,
        text: String,
        origin: &WlSurface,
        icon: &WlSurface,
    ) -> Option<Lifted> {
        let shared = self.shared();
        let heard = shared.heard.borrow();
        let (Some(manager), Some(device), Some((_, serial))) = (
            heard.clipboard.manager.as_ref(),
            heard.clipboard.device.as_ref(),
            heard.pressed.as_ref(),
        ) else {
            return None;
        };
        let carried = Arc::new(Carried {
            text,
            ended: AtomicBool::new(false),
        });
        let source = manager.create_data_source(&shared.handle, Arc::clone(&carried));
        for text in TEXT {
            source.offer(text.to_owned());
        }
        source.set_actions(DndAction::Copy | DndAction::Move);
        device.start_drag(Some(&source), origin, Some(icon), *serial);
        drop(heard);
        self.flush();
        Some(Lifted { source, carried })
    }

    pub(crate) fn take_carried(&self, taken: bool) {
        let mut heard = self.shared().heard.borrow_mut();
        let Some(over) = heard.taking.over.as_mut() else {
            return;
        };
        let taken = over.text.filter(|_| taken);
        if over.taken == taken {
            return;
        }
        over.taken = taken;
        over.offer.accept(over.serial, taken.map(str::to_owned));
        if taken.is_some() {
            over.offer
                .set_actions(DndAction::Copy | DndAction::Move, DndAction::Move);
        } else {
            over.offer
                .set_actions(DndAction::empty(), DndAction::empty());
        }
        drop(heard);
        self.flush();
    }

    pub(crate) fn read_dropped(&self) {
        let shared = self.shared();
        let Some(dropped) = shared.heard.borrow_mut().taking.dropped.take() else {
            return;
        };
        let (Some(text), offer) = (dropped.taken, dropped.offer.clone()) else {
            return;
        };
        let reading = self.receive(&offer, text, "drop", move |display, read| {
            display.dropped(&dropped, read);
        });
        if let Some(gone) =
            std::mem::replace(&mut shared.heard.borrow_mut().taking.reading, reading)
        {
            gone.destroy();
        }
    }

    fn dropped(&self, over: &Over, read: Option<&[u8]>) {
        {
            let mut heard = self.shared().heard.borrow_mut();
            heard.taking.reading = None;
            let phase = read.map_or(CarryPhase::Left, |read| {
                CarryPhase::Dropped(String::from_utf8_lossy(read).into_owned())
            });
            over.tell(&mut heard, phase);
            if read.is_some() && !action_of(&over.offer).is_empty() {
                over.offer.finish();
            }
            over.offer.destroy();
        }
        self.flush();
        self.tell();
    }
}

pub(crate) fn heard(heard: &mut Heard, event: wl_data_device::Event) {
    match event {
        wl_data_device::Event::Enter {
            serial,
            surface,
            x,
            y,
            id,
        } => {
            if let Some(gone) = heard.taking.over.take() {
                gone.offer.destroy();
            }
            // Dragged within its own app, it offers nothing.
            let Some(offer) = id else {
                return;
            };
            let over = Over {
                text: text_of(&offer),
                offer,
                surface,
                serial,
                at: (x as f32, y as f32),
                taken: None,
            };
            over.tell(heard, CarryPhase::Over);
            heard.taking.over = Some(over);
        }
        wl_data_device::Event::Motion { x, y, .. } => {
            if let Some(mut over) = heard.taking.over.take() {
                over.at = (x as f32, y as f32);
                over.tell(heard, CarryPhase::Over);
                heard.taking.over = Some(over);
            }
        }
        wl_data_device::Event::Leave => {
            if let Some(over) = heard.taking.over.take() {
                over.tell(heard, CarryPhase::Left);
                over.offer.destroy();
            }
        }
        wl_data_device::Event::Drop => {
            let Some(over) = heard.taking.over.take() else {
                return;
            };
            if over.taken.is_some() {
                heard.taking.dropped = Some(over);
                heard.changed = true;
            } else {
                over.tell(heard, CarryPhase::Left);
                over.offer.destroy();
            }
        }
        _ => {}
    }
}

impl Dispatch<WlDataSource, Arc<Carried>> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlDataSource,
        event: wl_data_source::Event,
        carried: &Arc<Carried>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                write_out(fd, carried.text.as_bytes().to_vec());
            }
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished => {
                carried.ended.store(true, Ordering::Relaxed);
                heard.changed = true;
            }
            _ => {}
        }
    }
}
