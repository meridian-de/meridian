//! Text carried by drags: off a view of the toolkit's, under an icon the
//! toolkit draws, to whatever takes it; and text or files onto the views
//! of the toolkit's that take what is carried over them, from wherever.
//! Text carried internally goes to this program's own views alone.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{
        wl_callback::{self, WlCallback},
        wl_data_device,
        wl_data_device_manager::DndAction,
        wl_data_offer::WlDataOffer,
        wl_data_source::{self, WlDataSource},
        wl_surface::WlSurface,
    },
};

use wayland_protocols::xdg::{
    shell::client::xdg_toplevel::XdgToplevel,
    toplevel_drag::v1::client::xdg_toplevel_drag_v1::XdgToplevelDragV1,
};

use crate::{
    clipboard::{FILES, TEXT, action_of, files_as_text, offers, text_of, write_out},
    display::{Display, Heard},
    input::Taken,
    seat::{self, Input},
    view::{Carry, DragData, DropAction, DropData, DropPhase},
};

const INTERNAL: &str = "application/x-meridian-toolkit-internal";

#[derive(Default)]
pub(crate) struct Taking {
    over: Option<Over>,
    dropped: Option<Over>,
    reading: Option<meridian_loop::Source>,
    own: Option<Arc<Load>>,
}

impl Taking {
    pub(crate) fn escape(&self) -> bool {
        let Some(own) = &self.own else {
            return false;
        };
        own.escaped.store(true, Ordering::Relaxed);
        true
    }
}

struct Over {
    offer: WlDataOffer,
    surface: WlSurface,
    serial: u32,
    at: (f32, f32),
    kind: Option<(Kind, &'static str)>,
    taken: Option<&'static str>,
    prefers: DndAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Files,
    Internal,
}

impl Over {
    fn new(
        offer: WlDataOffer,
        surface: WlSurface,
        serial: u32,
        at: (f32, f32),
        own: Option<&Load>,
    ) -> Self {
        // Files come with their names as text too.
        let kind = if offers(&offer, INTERNAL) {
            own.filter(|own| matches!(own.carried, DropData::Internal(_)))
                .map(|_| (Kind::Internal, INTERNAL))
        } else if offers(&offer, FILES) {
            Some((Kind::Files, FILES))
        } else {
            text_of(&offer).map(|text| (Kind::Text, text))
        };
        Self {
            offer,
            surface,
            serial,
            at,
            kind,
            taken: None,
            prefers: DndAction::empty(),
        }
    }

    fn tell(&self, heard: &mut Heard, phase: DropPhase) {
        // A drag of something else is nothing to the views.
        let Some((kind, _)) = self.kind else {
            return;
        };
        let own = heard.taking.own.as_ref().map(|own| &own.carried);
        let carried = match (kind, own) {
            (Kind::Text, Some(DropData::Text(text))) => DragData::Text(Some(text.clone())),
            (Kind::Text, _) => DragData::Text(None),
            (Kind::Files, _) => DragData::Files,
            (Kind::Internal, Some(DropData::Internal(text))) => DragData::Internal(text.clone()),
            (Kind::Internal, _) => return,
        };
        let (x, y) = self.at;
        let carry = Carry {
            carried,
            phase,
            action: match action_of(&self.offer) {
                DndAction::Move => DropAction::Move,
                DndAction::Ask => DropAction::Ask,
                _ => DropAction::Copy,
            },
            x,
            y,
        };
        seat::queue(heard, &self.surface, Input::DragData(carry));
    }
}

pub(crate) struct Load {
    carried: DropData,
    taken: AtomicBool,
    over_own: AtomicBool,
    own_takes: AtomicBool,
    answered: AtomicBool,
    dropped_on_own: AtomicBool,
    finished: AtomicBool,
    pub(crate) escaped: AtomicBool,
    ended: AtomicBool,
}

pub(crate) struct Lifted {
    source: WlDataSource,
    load: Arc<Load>,
    window_drag: Option<XdgToplevelDragV1>,
}

impl Lifted {
    pub(crate) fn ended(&self) -> bool {
        self.load.ended.load(Ordering::Relaxed)
    }

    pub(crate) fn escaped(&self) -> bool {
        self.load.escaped.load(Ordering::Relaxed)
    }

    pub(crate) fn went_nowhere(&self) -> bool {
        self.ended() && !self.load.finished.load(Ordering::Relaxed) && !self.over_own()
    }

    pub(crate) fn over_own(&self) -> bool {
        self.load.over_own.load(Ordering::Relaxed)
            || self.load.dropped_on_own.load(Ordering::Relaxed)
    }

