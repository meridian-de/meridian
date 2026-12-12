//! The runtime behind a running component, which turns its loop and describes, lays out and draws its surfaces as it changes.

use std::{rc::Rc, time::Instant};

use meridian_style::Style;
use wayland_client::protocol::wl_surface::WlSurface;

use super::{
    Carrying, Component, Context, Heard, Runtime, Shell, Shown, State,
    describe::{describe, leave},
};
use crate::{
    access,
    access::{Asked, Request},
    focus::Clip,
    haptics::Haptic,
    input::Lift,
    sender::Command,
    subscription::{Subscribed, Subscription},
    surface::Showing,
    view::Key,
};

struct RenderPhase1<M> {
    style: Style,
    more: bool,
    wakes: Vec<Instant>,
    told: Vec<M>,
    pending_subscriptions: Option<(Subscribed, Vec<Subscription<M>>)>,
}

struct RenderPhase2 {
    again: bool,
    hid: bool,
    telling: bool,
    needs_flush: bool,
    wake_at: Option<Instant>,
    activate_surface: Option<WlSurface>,
    showing: bool,
}

#[derive(Default)]
pub(super) struct WakeSlot {
    armed: Option<(Instant, meridian_loop::Source)>,
}

impl WakeSlot {
    pub(super) fn arm(
        &mut self,
        deadline: Instant,
        now: Instant,
        on_fire: impl FnOnce() + 'static,
    ) -> bool {
        if self
            .armed
            .as_ref()
            .is_some_and(|(at, _)| *at <= deadline && (*at > now || deadline <= now))
        {
            return false;
        }
        let wait = deadline.saturating_duration_since(now);
        let source = meridian_loop::after(wait, on_fire);
        self.armed = Some((deadline, source));
        true
    }

    pub(super) fn clear(&mut self) {
        self.armed = None;
    }
}

pub(super) fn schedule<C: Component + 'static>(running: &Rc<Runtime<C>>) {
    if running.scheduled.replace(true) {
        return;
    }
    let weak = Rc::downgrade(running);
    meridian_loop::idle(move || {
        if let Some(running) = weak.upgrade() {
            running.scheduled.set(false);
            running.render();
        }
    });
}

fn motion_pace(rendering: &meridian_style::Rendering) -> f64 {
    if !rendering.animations || rendering.reduced_motion {
        f64::INFINITY
    } else {
        rendering.speed
    }
}

