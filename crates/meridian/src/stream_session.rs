//! A session taken over by a stream: everything moves to a display made for it
//! and the monitors leave the layout, so that nobody in the room sees or uses
//! the session and a game needs no placing. Someone at the PC brings up the lock
//! screen, on the monitors alone, while the stream goes on; unlocking there hands
//! the session back, with every window where it was.
//!
//! Connecting took the password, so a session locked is opened for the stream.
//! Locked from the stream's side it shows the lock there, and the password typed
//! there opens it again.

use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use zbus::message::{Flags, Message};

use crate::{
    geometry::{Logical, Physical, Point, Rectangle, Size},
    outputs::{Change, Mode, Output, Setting, carried},
    seat::{
        events::{InputTime, KeyState},
        keyboard::{Keycode, KeysAside},
    },
    session::{self, BusType},
    shell::output_area,
    state::State,
    window::WindowId,
};

const DISPLAY_NAME: &str = "STREAM-1";
const AWAKE: Duration = Duration::from_secs(30);

/// The display a stream asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wanted {
    pub size: Size<i32, Physical>,
    pub millihertz: i32,
    pub scale: f64,
}

#[derive(Debug)]
struct Home {
    window: WindowId,
    output: Output,
    area: Rectangle<i32, Logical>,
    location: Point<i32, Logical>,
    floating: Option<Rectangle<i32, Logical>>,
    workspace: Option<usize>,
}

pub struct StreamSession {
    display: Output,
    monitors: Vec<(Output, Change)>,
    homes: Vec<Home>,
    awake_until: Option<Instant>,
    keys: Option<KeysAside>,
    last_key_at_pc: bool,
}

impl StreamSession {
    /// Whether someone at the PC has the monitors lit.
    pub fn awake(&self) -> bool {
        self.awake_until.is_some()
    }
}

impl State {
    /// Moves the session to a display as `wanted`, or fits the one it is on
    /// already, for the stream that gave the password: a lock is opened for it.
    ///
    /// # Errors
    /// When the display cannot be made.
    pub(crate) fn take_session(&mut self, wanted: Wanted) -> anyhow::Result<Output> {
        self.open_lock_for_stream();
        if let Some(session) = &self.stream_session {
            let display = session.display.clone();
            self.fit_stream_display(&display, wanted)?;
            self.set_lit(&display, true);
            return Ok(display);
        }
        let monitors: Vec<(Output, Change)> = self
            .heads
            .iter()
            .filter(|head| self.enabled(&head.output))
            .map(|head| (head.output.clone(), as_it_is(self, &head.output)))
            .collect();
        let homes = self.window_homes();
        let display = self.add_output(
            Some(wanted.size),
            Some(wanted.millihertz),
            Some(DISPLAY_NAME),
        )?;
        self.shell.stream_display = Some(display.clone());
        self.stream_session = Some(StreamSession {
            display: display.clone(),
            monitors: monitors.clone(),
            homes,
            awake_until: None,
            keys: None,
            last_key_at_pc: false,
        });
        let mut settings: Vec<(Output, Setting)> = monitors
            .into_iter()
            .map(|(monitor, _)| (monitor, Setting::Disabled))
            .collect();
        settings.push((
            display.clone(),
            Setting::Enabled(Change {
                position: Some((0, 0).into()),
                scale: Some(wanted.scale),
                ..Change::default()
            }),
        ));
        if let Err(error) = self.configure_outputs(settings, false) {
            self.hand_session_back();
            return Err(error.into());
        }
        let area = output_area(&display).to_f64();
        self.pointer_moved(
            (
                area.loc.x + area.size.w / 2.0,
                area.loc.y + area.size.h / 2.0,
            )
                .into(),
            InputTime::now(),
        );
        self.update_keyboard_focus();
        self.publish_outputs();
        Ok(display)
    }

    /// Makes the stream's display what is wanted now.
    ///
    /// # Errors
    /// When the display cannot take it.
    pub(crate) fn fit_stream_display(
        &mut self,
        display: &Output,
        wanted: Wanted,
    ) -> anyhow::Result<()> {
        let mode = Mode {
            size: wanted.size,
            refresh: wanted.millihertz,
        };
        if display.current_mode() == Some(mode)
            && (display.current_scale() - wanted.scale).abs() < f64::EPSILON
        {
            return Ok(());
        }
        display.add_mode(mode);
        self.configure_outputs(
            vec![(
                display.clone(),
                Setting::Enabled(Change {
                    mode: Some(mode),
                    scale: Some(wanted.scale),
                    ..Change::default()
                }),
            )],
            false,
        )?;
        self.publish_outputs();
        Ok(())
    }

