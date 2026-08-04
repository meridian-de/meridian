//! Answers to control requests.

use std::time::{Duration, Instant};

use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, InputTime},
    input::pointer::{AxisFrame, ButtonEvent, MotionEvent},
    reexports::wayland_server::Resource,
    utils::{Physical, Rectangle, SERIAL_COUNTER},
};

use crate::{
    backend::headless::Capture,
    control::{OutputInfo, PointerAction, Rect, Reply, Request, Response, Shot, WindowInfo},
    shell::output_area,
    state::State,
    window::{Window, WindowId, center},
};

/// How long clients have to stop committing before a wait for idle answers.
const QUIET: Duration = Duration::from_millis(120);

impl State {
    pub(crate) fn handle_request(&mut self, request: Request, reply: Reply) {
        let window_missing = |id: WindowId| Response::error(format!("no window with id {id}"));
        let response = match request {
            Request::Windows => Response::Windows(
                self.shell
                    .windows
                    .iter()
                    .filter(|window| window.mapped)
                    .map(|window| self.window_info(window))
                    .collect(),
            ),
            Request::Outputs => Response::Outputs(self.outputs_info()),
            Request::Quit => {
                self.signal.stop();
                Response::Done
            }
            Request::Focus(id)
            | Request::Close(id)
            | Request::Maximize(id, _)
            | Request::Minimize(id, _)
            | Request::Fullscreen(id, _)
            | Request::Move { window: id, .. }
            | Request::Resize { window: id, .. }
                if self.shell.window(id).is_none() =>
            {
                window_missing(id)
            }
            Request::Focus(id) => {
                self.focus(Some(id));
                Response::Done
            }
            Request::Close(id) => {
                self.close(id);
                Response::Done
            }
            Request::Maximize(id, switch) => {
                let current = self.shell.window(id).is_some_and(Window::maximized);
                self.set_maximized(id, switch.apply(current));
                Response::Done
            }
            Request::Fullscreen(id, switch) => {
                let current = self.shell.window(id).is_some_and(Window::fullscreen);
                self.set_fullscreen(id, switch.apply(current));
                Response::Done
            }
            Request::Minimize(id, switch) => {
                let current = self.shell.window(id).is_some_and(|window| window.minimized);
                if switch.apply(current) {
                    self.set_minimized(id, true);
                } else {
                    self.focus(Some(id));
                }
                Response::Done
            }
            Request::Move { window, x, y } => {
                self.move_to(window, (x, y).into());
                Response::Done
            }
            Request::Resize {
                window,
                width,
                height,
            } => {
                self.resize(window, (width, height).into());
                Response::Done
            }
            Request::Pointer(action) => {
                self.inject_pointer(action);
                Response::Done
            }
            Request::Screenshot(shot) => return self.screenshot(shot, reply),
            Request::WaitWindow { pattern, timeout } => {
                let found = self
                    .shell
                    .windows
                    .iter()
                    .find(|window| ready(window, &pattern));
                let Some(window) = found else {
                    self.waits
                        .windows
                        .push((pattern, Instant::now() + timeout, reply));
                    return;
                };
                Response::Window(self.window_info(window))
            }
            Request::WaitIdle { timeout } => {
                let now = Instant::now();
                self.waits.idle.push((now, now + timeout, reply));
                return;
            }
        };
        reply.send(response);
    }

    pub(crate) fn note_commit(&mut self) {
        self.waits.last_commit = Some(Instant::now());
    }

    pub(crate) fn resolve_waits(&mut self) {
        let now = Instant::now();
        let windows = std::mem::take(&mut self.waits.windows);
        for (pattern, deadline, reply) in windows {
            if let Some(window) = self
                .shell
                .windows
                .iter()
                .find(|window| ready(window, &pattern))
            {
                reply.send(Response::Window(self.window_info(window)));
            } else if now >= deadline {
                reply.send(Response::error("timed out"));
            } else {
                self.waits.windows.push((pattern, deadline, reply));
            }
        }
        // Quiet from the request on, so a change it follows has had its commit,
        // and still, with the windows shown at the sizes last asked of them.
        let idle = std::mem::take(&mut self.waits.idle);
        let animating = self.shell.animating();
        let catching_up = self
            .shell
            .windows
            .iter()
            .any(|window| window.shown() && !window.caught_up());
        for (asked, deadline, reply) in idle {
            let since = self.waits.last_commit.map_or(asked, |last| last.max(asked));
            if now.duration_since(since) >= QUIET && !animating && !catching_up {
                reply.send(Response::Done);
            } else if now >= deadline {
                reply.send(Response::error("timed out"));
            } else {
                self.waits.idle.push((asked, deadline, reply));
            }
        }
    }