    pub(crate) fn carries_windows(&self) -> bool {
        self.window_drag.is_some()
    }

    pub(crate) fn carry(&self, toplevel: &XdgToplevel, held: (i32, i32)) {
        if let Some(drag) = &self.window_drag {
            drag.attach(toplevel, held.0, held.1);
        }
    }

    pub(crate) fn taken(&self) -> bool {
        if self.load.over_own.load(Ordering::Relaxed) {
            self.load.own_takes.load(Ordering::Relaxed)
        } else {
            self.load.taken.load(Ordering::Relaxed)
        }
    }

    pub(crate) fn answered(&self) -> bool {
        self.load.answered.load(Ordering::Relaxed)
    }
}

impl Drop for Lifted {
    fn drop(&mut self) {
        // The source first: gone, it ends its drag, which the window's has
        // to outlive.
        self.source.destroy();
        if let Some(drag) = self.window_drag.take() {
            drag.destroy();
        }
    }
}

impl Display {
    pub(crate) fn lift(
        &self,
        carried: DropData,
        thrown_away: bool,
        carries_windows: bool,
        origin: &WlSurface,
        icon: &WlSurface,
    ) -> Option<Lifted> {
        let shared = self.shared();
        let mut heard = shared.heard.borrow_mut();
        let (Some(manager), Some(device), Some((_, serial))) = (
            heard.clipboard.manager.as_ref(),
            heard.clipboard.device.as_ref(),
            heard.pressed.as_ref(),
        ) else {
            return None;
        };
        let offered = offered(&carried);
        let load = Arc::new(Load {
            carried,
            taken: AtomicBool::new(false),
            over_own: AtomicBool::new(false),
            own_takes: AtomicBool::new(false),
            answered: AtomicBool::new(false),
            dropped_on_own: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            escaped: AtomicBool::new(false),
            ended: AtomicBool::new(false),
        });
        let source = manager.create_data_source(&shared.handle, Arc::clone(&load));
        for offered in offered {
            source.offer((*offered).to_owned());
        }
        if thrown_away {
            source.offer(meridian_motion::THROWN_AWAY.to_owned());
        }
        source.set_actions(DndAction::Copy | DndAction::Move | DndAction::Ask);
        let window_drag = heard
            .toplevel_drags
            .as_ref()
            .filter(|_| carries_windows)
            .map(|drags| drags.get_xdg_toplevel_drag(&source, &shared.handle, ()));
        device.start_drag(Some(&source), origin, Some(icon), *serial);
        // Answered after it enters what it begins over.
        shared
            .connection
            .display()
            .sync(&shared.handle, Arc::clone(&load));
        heard.taking.own = Some(Arc::clone(&load));
        drop(heard);
        self.flush();
        Some(Lifted {
            source,
            load,
            window_drag,
        })
    }

    pub(crate) fn cancel(&self, lifted: Lifted) {
        self.shared().heard.borrow_mut().taking.own = None;
        drop(lifted);
        self.flush();
    }