    pub(crate) fn stream_monitor_plugged(&mut self, output: &Output) -> bool {
        let Some(session) = &mut self.stream_session else {
            return false;
        };
        session.monitors.push((output.clone(), Change::default()));
        true
    }

    pub(crate) fn stream_left(&mut self, output: &Output) {
        if self.shell.stream_display.as_ref() == Some(output) {
            self.set_lit(output, false);
        }
    }

    fn window_homes(&self) -> Vec<Home> {
        self.shell
            .windows
            .iter()
            .filter_map(|window| {
                let output = self.home_of(window)?;
                let workspace = self
                    .shell
                    .workspaces
                    .row(&output.name())
                    .and_then(|row| row.index_of(window.workspace));
                Some(Home {
                    window: window.id,
                    area: output_area(&output),
                    output,
                    location: window.location,
                    floating: window.floating,
                    workspace,
                })
            })
            .collect()
    }

    fn open_lock_for_stream(&mut self) {
        let Some(locked) = self.shell.locked.take() else {
            return;
        };
        locked.give_up();
        self.repoint(InputTime::now());
        self.update_keyboard_focus();
    }

    /// Input from the PC's own devices: it goes nowhere near the session's
    /// windows, and lights the monitors with the lock on them. Someone is at the
    /// PC all the same, so idle ends and displays turned dark come back.
    pub(crate) fn input_at_pc(&mut self) {
        if self.stream_session.is_none() {
            return;
        }
        self.seat_used();
        let now = Instant::now();
        let Some(session) = &mut self.stream_session else {
            return;
        };
        let asleep = session.awake_until.replace(now + AWAKE).is_none();
        if !asleep {
            return;
        }
        // The monitors light when the lock is there to show: nothing of the
        // session comes before it.
        if self.shell.locked.is_none() {
            ask_for_lock(session::bus_address(&self.environment, BusType::System));
        } else {
            self.light_monitors();
        }
        self.wait_for_pc_to_rest(AWAKE);
    }

    pub(crate) fn light_monitors(&mut self) {
        let Some(session) = &self.stream_session else {
            return;
        };
        let monitors = session.monitors.clone();
        let right = output_area(&session.display);
        let min_x = monitors
            .iter()
            .map(|(_, change)| change.position.unwrap_or_default().x)
            .min()
            .unwrap_or(0);
        let offset_x = right.size.w - min_x;
        let settings = monitors
            .into_iter()
            .map(|(monitor, mut change)| {
                // Beside the display, where the stream's pointer cannot reach.
                let at = change.position.unwrap_or_default();
                change.position = Some((offset_x + at.x, at.y).into());
                (monitor, Setting::Enabled(change))
            })
            .collect();
        if let Err(error) = self.configure_outputs(settings, false) {
            tracing::warn!("the monitors stay dark: {error}");
        }
        self.publish_outputs();
    }

    fn wait_for_pc_to_rest(&self, after: Duration) {
        let timer = self
            .loop_handle
            .insert_source(Timer::from_duration(after), |at, (), state| {
                let until = state
                    .stream_session
                    .as_ref()
                    .and_then(|session| session.awake_until);
                match until {
                    Some(until) if until > at => TimeoutAction::ToInstant(until),
                    Some(_) => {
                        state.pc_rests();
                        TimeoutAction::Drop
                    }
                    None => TimeoutAction::Drop,
                }
            });
        if let Err(error) = timer {
            tracing::warn!("the monitors would stay lit: {error}");
        }
    }

    fn pc_rests(&mut self) {
        let Some(session) = &mut self.stream_session else {
            return;
        };
        session.awake_until = None;
        session.keys = None;
        let settings = session
            .monitors
            .iter()
            .map(|(monitor, _)| (monitor.clone(), Setting::Disabled))
            .collect();
        if let Err(error) = self.configure_outputs(settings, false) {
            tracing::warn!("the monitors stay lit: {error}");
        }
        if self
            .shell
            .locked
            .as_ref()
            .is_some_and(crate::lock::Locked::monitors_only)
            && let Some(locked) = self.shell.locked.take()
        {
            locked.give_up();
        }
        self.publish_outputs();
    }

    pub(crate) fn key_at_pc(&mut self, code: Keycode, state: KeyState, time: InputTime) -> bool {
        self.input_at_pc();
        let locked_whole = self
            .shell
            .locked
            .as_ref()
            .is_some_and(|locked| !locked.monitors_only());
        if locked_whole {
            if let Some(session) = &mut self.stream_session {
                session.last_key_at_pc = true;
            }
            return false;
        }
        let Some(surface) = self.lock_on_monitors() else {
            return true;
        };
        let Some(session) = &mut self.stream_session else {
            return true;
        };
        let keys = session
            .keys
            .get_or_insert_with(|| self.seat.keyboard.keys_aside());
        self.seat
            .keyboard
            .send_aside(keys, &surface, code, state, time);
        true
    }