    fn window_info(&self, window: &Window) -> WindowInfo {
        let frame = window.frame();
        let pid = self
            .display
            .get_client(window.wl_surface().id())
            .ok()
            .and_then(|client| client.get_credentials(&self.display).ok())
            .map_or(0, |credentials| credentials.pid);
        let parent = window
            .parent()
            .and_then(|surface| self.shell.window_by_surface(&surface))
            .map_or(0, |parent| parent.id.0);
        WindowInfo {
            id: window.id,
            app_id: window.app_id(),
            title: window.title(),
            pid,
            focused: self.focused() == Some(window.id),
            minimized: window.minimized,
            maximized: window.maximized(),
            fullscreen: window.fullscreen(),
            modal: window.modal(),
            parent,
            workspace: 1,
            x: frame.loc.x,
            y: frame.loc.y,
            width: frame.size.w,
            height: frame.size.h,
        }
    }

    fn outputs_info(&self) -> Vec<OutputInfo> {
        self.shell
            .outputs
            .iter()
            .enumerate()
            .map(|(index, output)| {
                let area = output_area(output);
                OutputInfo {
                    name: output.name(),
                    x: area.loc.x,
                    y: area.loc.y,
                    width: area.size.w,
                    height: area.size.h,
                    scale: output.current_scale().fractional_scale(),
                    powered: true,
                    primary: index == 0,
                    usable: Rect {
                        x: area.loc.x,
                        y: area.loc.y,
                        width: area.size.w,
                        height: area.size.h,
                    },
                }
            })
            .collect()
    }

    fn screenshot(&mut self, shot: Shot, reply: Reply) {
        let (output, frame) = match shot {
            Shot::Screen => (self.shell.outputs.first().cloned(), None),
            Shot::Output(name) => match self
                .shell
                .outputs
                .iter()
                .find(|output| output.name() == name)
            {
                Some(output) => (Some(output.clone()), None),
                None => return reply.send(Response::error(format!("no output named {name}"))),
            },
            Shot::Window(id) => match self.shell.window(id).map(Window::frame) {
                Some(frame) => (self.output_at(center(frame)), Some(frame)),
                None => return reply.send(Response::error(format!("no window with id {id}"))),
            },
        };
        let Some(output) = output else {
            return reply.send(Response::error("there is no output to capture"));
        };
        let area = output_area(&output);
        let scale = output.current_scale().fractional_scale();
        let whole: Rectangle<i32, Physical> = Rectangle::from_size(
            output
                .current_mode()
                .map(|mode| mode.size)
                .unwrap_or_default(),
        );
        let region = match frame {
            None => whole,
            Some(frame) => {
                let local = Rectangle::new(frame.loc - area.loc, frame.size)
                    .to_physical_precise_round(scale);
                match whole.intersection(local) {
                    Some(region) if !region.is_empty() => region,
                    _ => {
                        return reply.send(Response::error(
                            "the window is outside the output it sits on",
                        ));
                    }
                }
            }
        };
        self.backend.capture(&output, Capture { region, reply });
    }

    fn inject_pointer(&mut self, action: PointerAction) {
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        let time = InputTime::now();
        match action {
            PointerAction::MoveTo { x, y } => {
                self.pointer = (x, y).into();
                let focus = self
                    .window_under(self.pointer)
                    .filter(|&(id, _)| self.shell.modal_child(id).is_none())
                    .and_then(|(_, surface)| surface);
                pointer.motion(
                    self,
                    focus,
                    &MotionEvent {
                        location: self.pointer,
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );
            }
            PointerAction::Press(button) | PointerAction::Release(button) => {
                let pressed = matches!(action, PointerAction::Press(_));
                let button_under = self.titlebar_button_under(self.pointer);
                let under = self.window_under(self.pointer).map(|(id, _)| id);
                // Everything a blocked window would react to goes to its
                // dialog instead, by way of the focus.
                let blocked = under.is_some_and(|id| self.shell.modal_child(id).is_some());
                if pressed {
                    if let Some(id) = under {
                        self.focus(Some(id));
                    }
                    self.pressed_button = button_under.filter(|_| !blocked);
                } else if let Some(pressed) = self.pressed_button.take()
                    && button_under == Some(pressed)
                {
                    self.activate_button(pressed.0, pressed.1);
                }
                if blocked {
                    pointer.frame(self);
                    return;
                }
                pointer.button(
                    self,
                    &ButtonEvent {
                        button,
                        state: if pressed {
                            ButtonState::Pressed
                        } else {
                            ButtonState::Released
                        },
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );
            }
            PointerAction::Scroll { dx, dy } => {
                let frame = AxisFrame::new(time)
                    .source(AxisSource::Wheel)
                    .value(Axis::Horizontal, dx)
                    .value(Axis::Vertical, dy);
                pointer.axis(self, frame);
            }
        }
        pointer.frame(self);
    }
}

/// A window is only handed to a waiter once it has a size, so a screenshot
/// taken right after the wait sees it drawn.
fn ready(window: &Window, pattern: &str) -> bool {
    window.mapped
        && window.frame().size.w > 0
        && (window.app_id().contains(pattern) || window.title().contains(pattern))
}
