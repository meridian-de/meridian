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
    clipboard::{FILES, TEXT, action_of, files_as_text, offers, text_of},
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
    reading: Option<ReadingDrop>,
    next_read_id: u64,
    own: Option<Arc<Load>>,
}

struct ReadingDrop {
    id: u64,
    over: Over,
    source: Option<meridian_loop::Source>,
}

impl Taking {
    pub(crate) fn escape(&self) -> bool {
        let Some(own) = &self.own else {
            return false;
        };
        own.escaped.store(true, Ordering::Relaxed);
        true
    }

    fn clear_own(&mut self, load: &Arc<Load>) {
        self.own.take_if(|active| Arc::ptr_eq(active, load));
    }
}

fn abort_reading(heard: &mut Heard) -> bool {
    let Some(previous) = heard.taking.reading.take() else {
        return false;
    };
    drop(previous.source);
    previous.over.tell(heard, DropPhase::Left);
    previous.over.offer.destroy();
    true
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
        self.shared()
            .heard
            .borrow_mut()
            .taking
            .clear_own(&lifted.load);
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
        let (prior_aborted, as_type, offer, read_id) = {
            let mut heard = shared.heard.borrow_mut();
            let prior_aborted = abort_reading(&mut heard);
            let Some(as_type) = dropped.taken else {
                dropped.tell(&mut heard, DropPhase::Left);
                dropped.offer.destroy();
                drop(heard);
                self.flush();
                return;
            };
            let offer = dropped.offer.clone();
            heard.taking.next_read_id = heard.taking.next_read_id.wrapping_add(1);
            let read_id = heard.taking.next_read_id;
            heard.taking.reading = Some(ReadingDrop {
                id: read_id,
                over: dropped,
                source: None,
            });
            (prior_aborted, as_type, offer, read_id)
        };
        let reading = self.receive(&offer, as_type, "drop", move |display, read| {
            display.dropped(read_id, read);
        });
        let mut flush = prior_aborted;
        {
            let mut heard = shared.heard.borrow_mut();
            if let Some(source) = reading {
                if let Some(active) = heard.taking.reading.as_mut().filter(|r| r.id == read_id) {
                    active.source = Some(source);
                }
            } else if heard
                .taking
                .reading
                .as_ref()
                .is_some_and(|r| r.id == read_id)
            {
                flush |= abort_reading(&mut heard);
            }
        }
        if flush {
            self.flush();
        }
    }

    fn dropped(&self, read_id: u64, read: Option<&[u8]>) {
        {
            let mut heard = self.shared().heard.borrow_mut();
            let Some(active) = heard.taking.reading.take_if(|r| r.id == read_id) else {
                return;
            };
            drop(active.source);
            let over = active.over;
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
                if let Some(previous) = heard.taking.dropped.replace(over) {
                    previous.tell(heard, DropPhase::Left);
                    previous.offer.destroy();
                }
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
                meridian_loop::write_fd(fd, sent.into_bytes().into());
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
                heard.taking.clear_own(load);
                heard.changed = true;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    use wayland_client::Proxy;

    use super::*;
    use crate::surface::Shared as SurfaceShared;

    fn write_wl_string(buf: &mut Vec<u8>, text: &str) {
        let len = text.len() + 1;
        let padded = (len + 3) & !3;
        buf.extend_from_slice(&u32::try_from(len).expect("str len").to_ne_bytes());
        buf.extend_from_slice(text.as_bytes());
        buf.resize(buf.len() + (padded - text.len()), 0);
    }

    fn write_wl_global(
        stream: &mut UnixStream,
        registry: u32,
        name: u32,
        interface: &str,
        version: u32,
    ) {
        let mut payload = Vec::new();
        payload.extend_from_slice(&name.to_ne_bytes());
        write_wl_string(&mut payload, interface);
        payload.extend_from_slice(&version.to_ne_bytes());
        let size = u32::try_from(8 + payload.len()).expect("msg size");
        let mut msg = Vec::with_capacity(size as usize);
        msg.extend_from_slice(&registry.to_ne_bytes());
        msg.extend_from_slice(&(size << 16).to_ne_bytes());
        msg.extend_from_slice(&payload);
        let _ = stream.write_all(&msg);
    }

    fn send_dnd_enter(stream: &mut UnixStream, dd_id: u32, offer_id: u32, surface_id: u32) {
        // wl_data_device.data_offer(offer_id)
        let mut msg = Vec::with_capacity(64);
        msg.extend_from_slice(&dd_id.to_ne_bytes());
        msg.extend_from_slice(&(12_u32 << 16).to_ne_bytes());
        msg.extend_from_slice(&offer_id.to_ne_bytes());
        // wl_data_offer.offer("text/plain")
        let mut offer_payload = Vec::new();
        write_wl_string(&mut offer_payload, "text/plain");
        let offer_size = u32::try_from(8 + offer_payload.len()).expect("offer size");
        msg.extend_from_slice(&offer_id.to_ne_bytes());
        msg.extend_from_slice(&(offer_size << 16).to_ne_bytes());
        msg.extend_from_slice(&offer_payload);
        // wl_data_device.enter(serial=1, surface=surface_id, x=0, y=0, id=offer_id)
        msg.extend_from_slice(&dd_id.to_ne_bytes());
        msg.extend_from_slice(&((28_u32 << 16) | 1).to_ne_bytes());
        msg.extend_from_slice(&1_u32.to_ne_bytes());
        msg.extend_from_slice(&surface_id.to_ne_bytes());
        msg.extend_from_slice(&0_u32.to_ne_bytes());
        msg.extend_from_slice(&0_u32.to_ne_bytes());
        msg.extend_from_slice(&offer_id.to_ne_bytes());
        let _ = stream.write_all(&msg);
    }

    fn run_carry_stub_server(mut stream: UnixStream) {
        let mut header = [0_u8; 8];
        let mut payload = Vec::new();
        let (mut reg_id, mut comp_id, mut manager_id, mut device_id) = (None, None, None, None);
        let mut next_offer = 0xFF00_0000_u32;
        while stream.read_exact(&mut header).is_ok() {
            let object = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]);
            let word = u32::from_ne_bytes([header[4], header[5], header[6], header[7]]);
            let size = (word >> 16) as usize;
            let opcode = word & 0xFFFF;
            if size < 8 {
                break;
            }
            payload.resize(size - 8, 0);
            if stream.read_exact(&mut payload).is_err() {
                break;
            }
            if object == 1 && opcode == 1 && payload.len() >= 4 {
                let reg = u32::from_ne_bytes([payload[0], payload[1], payload[2], payload[3]]);
                reg_id = Some(reg);
                write_wl_global(&mut stream, reg, 1, "wl_compositor", 4);
                write_wl_global(&mut stream, reg, 2, "xdg_wm_base", 3);
                write_wl_global(&mut stream, reg, 3, "meridian_canvas_manager_v1", 1);
                write_wl_global(&mut stream, reg, 4, "wl_seat", 5);
                write_wl_global(&mut stream, reg, 5, "wl_data_device_manager", 3);
            } else if object == 1 && opcode == 0 && payload.len() >= 4 {
                let cb = u32::from_ne_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let mut reply = Vec::with_capacity(24);
                reply.extend_from_slice(&cb.to_ne_bytes());
                reply.extend_from_slice(&(12_u32 << 16).to_ne_bytes());
                reply.extend_from_slice(&0_u32.to_ne_bytes());
                reply.extend_from_slice(&1_u32.to_ne_bytes());
                reply.extend_from_slice(&((12_u32 << 16) | 1).to_ne_bytes());
                reply.extend_from_slice(&cb.to_ne_bytes());
                let _ = stream.write_all(&reply);
            } else if Some(object) == reg_id && opcode == 0 && payload.len() >= 8 {
                let name = u32::from_ne_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let tail = payload.len() - 4;
                let new_id = u32::from_ne_bytes([
                    payload[tail],
                    payload[tail + 1],
                    payload[tail + 2],
                    payload[tail + 3],
                ]);
                if name == 1 {
                    comp_id = Some(new_id);
                } else if name == 5 {
                    manager_id = Some(new_id);
                }
            } else if Some(object) == manager_id && opcode == 1 && payload.len() >= 4 {
                device_id = Some(u32::from_ne_bytes([
                    payload[0], payload[1], payload[2], payload[3],
                ]));
            } else if Some(object) == comp_id
                && opcode == 0
                && payload.len() >= 4
                && let Some(device) = device_id
            {
                let surf = u32::from_ne_bytes([payload[0], payload[1], payload[2], payload[3]]);
                send_dnd_enter(&mut stream, device, next_offer, surf);
                next_offer += 1;
            }
        }
    }

    struct JoinOnDrop(Option<std::thread::JoinHandle<()>>);

    impl Drop for JoinOnDrop {
        fn drop(&mut self) {
            if let Some(handle) = self.0.take() {
                let _ = handle.join();
            }
        }
    }

    struct CarryHarness {
        display: Display,
        _loop: meridian_loop::Loop,
        _server: JoinOnDrop,
    }

    impl CarryHarness {
        fn new() -> Self {
            let looping = meridian_loop::Loop::new().expect("loop");
            let (client, server_sock) = UnixStream::pair().expect("socket pair");
            let server = std::thread::spawn(move || run_carry_stub_server(server_sock));
            let display = Display::from_socket(client).expect("display");
            Self {
                display,
                _loop: looping,
                _server: JoinOnDrop(Some(server)),
            }
        }

        fn roundtrip(&self) {
            self.display.roundtrip();
        }

        fn create_surface(&self) -> (WlSurface, SurfaceShared) {
            let shared = self.display.shared();
            let told = SurfaceShared::default();
            let surface = shared
                .globals
                .compositor
                .create_surface(&shared.handle, Arc::clone(&told));
            (surface, told)
        }

        fn drain_drag_phases(told: &SurfaceShared) -> Vec<DropPhase> {
            told.lock()
                .expect("surface told")
                .input
                .drain(..)
                .filter_map(|(input, _)| match input {
                    Input::DragData(carry) => Some(carry.phase),
                    _ => None,
                })
                .collect()
        }
    }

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

    #[test]
    fn overlapping_drop_read_destroys_prior_offer_and_emits_left() {
        let harness = CarryHarness::new();
        let (_surface_one, told_one) = harness.create_surface();
        harness.roundtrip();
        let offer_one = harness
            .display
            .shared()
            .heard
            .borrow()
            .taking
            .over
            .as_ref()
            .expect("first offer over")
            .offer
            .clone();
        let _ = CarryHarness::drain_drag_phases(&told_one);

        harness.display.take_carried(Taken {
            taken: true,
            prefers: Some(DropAction::Copy),
        });
        heard(
            &mut harness.display.shared().heard.borrow_mut(),
            wl_data_device::Event::Drop,
        );
        harness.display.read_dropped();
        assert!(
            offer_one.is_alive(),
            "first offer stays alive while reading"
        );

        let (_surface_two, told_two) = harness.create_surface();
        harness.roundtrip();
        let offer_two = harness
            .display
            .shared()
            .heard
            .borrow()
            .taking
            .over
            .as_ref()
            .expect("second offer over")
            .offer
            .clone();
        let _ = CarryHarness::drain_drag_phases(&told_two);

        harness.display.take_carried(Taken {
            taken: true,
            prefers: Some(DropAction::Copy),
        });
        heard(
            &mut harness.display.shared().heard.borrow_mut(),
            wl_data_device::Event::Drop,
        );
        harness.display.read_dropped();

        assert!(
            !offer_one.is_alive(),
            "superseded in-flight drop offer must be destroyed"
        );
        let phases_one = CarryHarness::drain_drag_phases(&told_one);
        assert!(
            phases_one.iter().any(|p| matches!(p, DropPhase::Left)),
            "superseded drop target must receive DropPhase::Left, got {phases_one:?}"
        );
        assert!(
            offer_two.is_alive(),
            "replacement drop offer must remain alive"
        );
    }

    #[test]
    fn stale_source_events_and_cancel_do_not_clobber_newer_own_drag() {
        let harness = CarryHarness::new();
        let (surface, _) = harness.create_surface();
        let (icon, _) = harness.create_surface();
        {
            let shared = harness.display.shared();
            let mut heard = shared.heard.borrow_mut();
            let seat = heard.seats[0].clone();
            heard.pressed = Some((seat, 1));
        }

        let first = harness
            .display
            .lift(
                DropData::Text("first".into()),
                false,
                false,
                &surface,
                &icon,
            )
            .expect("first drag");
        let second = harness
            .display
            .lift(
                DropData::Text("second".into()),
                false,
                false,
                &surface,
                &icon,
            )
            .expect("second drag");

        {
            let shared = harness.display.shared();
            let mut heard = shared.heard.borrow_mut();
            <Heard as Dispatch<WlDataSource, Arc<Load>>>::event(
                &mut heard,
                &first.source,
                wl_data_source::Event::Cancelled,
                &first.load,
                &shared.connection,
                &shared.handle,
            );
            let active = heard
                .taking
                .own
                .as_ref()
                .expect("stale Cancelled must not clear newer own drag");
            assert!(Arc::ptr_eq(active, &second.load));
        }

        harness.display.cancel(first);
        {
            let shared = harness.display.shared();
            let heard = shared.heard.borrow();
            let active = heard
                .taking
                .own
                .as_ref()
                .expect("stale Display::cancel must not clear newer own drag");
            assert!(Arc::ptr_eq(active, &second.load));
        }

        harness.display.cancel(second);
        assert!(
            harness.display.shared().heard.borrow().taking.own.is_none(),
            "canceling the active drag must clear taking.own"
        );
    }
}