impl<C: Component + 'static> Runtime<C> {
    fn follow_choices(&self, state: &mut State<C>, refresh_session: bool) {
        if refresh_session {
            self.session_choices.set(self.session.choices());
        }
        let choices = state.component.choices(self.session_choices.get());
        let style_changed = if choices == self.applied_choices.get() {
            false
        } else {
            self.applied_choices.set(choices);
            let style = Style::new(choices);
            let changed = self.style.replace(style) != style;
            if changed {
                state.described = false;
            }
            changed
        };
        if style_changed || refresh_session {
            let rendering = self.session.rendering();
            self.motion_pace.set(motion_pace(&rendering));
            self.display.follow_rendering(
                &rendering,
                self.style.get().glass(meridian_style::Tier::Card).fill,
                &choices,
            );
        }
    }

    fn restyle(&self, state: &mut State<C>) {
        self.follow_choices(state, true);
        let (interface, scale) = self.session.text();
        let monospace = self.session.monospace_font();
        if state
            .typesetter
            .follow_session_fonts(&interface, &monospace, scale)
        {
            for shown in &mut state.shown {
                shown.root.retypeset();
            }
            state.described = false;
        }
    }

    fn render(self: &Rc<Self>) {
        struct Rendering(Rc<std::cell::Cell<bool>>);
        impl Drop for Rendering {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        self.rendering.set(true);
        let _rendering = Rendering(Rc::clone(&self.rendering));
        let now = Instant::now();
        let phase1 = self.update_and_describe(now);
        if let Some((mut subscribed, listed)) = phase1.pending_subscriptions {
            subscribed.follow(listed, &self.sender);
            self.state.borrow_mut().subscribed = subscribed;
        }
        let phase2 = self.draw_and_collect(&phase1.style, now, phase1.wakes, phase1.told);
        self.sync_wake(phase2.wake_at);
        if phase2.needs_flush {
            self.display.flush();
        }
        self.display.redraw_due();
        self.finish_drawn(phase2.activate_surface, phase2.showing);
        if phase2.again || phase1.more || phase2.hid || phase2.telling {
            schedule(self);
        }
    }

    fn update_and_describe(&self, now: Instant) -> RenderPhase1<C::Message> {
        let state = &mut *self.state.borrow_mut();
        let (messages, wakes, more, used_by_touch) = self.take_input_turn(state, now);
        let compositor_touch = self.display.compositor_touch();
        let compositor_changed = if compositor_touch == state.last_compositor_touch {
            None
        } else {
            state.last_compositor_touch = compositor_touch;
            compositor_touch
        };
        let active_press = state
            .shown
            .iter()
            .any(|shown| shown.drawn.has_active_presses());
        let densified = state.follow_density(used_by_touch.or(compositor_changed), active_press);
        let mut changed = state.component.poll_internal();
        changed |= densified;
        for message in messages {
            changed |= state.component.update_changed(message);
        }
        changed |= state.component.poll_internal();
        if changed {
            state.described = false;
        }
        if self.restyled.take() {
            self.restyle(state);
        } else if !state.described {
            self.follow_choices(state, false);
        }
        let style = self.style.get();
        let mut told = Vec::new();
        let pending_subscriptions = if state.described {
            None
        } else {
            let listed = self.describe_and_bind(state, &style, &mut told);
            let subscribed = std::mem::replace(&mut state.subscribed, Subscribed::new());
            Some((subscribed, listed))
        };
        RenderPhase1 {
            style,
            more,
            wakes,
            told,
            pending_subscriptions,
        }
    }

    fn draw_and_collect(
        &self,
        style: &Style,
        now: Instant,
        wakes: Vec<Instant>,
        mut told: Vec<C::Message>,
    ) -> RenderPhase2 {
        let state = &mut *self.state.borrow_mut();
        let mut needs_flush = self.command(state);
        for carrying in state
            .carrying
            .iter_mut()
            .filter(|carrying| carrying.lifted.answered())
        {
            carrying.follow();
            carrying.draw(&self.display, &mut state.typesetter, style);
        }
        let (again, draw_flush) = self.draw_due(state, style, &mut told);
        needs_flush |= draw_flush;
        // After drawing, which marks what the pointer is on, and with the
        // views as the component last described them.
        let expiry = expire(state, now, &mut told);
        let wake_at = wakes.into_iter().chain(expiry).min();
        let hid = leave(&mut state.shown, &mut told);
        let (activate_surface, showing) = drawn_snapshot(&state.shown);
        let telling = !told.is_empty();
        state.told.append(&mut told);
        RenderPhase2 {
            again,
            hid,
            telling,
            needs_flush,
            wake_at,
            activate_surface,
            showing,
        }
    }

    fn take_input_turn(
        &self,
        state: &mut State<C>,
        now: Instant,
    ) -> (Vec<C::Message>, Vec<Instant>, bool, Option<bool>) {
        let mut messages = std::mem::take(&mut state.told);
        let mut wakes = Vec::new();
        let mut clips = Vec::new();
        let mut lifts = Vec::new();
        let mut taking = None;
        let mut more = false;
        let mut felt = Vec::new();
        let mut used_by_touch = None;
        if self.restyled.get() {
            self.motion_pace.set(motion_pace(&self.session.rendering()));
        }
        let motion_pace = self.motion_pace.get();
        for shown in &mut state.shown {
            shown.drawn.set_pace(motion_pace);
            let mut heard = Heard {
                now,
                typesetter: &mut state.typesetter,
                told: &mut messages,
                wakes: &mut wakes,
                clips: &mut clips,
                lifts: &mut lifts,
                taking: &mut taking,
                more: &mut more,
                felt: &mut felt,
                used_by_touch: &mut used_by_touch,
                touch: state.touch,
            };
            let settled = shown.drawn.take(
                shown.surface.showing(),
                (&mut shown.root, &mut shown.gone),
                None,
                false,
                &mut heard,
            );
            shown.left |= shown
                .leaving
                .is_some_and(|cookie| settled.contains(&cookie));
            shown.ask_window(&self.display);
            messages.extend(shown.window_told());
        }
        leave(&mut state.shown, &mut messages);
        if let Some(taken) = taking {
            self.display.take_carried(taken);
        }
        self.carry(state, lifts, more, &mut messages);
        self.ask_display(clips, felt);
        // Taken after what the fingers did, which comes first.
        messages.append(&mut self.inbox.borrow_mut());
        (messages, wakes, more, used_by_touch)
    }

    fn describe_and_bind(
        &self,
        state: &mut State<C>,
        style: &Style,
        told: &mut Vec<C::Message>,
    ) -> Vec<Subscription<C::Message>> {
        state.described = true;
        crate::density::describing(state.touch);
        let cx = Context::of(style);
        let mut surfaces = state.component.view(&cx);
        for surface in &mut surfaces {
            surface.in_style(style);
        }
        describe(
            &self.display,
            &self.asked,
            &mut state.shown,
            surfaces,
            &mut state.typesetter,
            told,
        );
        for shown in &state.shown {
            let pushed = Rc::clone(&shown.access_pushed);
            let active = shown.access.as_ref().map(access::Window::active);
            let rendering = Rc::clone(&self.rendering);
            let sender = self.sender.clone();
            let on_access: Rc<dyn Fn()> = Rc::new(move || {
                if !active
                    .as_ref()
                    .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
                {
                    return;
                }
                pushed.set(true);
                if !rendering.get() {
                    sender.wake();
                }
            });
            let handle_pushed = Rc::clone(&shown.handle_pushed);
            let rendering = Rc::clone(&self.rendering);
            let sender = self.sender.clone();
            let on_widget: Rc<dyn Fn()> = Rc::new(move || {
                handle_pushed.set(true);
                if !rendering.get() {
                    sender.wake();
                }
            });
            access::bind_handles(&shown.root, &on_access, &on_widget);
        }
        state.component.subscriptions(&cx)
    }

    fn command(&self, state: &mut State<C>) -> bool {
        let mut needs_flush = false;
        let commands = std::mem::take(&mut *self.sender.asks().commands.borrow_mut());
        for command in commands {
            let mut shown = state
                .shown
                .iter_mut()
                .filter(|shown| shown.leaving.is_none());
            match command {
                Command::Focus(key, typing) => {
                    if !shown.any(|shown| shown.root.ask_focus_keyed(key, typing)) {
                        tracing::warn!("no view keyed {key:?} to focus");
                    }
                }
                Command::Reveal(key, centered) => {
                    if !shown.any(|shown| shown.root.reveal_keyed(key, centered)) {
                        tracing::warn!("no view keyed {key:?} to bring into sight");
                    }
                }
                Command::Open(uri) => {
                    let not_opened = self.sender.asks().not_opened.borrow().clone();
                    Command::open(&self.display, &uri, not_opened);
                }
                Command::OpenIn(app_id, uri) => {
                    let not_opened = self.sender.asks().not_opened.borrow().clone();
                    Command::open_in(&self.display, &app_id, &uri, not_opened);
                }
                Command::CarryWindow(key) => {
                    let window = shown.find_map(|shown| match &shown.surface {
                        Shell::Window { surface, .. } if shown.key == key => Some(surface),
                        _ => None,
                    });
                    let carrying = state.carrying.last_mut().filter(|carrying| {
                        carrying.lifted.carries_windows() && !carrying.lifted.ended()
                    });
                    if let (Some(window), Some(carrying)) = (window, carrying) {
                        let (x, y) = carrying.lifting.from;
                        carrying
                            .lifted
                            .carry(window.toplevel(), (x.round() as i32, y.round() as i32));
                        carrying.carried_window = Some(key);
                        needs_flush = true;
                    }
                }
                Command::Fullscreen(fullscreen) => {
                    let window = shown.find_map(|shown| match &shown.surface {
                        Shell::Window { surface, .. } => Some(surface),
                        _ => None,
                    });
                    if let Some(window) = window {
                        window.set_fullscreen(fullscreen);
                        needs_flush = true;
                    } else {
                        tracing::warn!("a component has no window to make fullscreen");
                    }
                }
                Command::Bell => {
                    let surface = shown.find_map(|shown| match &shown.surface {
                        Shell::Window { surface, .. } => Some(surface.wl_surface()),
                        _ => None,
                    });
                    self.display.ring_bell(surface);
                }
                Command::Activate(token) => {
                    if let Some(surface) = shown.find_map(|shown| match &shown.surface {
                        Shell::Window { surface, .. } => Some(surface.wl_surface()),
                        _ => None,
                    }) {
                        self.display
                            .activate((!token.is_empty()).then_some(token), surface);
                    }
                }
                Command::ActivateWindow(key, token) => {
                    if let Some(surface) = shown.find_map(|shown| match &shown.surface {
                        Shell::Window { surface, .. } if shown.key == key => {
                            Some(surface.wl_surface())
                        }
                        _ => None,
                    }) {
                        self.display
                            .activate((!token.is_empty()).then_some(token), surface);
                    }
                }
                Command::CopyText(text) => self.display.copy(text),
                Command::ReadClipboardText(done) => self.display.read_clipboard_text(done),
                Command::ReadClipboardImage(done) => self.display.read_clipboard_image(done),
                Command::ReadClipboardFiles(done) => self.display.read_clipboard_files(done),
            }
        }
        needs_flush
    }

    /// Draws each surface the compositor showed what it last committed, the
    /// rest once it has, telling the component in `told` what came of it:
    /// whether input is to be taken again, the focus moved since it was
    /// marked or keys held for drawing.
    fn draw_due(
        &self,
        state: &mut State<C>,
        style: &Style,
        told: &mut Vec<C::Message>,
    ) -> (bool, bool) {
        let mut again = false;
        let mut needs_flush = false;
        for shown in &mut state.shown {
            let held = shown.drawn.keys_held();
            let draws = shown.draws_now();
            if draws {
                shown.draw(&self.display, &mut state.typesetter, style);
                again |= held && !shown.drawn.keys_held();
                if !shown.drawn_once && shown.drawn.root.is_some() {
                    shown.drawn_once = true;
                    told.extend(shown.told_shown.take());
                }
            }
            told.extend(shown.copied(&self.display));
            if shown.leaving.is_none() && !shown.hidden {
                if draws {
                    again |= shown.drawn.tell_focus(&mut shown.root, told);
                    shown.root.tell_laid_out(told);
                    shown.drawn.tell_settled(&mut shown.root, told);
                }
                told.extend(shown.output_told(&self.display));
                told.extend(shown.covered_told());
                if draws {
                    shown.handle_pushed.set(false);
                    told.extend(shown.measured_told().into_iter().flatten());
                    if shown.access_pushed.replace(false) {
                        shown.access_stale = true;
                    }
                    shown.tell_access();
                } else {
                    if shown.handle_pushed.replace(false) {
                        shown
                            .surface
                            .showing()
                            .want_cursor(shown.drawn.fingers.cursor(&shown.root));
                        if shown.drawn.text_input.tell(
                            &mut shown.root,
                            &shown.drawn.focus,
                            &mut state.typesetter,
                        ) {
                            needs_flush = true;
                        }
                    }
                    if shown.access_pushed.replace(false) {
                        shown.access_stale = true;
                        shown.tell_access();
                    }
                }
            }
        }
        (again, needs_flush)
    }

    fn finish_drawn(&self, activate_surface: Option<WlSurface>, showing: bool) {
        self.display.show_cursors();
        if let Some(surface) = activate_surface
            && let Some(present) = self.presenting.take()
        {
            self.display.activate(present.token, &surface);
        }
        if self.showing.replace(showing) != showing {
            let callback = self.on_showing.borrow_mut().take();
            if let Some(changed) = callback {
                changed(showing);
                let mut slot = self.on_showing.borrow_mut();
                if slot.is_none() {
                    *slot = Some(changed);
                }
            }
        }
    }

    fn carry(
        &self,
        state: &mut State<C>,
        lifts: Vec<(Lift<C::Message>, WlSurface)>,
        more: bool,
        messages: &mut Vec<C::Message>,
    ) {
        for (lift, origin) in lifts {
            match Carrying::lift(&self.display, lift, &origin, &mut state.typesetter) {
                Ok(carrying) => state.carrying.push(carrying),
                Err(ended) => messages.extend(ended),
            }
        }
        // Turned down after it was taken up, as it may be let go of in the
        // same breath; and ended only once the input heard before the end
        // is taken, which may be the press let go of as it was turned down.
        let (ended, carrying) = std::mem::take(&mut state.carrying)
            .into_iter()
            .partition::<Vec<_>, _>(|carrying| {
                carrying.turned_down.get()
                    || carrying.lifted.escaped()
                    || (!more && carrying.lifted.ended())
            });
        state.carrying = carrying;
        for carrying in ended {
            if carrying.turned_down.get() || carrying.lifted.escaped() {
                messages.extend(carrying.refused);
                self.display.cancel(carrying.lifted);
            } else {
                // Where no window went along, one is made once it is let
                // go of where nothing takes it.
                if !carrying.lifted.carries_windows() && carrying.lifted.went_nowhere() {
                    messages.extend(carrying.detach);
                }
                messages.extend(carrying.ended);
            }
        }
        for carrying in &mut state.carrying {
            let shown = |key: Key| {
                state
                    .shown
                    .iter()
                    .any(|shown| shown.key == key && shown.leaving.is_none())
            };
            if carrying.carried_window.is_some_and(|key| !shown(key)) {
                carrying.carried_window = None;
                carrying.detached = false;
            }
            let lifted = &carrying.lifted;
            if !carrying.detached
                && lifted.carries_windows()
                && lifted.answered()
                && !lifted.over_own()
                && !lifted.ended()
                && let Some(detach) = carrying.detach.clone()
            {
                carrying.detached = true;
                messages.push(detach);
            }
        }
    }

    pub(super) fn accessed(self: &Rc<Self>, key: Key, request: Request) {
        if let Request::Act(request) = request {
            let mut state = self.state.borrow_mut();
            let Some(shown) = state
                .shown
                .iter_mut()
                .find(|shown| shown.key == key && shown.leaving.is_none())
            else {
                return;
            };
            match access::act(&shown.root, &request) {
                Some(Asked::Told(messages)) => self.inbox.borrow_mut().extend(messages),
                Some(Asked::Ran) => {}
                Some(Asked::PickedRan(anchor)) => {
                    let inbox = &mut *self.inbox.borrow_mut();
                    shown.drawn.close(&mut shown.root, anchor, inbox);
                }
                Some(Asked::Focus(id)) => shown.drawn.focus.focus_on(id),
                Some(Asked::Open(id, told)) => {
                    self.inbox.borrow_mut().extend(told);
                    shown.root.open_popover(id, false);
                }
                Some(Asked::Switch(id, page)) => {
                    shown.root.switch_stack(id, page);
                }
                Some(Asked::ToggleReveal(id)) => {
                    shown.root.toggle_reveal(id);
                }
                Some(Asked::ToggleExpand(id)) => {
                    shown.root.toggle_expand(id);
                }
                Some(Asked::Picked(message, anchor)) => {
                    let inbox = &mut *self.inbox.borrow_mut();
                    inbox.push(message);
                    shown.drawn.close(&mut shown.root, anchor, inbox);
                }
                None => return,
            }
        }
        // A tree asked for goes to the adapter as the surfaces are drawn.
        if let Some(shown) = self
            .state
            .borrow_mut()
            .shown
            .iter_mut()
            .find(|shown| shown.key == key)
        {
            shown.access_stale = true;
        }
        schedule(self);
    }

    fn ask_display(&self, clips: Vec<Clip>, felt: Vec<Haptic>) {
        for clip in clips {
            match clip {
                Clip::Paste(_) => self.display.paste(),
                Clip::Copy(text) => self.display.copy(text),
            }
        }
        for feel in felt {
            self.display.feel(feel);
        }
    }

    fn sync_wake(self: &Rc<Self>, next: Option<Instant>) {
        let mut slot = self.next_wake.borrow_mut();
        let Some(then) = next else {
            slot.clear();
            return;
        };
        let weak = Rc::downgrade(self);
        slot.arm(then, Instant::now(), move || {
            if let Some(running) = weak.upgrade() {
                running.next_wake.borrow_mut().clear();
                schedule(&running);
            }
        });
    }
}