    pub(crate) fn take_carried(&self, taken: Taken) {
        let mut heard = self.shared().heard.borrow_mut();
        let Some(kind) = heard.taking.over.as_ref().map(|over| over.kind) else {
            return;
        };
        let own = heard.taking.own.is_some();
        let prefers = match taken.prefers {
            _ if !taken.taken => DndAction::empty(),
            Some(DropAction::Move) => DndAction::Move,
            Some(DropAction::Ask) => DndAction::Ask,
            None if own => DndAction::Move,
            Some(DropAction::Copy) | None => DndAction::Copy,
        };
        let taken = kind.map(|(_, as_type)| as_type).filter(|_| taken.taken);
        if let Some(own) = &heard.taking.own {
            own.own_takes.store(taken.is_some(), Ordering::Relaxed);
        }
        let Some(over) = heard.taking.over.as_mut() else {
            return;
        };
        if over.taken == taken && over.prefers == prefers {
            return;
        }
        if over.taken != taken {
            over.offer.accept(over.serial, taken.map(str::to_owned));
        }
        over.taken = taken;
        over.prefers = prefers;
        if taken.is_some() {
            over.offer
                .set_actions(DndAction::Copy | DndAction::Move | DndAction::Ask, prefers);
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
        let (Some(as_type), offer) = (dropped.taken, dropped.offer.clone()) else {
            return;
        };
        let reading = self.receive(&offer, as_type, "drop", move |display, read| {
            display.dropped(&dropped, read);
        });
        shared.heard.borrow_mut().taking.reading = reading;
    }

    fn dropped(&self, over: &Over, read: Option<&[u8]>) {
        {
            let mut heard = self.shared().heard.borrow_mut();
            heard.taking.reading = None;
            let phase = read.map_or(DropPhase::Left, |read| {
                let read = String::from_utf8_lossy(read);
                DropPhase::Dropped(match over.kind {
                    Some((Kind::Files, _)) => DropData::Files(uris(&read)),
                    Some((Kind::Internal, _)) => DropData::Internal(read.into_owned()),
                    _ => DropData::Text(read.into_owned()),
                })
            });
            over.tell(&mut heard, phase);
            let action = action_of(&over.offer);
            if read.is_some() && !action.is_empty() {
                // Asked, the view offers the choice once it has the drop: the
                // source hears of a copy, which it leaves be whatever the
                // answer.
                if action == DndAction::Ask {
                    over.offer.set_actions(DndAction::Copy, DndAction::Copy);
                }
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
            if heard.taking.own.is_none() {
                heard.grab_serial = None;
            }
            let own = heard.taking.own.as_deref();
            let over = Over::new(offer, surface, serial, (x as f32, y as f32), own);
            if let Some(own) = &heard.taking.own {
                own.over_own.store(true, Ordering::Relaxed);
                own.own_takes.store(false, Ordering::Relaxed);
            }
            over.tell(heard, DropPhase::Over);
            heard.taking.over = Some(over);
        }
        wl_data_device::Event::Motion { x, y, .. } => {
            if let Some(mut over) = heard.taking.over.take() {
                over.at = (x as f32, y as f32);
                over.tell(heard, DropPhase::Over);
                heard.taking.over = Some(over);
            }
        }
        wl_data_device::Event::Leave => {
            if let Some(own) = &heard.taking.own {
                own.over_own.store(false, Ordering::Relaxed);
            }
            if let Some(over) = heard.taking.over.take() {
                over.tell(heard, DropPhase::Left);
                over.offer.destroy();
            }
        }
        wl_data_device::Event::Drop => {
            if heard.taking.own.is_none() {
                heard.grab_serial = None;
            }
            if let Some(own) = &heard.taking.own {
                own.dropped_on_own.store(true, Ordering::Relaxed);
            }
            let Some(over) = heard.taking.over.take() else {
                return;
            };
            if over.taken.is_some() {
                heard.taking.dropped = Some(over);
                heard.changed = true;
            } else {
                over.tell(heard, DropPhase::Left);
                over.offer.destroy();
            }
        }
        _ => {}
    }
}

fn offered(carried: &DropData) -> &'static [&'static str] {
    match carried {
        DropData::Text(_) => &TEXT,
        DropData::Files(_) => &[FILES, TEXT[0], TEXT[1], TEXT[2]],
        DropData::Internal(_) => &[INTERNAL],
    }
}

fn uris(list: &str) -> Vec<String> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

impl Dispatch<WlCallback, Arc<Load>> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        load: &Arc<Load>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            load.answered.store(true, Ordering::Relaxed);
            heard.changed = true;
        }
    }
}

impl Dispatch<WlDataSource, Arc<Load>> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlDataSource,
        event: wl_data_source::Event,
        load: &Arc<Load>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                let sent = match &load.carried {
                    DropData::Text(text) | DropData::Internal(text) => text.clone(),
                    DropData::Files(uris) if mime_type == FILES => {
                        uris.iter().fold(String::new(), |mut list, uri| {
                            list.push_str(uri);
                            list.push_str("\r\n");
                            list
                        })
                    }
                    DropData::Files(uris) => files_as_text(uris),
                };
                write_out(fd, sent.into_bytes().into());
            }
            wl_data_source::Event::Target { mime_type } => {
                load.taken.store(mime_type.is_some(), Ordering::Relaxed);
                heard.changed = true;
            }
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished => {
                if matches!(event, wl_data_source::Event::DndFinished) {
                    load.finished.store(true, Ordering::Relaxed);
                }
                load.ended.store(true, Ordering::Relaxed);
                heard.taking.own = None;
                heard.changed = true;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_uri_list_is_read_a_line_each_but_for_comments() {
        let list = "# from a file manager\r\nfile:///a\r\nfile:///b%20c\r\n";
        assert_eq!(super::uris(list), ["file:///a", "file:///b%20c"]);
    }

    #[test]
    fn text_carried_internally_is_offered_as_its_own_type_alone() {
        use crate::view::DropData;
        let internal = super::offered(&DropData::Internal("place".to_owned()));
        assert_eq!(internal, [super::INTERNAL]);
        let files = super::offered(&DropData::Files(Vec::new()));
        assert!(files.contains(&super::FILES) && files.contains(&"text/plain"));
    }
}