    pub(crate) fn key_from_stream(&mut self) {
        if let Some(session) = &mut self.stream_session {
            session.last_key_at_pc = false;
        }
    }

    pub(crate) fn unlocked_with_stream(&mut self, monitors_only: bool) {
        let Some(session) = &self.stream_session else {
            return;
        };
        if monitors_only || session.last_key_at_pc {
            self.hand_session_back();
        } else if session.awake() {
            self.pc_rests();
        }
    }

    pub(crate) fn hand_session_back(&mut self) {
        let Some(session) = self.stream_session.take() else {
            return;
        };
        self.shell.stream_display = None;
        let settings = session
            .monitors
            .iter()
            .map(|(monitor, change)| (monitor.clone(), Setting::Enabled(change.clone())))
            .collect();
        if let Err(error) = self.configure_outputs(settings, false) {
            tracing::warn!("the monitors did not come back as they were: {error}");
        }
        if let Err(error) = self.remove_output(&session.display) {
            tracing::warn!("the stream's display stays: {error}");
        }
        for home in &session.homes {
            self.put_window_back(home);
        }
        self.wake_outputs();
        if let Some(monitor) = self.shell.outputs.first() {
            let area = output_area(monitor).to_f64();
            let middle = (
                area.loc.x + area.size.w / 2.0,
                area.loc.y + area.size.h / 2.0,
            );
            self.pointer_moved(middle.into(), InputTime::now());
        }
        self.update_keyboard_focus();
        self.publish_outputs();
    }

    fn put_window_back(&mut self, home: &Home) {
        if !self.enabled(&home.output) {
            return;
        }
        let area = output_area(&home.output);
        let workspace = home.workspace.and_then(|at| {
            self.shell
                .workspaces
                .row(&home.output.name())
                .and_then(|row| row.ids().get(at).copied())
        });
        let Some(window) = self.shell.window_mut(home.window) else {
            return;
        };
        let size = window.frame().size;
        window.location = carried(home.location, size, home.area, area);
        if let Some(floating) = home.floating {
            window.floating = Some(Rectangle::new(
                carried(floating.loc, floating.size, home.area, area),
                floating.size,
            ));
        }
        if let Some(workspace) = workspace {
            window.workspace = workspace;
        }
        window.move_fit_to(&home.output);
        self.refit(home.window);
    }
}

fn as_it_is(state: &State, output: &Output) -> Change {
    Change {
        mode: output.current_mode(),
        position: Some(output.current_location()),
        transform: Some(output.current_transform()),
        scale: Some(output.current_scale()),
        variable_refresh_rate: state
            .heads
            .iter()
            .find(|head| head.output == *output)
            .map(|head| head.variable_refresh_rate),
    }
}

fn ask_for_lock(address: Option<String>) {
    let asking = std::thread::Builder::new()
        .name("lock".to_owned())
        .spawn(move || {
            let Some(bus) = session::system_bus(address.as_deref()) else {
                return;
            };
            // `auto` is the caller's own session, which needs no grant to lock.
            let asked = Message::method_call("/org/freedesktop/login1/session/auto", "Lock")
                .and_then(|call| call.destination("org.freedesktop.login1"))
                .and_then(|call| call.interface("org.freedesktop.login1.Session"))
                .and_then(|call| call.with_flags(Flags::NoReplyExpected))
                .and_then(|call| call.build(&()))
                .and_then(|call| bus.send(&call));
            if let Err(error) = asked {
                tracing::warn!("cannot ask for the lock: {error}");
            }
        });
    if let Err(error) = asking {
        tracing::warn!("cannot ask for the lock: {error}");
    }
}

#[cfg(test)]
mod tests {
    use calloop::EventLoop;

    use super::*;
    use crate::config::{BackendKind, Config, SettingsSource};

    #[test]
    fn take_session_rolls_back_when_configure_outputs_fails() {
        let mut event_loop = EventLoop::try_new().expect("event loop");
        let config = Config {
            backend: BackendKind::Headless { outputs: 1 },
            output_size: Some(Size::from((64, 48))),
            settings: SettingsSource::Fixed,
            ..Config::default()
        };
        let mut state = State::new(&config, &mut event_loop, false).expect("headless state");
        let monitor = state.shell.outputs[0].clone();

        let result = state.take_session(Wanted {
            size: (1280, 720).into(),
            millihertz: 60_000,
            scale: 0.0,
        });
        assert!(result.is_err());
        assert!(state.stream_session.is_none());
        assert!(state.shell.stream_display.is_none());
        assert!(state.enabled(&monitor));
        assert!(
            state
                .heads
                .iter()
                .all(|head| head.output.name() != DISPLAY_NAME)
        );
    }
}