fn drawn_snapshot<M>(shown: &[Shown<M>]) -> (Option<WlSurface>, bool) {
    let activate = shown
        .iter()
        .find(|shown| {
            shown.leaving.is_none()
                && !shown.hidden
                && matches!(shown.surface, Shell::Window { .. })
        })
        .map(|window| window.surface.showing().wl_surface().clone());
    let showing = shown
        .iter()
        .any(|shown| shown.leaving.is_none() && !shown.hidden);
    (activate, showing)
}

fn expire<C: Component>(
    state: &mut State<C>,
    now: Instant,
    told: &mut Vec<C::Message>,
) -> Option<Instant> {
    let blinks_until = (state.shown.iter())
        .filter_map(|shown| shown.drawn.blinks_until())
        .min();
    (state.shown.iter_mut())
        .filter_map(|shown| shown.root.expire(now, told))
        .chain(blinks_until)
        .min()
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::{Duration, Instant},
    };

    use super::WakeSlot;

    fn spin_for(event_loop: &mut meridian_loop::Loop, duration: Duration) {
        let until = Instant::now() + duration;
        while let Some(remaining) = until.checked_duration_since(Instant::now()) {
            event_loop
                .turn(Some(remaining.min(Duration::from_millis(10))))
                .expect("loop turns");
        }
    }

    #[test]
    fn wake_slot_coalesces_later_deadlines_into_one_timer() {
        let mut event_loop = meridian_loop::Loop::new().expect("event loop");
        let slot = Rc::new(RefCell::new(WakeSlot::default()));
        let fired = Rc::new(Cell::new(0_usize));
        let start = Instant::now();

        for step in 0..20_u64 {
            let deadline = start + Duration::from_millis(25 + step * 5);
            let slot_ref = Rc::clone(&slot);
            let fired_ref = Rc::clone(&fired);
            let armed = slot.borrow_mut().arm(deadline, start, move || {
                slot_ref.borrow_mut().clear();
                fired_ref.set(fired_ref.get() + 1);
            });
            assert_eq!(
                armed,
                step == 0,
                "later deadline {step} must reuse the existing armed timer"
            );
        }

        spin_for(&mut event_loop, Duration::from_millis(150));
        assert_eq!(fired.get(), 1, "only one coalesced timer should fire");
    }

    #[test]
    fn wake_slot_rearms_earlier_deadline_and_cancels_replaced_or_cleared_timer() {
        let mut event_loop = meridian_loop::Loop::new().expect("event loop");
        let slot = Rc::new(RefCell::new(WakeSlot::default()));
        let first_fired = Rc::new(Cell::new(0_usize));
        let second_fired = Rc::new(Cell::new(0_usize));
        let cleared_fired = Rc::new(Cell::new(0_usize));
        let start = Instant::now();

        let later = Rc::clone(&first_fired);
        assert!(
            slot.borrow_mut()
                .arm(start + Duration::from_millis(70), start, move || {
                    later.set(later.get() + 1);
                })
        );

        let slot_ref = Rc::clone(&slot);
        let earlier = Rc::clone(&second_fired);
        assert!(
            slot.borrow_mut()
                .arm(start + Duration::from_millis(15), start, move || {
                    slot_ref.borrow_mut().clear();
                    earlier.set(earlier.get() + 1);
                })
        );

        spin_for(&mut event_loop, Duration::from_millis(100));
        assert_eq!(second_fired.get(), 1, "earlier deadline must fire");
        assert_eq!(first_fired.get(), 0, "replaced timer must be canceled");

        let now = Instant::now();
        let canceled = Rc::clone(&cleared_fired);
        assert!(
            slot.borrow_mut()
                .arm(now + Duration::from_millis(15), now, move || {
                    canceled.set(canceled.get() + 1);
                })
        );
        slot.borrow_mut().clear();
        spin_for(&mut event_loop, Duration::from_millis(40));
        assert_eq!(cleared_fired.get(), 0, "cleared timer must not fire");
    }

    #[cfg(feature = "own-drawing")]
    fn write_wl_global(
        stream: &mut std::os::unix::net::UnixStream,
        registry: u32,
        name: u32,
        interface: &str,
        version: u32,
    ) -> std::io::Result<()> {
        use std::io::Write;

        let str_len = interface.len() + 1;
        let padded = (str_len + 3) & !3;
        let size = u32::try_from(8 + 4 + 4 + padded + 4).expect("global size");
        let mut msg = Vec::with_capacity(size as usize);
        msg.extend_from_slice(&registry.to_ne_bytes());
        msg.extend_from_slice(&(size << 16).to_ne_bytes());
        msg.extend_from_slice(&name.to_ne_bytes());
        msg.extend_from_slice(&u32::try_from(str_len).expect("str len").to_ne_bytes());
        msg.extend_from_slice(interface.as_bytes());
        msg.resize(msg.len() + (padded - interface.len()), 0);
        msg.extend_from_slice(&version.to_ne_bytes());
        stream.write_all(&msg)
    }

    #[cfg(feature = "own-drawing")]
    fn run_idle_own_drawing_server(mut stream: std::os::unix::net::UnixStream) {
        use std::io::{Read, Write};

        let mut header = [0_u8; 8];
        let mut payload = Vec::new();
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
                let _ = write_wl_global(&mut stream, reg, 1, "wl_compositor", 4);
                let _ = write_wl_global(&mut stream, reg, 2, "xdg_wm_base", 3);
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
            }
        }
    }

    #[cfg(feature = "own-drawing")]
    #[test]
    fn own_drawing_copy_surface_delivers_on_idle_display() {
        use crate::{
            WidgetLayout, WidgetLook,
            surface::{Component, CopyError, Running, Surface, copy},
        };

        #[derive(Clone)]
        enum Msg {
            Start,
            Copied(Result<crate::Pixels, CopyError>),
        }

        struct CopyOnly {
            want_copy: bool,
            copied: Option<Result<crate::Pixels, CopyError>>,
        }

        impl Component for CopyOnly {
            type Message = Msg;

            fn update(&mut self, message: Self::Message) {
                match message {
                    Msg::Start => self.want_copy = true,
                    Msg::Copied(result) => self.copied = Some(result),
                }
            }

            fn view(&self, _: &crate::Context) -> Vec<Surface<Self::Message>> {
                if !self.want_copy || self.copied.is_some() {
                    return Vec::new();
                }
                vec![copy(
                    "idle-copy",
                    (10, 10),
                    1.0,
                    crate::empty()
                        .min_size(10.0, 10.0)
                        .background([1.0, 0.0, 0.0, 1.0]),
                    Msg::Copied,
                )]
            }
        }

        let mut event_loop = meridian_loop::Loop::new().expect("event loop");
        let (client, server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let server_thread = std::thread::spawn(move || run_idle_own_drawing_server(server));
        let display = crate::Display::from_socket(client).expect("own-drawing display");
        assert!(display.draws_itself(), "test display must use OwnDrawing");

        let app = Running::new(&display, |_| CopyOnly {
            want_copy: false,
            copied: None,
        });
        spin_for(&mut event_loop, Duration::from_millis(100));
        app.sender().send(Msg::Start);
        event_loop
            .turn(Some(Duration::ZERO))
            .expect("copy render turn");
        let scheduled = app.0.scheduled.get();
        let after_first_turn = app.with(|state| state.copied.is_some());
        event_loop
            .turn(Some(Duration::ZERO))
            .expect("copy delivery turn");
        let delivered = app.with(|state| state.copied.clone());
        drop(app);
        drop(display);
        server_thread.join().expect("server thread");

        assert!(
            scheduled || after_first_turn,
            "synchronous own-drawing copy must schedule delivery immediately (scheduled={scheduled}, after_first_turn={after_first_turn})"
        );
        let pixels = delivered
            .expect("on_copied must fire on the next idle turn without Wayland events")
            .expect("own-drawing copy succeeded");
        assert_eq!((pixels.width, pixels.height), (10, 10));
        let at = (5 * pixels.stride + 5 * 4) as usize;
        assert_eq!(&pixels.bytes[at..at + 4], &[0x00, 0x00, 0xFF, 0xFF]);
    }

    #[test]
    fn motion_pace_reflects_animations_reduced_motion_and_speed() {
        use meridian_style::Rendering;

        let base = Rendering {
            hinting: String::new(),
            icon_theme: String::new(),
            animations: true,
            speed: 1.5,
            reduced_motion: false,
        };
        assert!((super::motion_pace(&base) - 1.5).abs() < f64::EPSILON);
        assert!(
            super::motion_pace(&Rendering {
                animations: false,
                ..base.clone()
            })
            .is_infinite()
        );
        assert!(
            super::motion_pace(&Rendering {
                reduced_motion: true,
                ..base
            })
            .is_infinite()
        );
    }

    #[cfg(feature = "own-drawing")]
    #[test]
    fn follow_choices_reuses_cached_style_when_unchanged_and_updates_when_flipped() {
        use meridian_style::{Choices, Scheme, Style};

        use crate::surface::{Component, Running, Surface};

        struct ChoiceSwitch {
            dark: bool,
        }

        impl Component for ChoiceSwitch {
            type Message = ();

            fn choices(&self, mut session: Choices) -> Choices {
                session.scheme = if self.dark {
                    Scheme::Dark
                } else {
                    Scheme::Light
                };
                session
            }

            fn update(&mut self, (): Self::Message) {}

            fn view(&self, _: &crate::Context) -> Vec<Surface<Self::Message>> {
                Vec::new()
            }
        }

        let event_loop = meridian_loop::Loop::new().expect("event loop");
        let (client, server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let server_thread = std::thread::spawn(move || run_idle_own_drawing_server(server));
        let display = crate::Display::from_socket(client).expect("own-drawing display");

        let app = Running::new(&display, |_| ChoiceSwitch { dark: false });
        assert_eq!(app.0.applied_choices.get().scheme, Scheme::Light);
        assert_eq!(app.0.style.get().scheme, Scheme::Light);

        {
            let mut state = app.0.state.borrow_mut();
            let sentinel = Style::new(Choices {
                scheme: Scheme::Dark,
                ..app.0.applied_choices.get()
            });
            app.0.style.set(sentinel);
            state.described = true;
            app.0.follow_choices(&mut state, false);
            assert_eq!(
                app.0.style.get(),
                sentinel,
                "follow_choices must skip Style::new when choices match applied_choices"
            );
            assert!(state.described);

            app.0.style.set(Style::new(app.0.applied_choices.get()));
            state.component.dark = true;
            state.described = true;
            app.0.follow_choices(&mut state, false);
            assert_eq!(app.0.applied_choices.get().scheme, Scheme::Dark);
            assert_eq!(app.0.style.get().scheme, Scheme::Dark);
            assert!(!state.described);
        }

        drop(app);
        drop(display);
        server_thread.join().expect("server thread");
        drop(event_loop);
    }

    #[cfg(feature = "own-drawing")]
    #[test]
    fn subscription_start_and_on_showing_may_read_running_without_borrow_panic() {
        use crate::surface::{Component, Running, Surface, copy};

        #[derive(Clone)]
        struct Handle {
            app: Rc<RefCell<Option<Running<Reenter>>>>,
            read: Rc<Cell<bool>>,
        }

        impl PartialEq for Handle {
            fn eq(&self, other: &Self) -> bool {
                Rc::ptr_eq(&self.app, &other.app)
            }
        }

        struct Reenter {
            marker: u32,
            app: Rc<RefCell<Option<Running<Reenter>>>>,
            sub_read: Rc<Cell<bool>>,
        }

        impl Component for Reenter {
            type Message = ();

            fn update(&mut self, (): Self::Message) {}

            fn view(&self, _: &crate::Context) -> Vec<Surface<Self::Message>> {
                vec![copy("reenter", (8, 8), 1.0, crate::empty(), |_| ())]
            }

            fn subscriptions(&self, _: &crate::Context) -> Vec<crate::Subscription<Self::Message>> {
                let handle = Handle {
                    app: Rc::clone(&self.app),
                    read: Rc::clone(&self.sub_read),
                };
                vec![crate::Subscription::new(handle, |handle, _| {
                    if let Some(running) = handle.app.borrow().as_ref() {
                        assert_eq!(running.with(|c| c.marker), 42);
                        let _ = running.wl_surface("reenter");
                        handle.read.set(true);
                    }
                })]
            }
        }

        let mut event_loop = meridian_loop::Loop::new().expect("event loop");
        let (client, server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let server_thread = std::thread::spawn(move || run_idle_own_drawing_server(server));
        let display = crate::Display::from_socket(client).expect("own-drawing display");

        let slot: Rc<RefCell<Option<Running<Reenter>>>> = Rc::default();
        let sub_read = Rc::new(Cell::new(false));
        let showing_read = Rc::new(Cell::new(false));

        let app = Running::new(&display, |_| Reenter {
            marker: 42,
            app: Rc::clone(&slot),
            sub_read: Rc::clone(&sub_read),
        });
        let slot_for_showing = Rc::clone(&slot);
        let flag_for_showing = Rc::clone(&showing_read);
        app.on_showing(move |showing| {
            assert!(showing);
            if let Some(running) = slot_for_showing.borrow().as_ref() {
                assert_eq!(running.with(|c| c.marker), 42);
                let _ = running.wl_surface("reenter");
                flag_for_showing.set(true);
            }
        });
        *slot.borrow_mut() = Some(app);

        event_loop
            .turn(Some(Duration::from_millis(50)))
            .expect("render turn");

        *slot.borrow_mut() = None;
        drop(display);
        server_thread.join().expect("server thread");

        assert!(sub_read.get(), "Subscription::start must read Running");
        assert!(showing_read.get(), "on_showing must read Running");
    }
}
