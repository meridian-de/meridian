//! Answers to control requests.

mod listings;

pub(crate) use self::listings::device_info;

use std::time::{Duration, Instant};

use wayland_server::Resource;

use crate::{
    backend::{Backend, Capture, CaptureInto},
    content_type::{self, content_of},
    control::{
        Event, Image, KeyAction, LayerInfo, LayoutSwitch, OutputInfo, Place, PlugMode,
        PointerAction, Rect, Reply, Request, Response, Shot, Switch, WindowChange, WindowInfo,
        WindowMatch, WorkspaceInfo, WorkspaceTarget,
    },
    geometry::{Physical, Rectangle},
    gestures::Gesture,
    keyboard::KeyOrigin,
    layers::{KeyboardInteractivity, Layer, layer_geometry, map_of, usable_area},
    overview::Overview,
    picking::Pick,
    seat::{
        events::{Axis, AxisFrame, AxisSource, ButtonState, InputTime},
        keyboard::{Keysym, xkb},
    },
    security::sandbox_of,
    shell::output_area,
    state::State,
    window::{Window, WindowId, center},
    workspaces::Row,
};

/// How long clients have to stop committing before a wait for idle answers.
const QUIET: Duration = Duration::from_millis(120);

impl State {
    fn performance_request(&self) -> Response {
        Response::Performance(self.shell.performance.numbers(Instant::now()))
    }

    fn stop_stream_request(&mut self) -> Response {
        self.stop_stream();
        Response::Done
    }

    fn gpu_memory_request(&self) -> Response {
        let (held, spare) = self.backend.gpu().renderer.gpu_memory();
        Response::GpuMemory { held, spare }
    }

    fn wait_idle(&mut self, timeout: Duration, reply: Reply) {
        let now = Instant::now();
        let Some(until) = now.checked_add(timeout) else {
            reply.send(too_long(timeout));
            return;
        };
        self.waits.idle.push((now, until, reply));
    }

    #[expect(clippy::too_many_lines, reason = "one arm for each request")]
    pub(crate) fn handle_request(&mut self, request: Request, reply: Reply) {
        let window_missing = |id: WindowId| Response::error(format!("no window with id {id}"));
        let response = match request {
            Request::Windows(matching) => Response::Windows(self.windows_info(matching.as_ref())),
            Request::Outputs => Response::Outputs(self.outputs_info()),
            Request::Plug { name, mode } => self.plug(name.as_deref(), mode),
            Request::Unplug(name) => self.unplug(&name),
            Request::Quit => {
                self.stop();
                Response::Done
            }
            Request::Window(id)
            | Request::Focus(id)
            | Request::Close(id)
            | Request::Maximize(id, _)
            | Request::Minimize(id, _)
            | Request::Fullscreen(id, _)
            | Request::Above(id, _)
            | Request::Sticky(id, _)
            | Request::Move { window: id, .. }
            | Request::Resize { window: id, .. }
            | Request::MoveToWorkspace { window: id, .. }
                if self.shell.window(id).is_none() =>
            {
                window_missing(id)
            }
            Request::Window(id) => self.shell.window(id).map_or_else(
                || window_missing(id),
                |window| Response::Window(self.window_info(window)),
            ),
            Request::Focus(id) => {
                self.focus(Some(id));
                Response::Done
            }
            Request::Close(id) => {
                self.close(id);
                Response::Done
            }
            Request::Maximize(id, switch) => {
                self.switch_state(id, switch, Window::maximized, Self::set_maximized)
            }
            Request::Above(id, switch) => {
                self.switch_state(id, switch, |window| window.above, Self::set_above)
            }
            Request::Sticky(id, switch) => {
                self.switch_state(id, switch, |window| window.sticky, Self::set_sticky)
            }
            Request::Fullscreen(id, switch) => {
                self.switch_state(id, switch, Window::fullscreen, Self::set_fullscreen)
            }
            Request::Minimize(id, switch) => self.minimize_request(id, switch),
            Request::Move { window, x, y } => {
                self.move_as_asked(window, (x, y).into());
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
            Request::Style(ask) => return self.ask_style(ask, reply),
            Request::Overview(switch) => self.overview_request(switch),
            Request::OverviewSearch(signal) => self.overview_search_signal(signal),
            Request::Slide {
                layer,
                open,
                output,
            } => self.layer_slide(layer, open, output.as_deref()),
            Request::Workspaces(number) => {
                self.go_to_workspace(None, number.map(WorkspaceTarget::Number))
            }
            Request::WorkspaceList => Response::WorkspaceList(self.workspace_list()),
            Request::GoToWorkspace { output, target } => {
                self.go_to_workspace(output.as_deref(), Some(target))
            }
            Request::Layers => Response::Layers(self.layers_info()),
            Request::DockReach(reach) => self.dock_reach_request(reach),
            Request::LaunchEnded(token) => {
                self.end_launch(&token);
                Response::Done
            }
            Request::Home => {
                self.go_home();
                Response::Done
            }
            Request::KeyboardLayouts(switch) => self.keyboard_layouts_request(switch),
            Request::MoveToWorkspace { window, workspace } => {
                self.move_to_workspace_request(window, workspace)
            }
            Request::Pointer(action) => {
                self.inject_pointer(action);
                Response::Done
            }
            Request::Pen(action) => self.inject_pen(action),
            Request::Touch(action) => self.inject_touch(action, Duration::ZERO),
            Request::LateTouch(action, ago) => self.inject_touch(action, ago),
            Request::Priority => self.priority_request(),
            Request::Performance => self.performance_request(),
            Request::GpuMemory => self.gpu_memory_request(),
            Request::Gpu => Response::Gpu(self.backend.gpu().renderer.device().name()),
            Request::StopStream => self.stop_stream_request(),
            Request::Key { keysym, action } => self.inject_key(&keysym, action),
            Request::Type(text) => self.type_request(&text),
            Request::Screenshot(shot) => return self.screenshot(shot, reply),
            Request::WaitWindow { pattern, timeout } => {
                return self.wait_window(pattern, timeout, reply);
            }
            Request::PickColor => return self.pick(Pick::Color, reply),
            Request::PickWindow => return self.pick(Pick::Window, reply),
            Request::WaitIdle { timeout } => return self.wait_idle(timeout, reply),
            request => self.desktop_request(request),
        };
        reply.send(response);
    }

    fn type_request(&mut self, text: &str) -> Response {
        match self.inject_text(text, KeyOrigin::Local) {
            Ok(()) => Response::Done,
            Err(error) => Response::error(format!("{text} was not typed: {error}")),
        }
    }

    fn minimize_request(&mut self, id: WindowId, switch: Switch) -> Response {
        let current = self.shell.window(id).is_some_and(|window| window.minimized);
        if switch.apply(current) {
            self.set_minimized(id, true);
        } else {
            self.focus(Some(id));
        }
        Response::Done
    }

    fn wait_window(&mut self, pattern: String, timeout: Duration, reply: Reply) {
        let found = self
            .shell
            .windows
            .iter()
            .find(|window| ready(window, &pattern));
        match found {
            Some(window) => reply.send(Response::Window(self.window_info(window))),
            None => match Instant::now().checked_add(timeout) {
                Some(until) => self.waits.windows.push((pattern, until, reply)),
                None => reply.send(too_long(timeout)),
            },
        }
    }

    fn plug(&mut self, name: Option<&str>, mode: Option<PlugMode>) -> Response {
        let size = mode.map(|mode| (mode.width, mode.height).into());
        let refresh = mode.map(|mode| mode.millihertz);
        let output = match self.add_output(size, refresh, name) {
            Ok(output) => output,
            Err(error) => return Response::error(format!("no output to plug in: {error:#}")),
        };
        self.restore_layout();
        self.outputs_info()
            .into_iter()
            .find(|info| info.name == output.name())
            .map_or_else(
                || Response::error("the output went away at once"),
                Response::Output,
            )
    }

    fn unplug(&mut self, name: &str) -> Response {
        let Some(output) = self
            .heads
            .iter()
            .find(|head| head.output.name() == name)
            .map(|head| head.output.clone())
        else {
            return Response::error(format!("no output named {name}"));
        };
        match self.remove_output(&output) {
            Ok(()) => Response::Done,
            Err(error) => Response::error(format!("{name} stays: {error:#}")),
        }
    }

    /// A key, or a chain of them as `ctrl+shift+s`: the ones before the last
    /// go down in order, and come up the other way round after it. Names are
    /// checked first, so a wrong one leaves nothing held.
    fn inject_key(&mut self, chord: &str, action: KeyAction) -> Response {
        let mut keys = Vec::new();
        for name in chord.split('+') {
            let sym = keysym_named(name);
            if sym == Keysym::NoSymbol {
                let name = if name.is_empty() { chord } else { name };
                return Response::error(format!("unknown keysym {name}"));
            }
            keys.push((name, sym));
        }
        let Some((&(name, key), held)) = keys.split_last() else {
            return Response::error(format!("unknown keysym {chord}"));
        };
        let mut lacking = None;
        let mut down = Vec::new();
        if action == KeyAction::Release {
            down.extend(held.iter().map(|&(_, sym)| sym));
        } else {
            for &(name, sym) in held {
                if !self.inject_keysym(sym, KeyAction::Press, KeyOrigin::Local) {
                    lacking = Some(name);
                    break;
                }
                down.push(sym);
            }
        }
        if lacking.is_none() && !self.inject_keysym(key, action, KeyOrigin::Local) {
            lacking = Some(name);
        }
        if action != KeyAction::Press || lacking.is_some() {
            for &sym in down.iter().rev() {
                self.inject_keysym(sym, KeyAction::Release, KeyOrigin::Local);
            }
        }
        match lacking {
            Some(name) => Response::error(format!("the keymap has no key for {name}")),
            None => Response::Done,
        }
    }

    pub(crate) fn notify(&mut self, change: WindowChange, id: WindowId) {
        if self.subscribers.is_empty() {
            return;
        }
        let Some(window) = self.shell.window(id).map(|window| self.window_info(window)) else {
            return;
        };
        let event = Event::Window {
            change,
            window: Box::new(window),
        };
        self.subscribers
            .retain_mut(|subscriber| subscriber.tell(&event));
    }

    pub(crate) fn note_commit(&mut self) {
        self.waits.last_commit = Some(Instant::now());
    }

    pub(crate) fn resolve_waits(&mut self) {
        let now = Instant::now();
        let windows = std::mem::take(&mut self.waits.windows);
        for (pattern, deadline, reply) in windows {
            if reply.abandoned() {
                continue;
            }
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
        // and still, with the windows shown at the sizes last asked of them;
        // what goes on until its client ends it, as a blinking caret, does
        // not keep it waiting.
        let idle = std::mem::take(&mut self.waits.idle);
        let settling = self.shell.settling();
        let catching_up = self
            .shell
            .windows
            .iter()
            .any(|window| self.shell.shows(window) && !window.caught_up());
        let decoding =
            self.backend.gpu().assets.theme_icons.coming() || self.shell.decoding_wallpaper();
        for (asked, deadline, reply) in idle {
            if reply.abandoned() {
                continue;
            }
            let since = self.waits.last_commit.map_or(asked, |last| last.max(asked));
            if now.duration_since(since) >= QUIET && !settling && !catching_up && !decoding {
                reply.send(Response::Done);
            } else if now >= deadline {
                reply.send(Response::error("timed out"));
            } else {
                self.waits.idle.push((asked, deadline, reply));
            }
        }
    }

    fn switch_state(
        &mut self,
        id: WindowId,
        switch: Switch,
        current: impl Fn(&Window) -> bool,
        set: fn(&mut Self, WindowId, bool),
    ) -> Response {
        let current = self.shell.window(id).is_some_and(current);
        set(self, id, switch.apply(current));
        Response::Done
    }

    pub(crate) fn window_info(&self, window: &Window) -> WindowInfo {
        let frame = window.frame();
        let client = self.display.get_client(window.wl_surface().id()).ok();
        let pid = self.pid_of(window);
        let sandbox = client.as_ref().and_then(sandbox_of).cloned();
        let parent = window
            .parent()
            .and_then(|surface| self.shell.window_by_surface(&surface))
            .map_or(0, |parent| parent.id.0);
        WindowInfo {
            id: window.id,
            app_id: window.app_id(),
            title: window.title(),
            tag: window.tag(),
            pid,
            focused: self.focused() == Some(window.id),
            minimized: window.minimized,
            maximized: window.maximized(),
            fullscreen: window.fullscreen(),
            content: content_type::name(content_of(window.wl_surface())).to_owned(),
            above: window.above,
            sticky: window.sticky,
            attention: window.attention,
            modal: window.modal(),
            parent,
            workspace: u32::try_from(self.workspace_number(window)).unwrap_or(0),
            sandbox,
            x: frame.loc.x,
            y: frame.loc.y,
            width: frame.size.w,
            height: frame.size.h,
            icon: self.icon_box(window).map(|icon| Rect {
                x: icon.loc.x,
                y: icon.loc.y,
                width: icon.size.w,
                height: icon.size.h,
            }),
        }
    }

    fn overview_request(&mut self, switch: Option<Switch>) -> Response {
        if let Some(switch) = switch {
            let active = self.overview_active();
            if switch.apply(active) != active {
                self.toggle_overview();
            }
        }
        let overview = self
            .shell
            .overview
            .as_ref()
            .filter(|overview| overview.active);
        Response::Overview {
            active: overview.is_some(),
            selected: overview.and_then(Overview::selected),
            places: overview
                .map(Overview::places)
                .unwrap_or_default()
                .into_iter()
                .map(|(id, frame)| Place {
                    id,
                    x: frame.loc.x,
                    y: frame.loc.y,
                    width: frame.size.w,
                    height: frame.size.h,
                })
                .collect(),
        }
    }

    fn move_to_workspace_request(&mut self, window: WindowId, target: WorkspaceTarget) -> Response {
        let Some(index) = self
            .row_of_window(window)
            .and_then(|row| self.workspace_index(row, target))
        else {
            return Response::error(no_workspace(target));
        };
        self.move_to_workspace(window, index);
        Response::Done
    }

    fn go_to_workspace(
        &mut self,
        output: Option<&str>,
        target: Option<WorkspaceTarget>,
    ) -> Response {
        let row = match output {
            Some(name) => match self.shell.workspaces.row(name) {
                Some(row) => Some(row),
                None => return Response::error(format!("no output named {name}")),
            },
            None => self.current_row(),
        };
        let name = row.map(|row| row.output.clone());
        if let Some(target) = target {
            let Some(id) = row.and_then(|row| {
                self.workspace_index(row, target)
                    .and_then(|index| row.ids().get(index).copied())
            }) else {
                return Response::error(no_workspace(target));
            };
            self.switch_workspace_to(id);
        }
        let row = name.and_then(|name| self.shell.workspaces.row(&name));
        Response::Workspaces {
            count: row.map_or(1, Row::count),
            active: row.map_or(0, Row::active_index) + 1,
        }
    }

    pub(crate) fn workspace_list(&self) -> Vec<WorkspaceInfo> {
        let current = self.current_row().map(|row| row.output.clone());
        self.shell
            .workspaces
            .rows()
            .iter()
            .map(|row| WorkspaceInfo {
                output: row.output.clone(),
                count: row.count(),
                active: row.active_index() + 1,
                pointer: current.as_ref() == Some(&row.output),
            })
            .collect()
    }

    pub(crate) fn windows_matching(&self, matching: &WindowMatch) -> Vec<WindowId> {
        let in_focus_order = |keep: &dyn Fn(&Window) -> bool| -> Vec<WindowId> {
            self.shell
                .focus_order
                .iter()
                .filter_map(|&id| self.shell.window(id))
                .filter(|window| keep(window))
                .map(|window| window.id)
                .collect()
        };
        let pattern = |pattern: &str| regex::Regex::new(pattern).ok();
        match matching {
            WindowMatch::Focused => self.focused().into_iter().collect(),
            WindowMatch::Id(id) => vec![*id],
            WindowMatch::App(app) => pattern(app).map_or_else(Vec::new, |app| {
                in_focus_order(&|window| app.is_match(&window.app_id()))
            }),
            WindowMatch::Title(title) => pattern(title).map_or_else(Vec::new, |title| {
                in_focus_order(&|window| title.is_match(&window.title()))
            }),
            WindowMatch::Pid(pid) => in_focus_order(&|window| self.pid_of(window) == *pid),
        }
    }

    fn pid_of(&self, window: &Window) -> i32 {
        self.app_pid(window).unwrap_or(0)
    }

    pub(crate) fn windows_info(&self, matching: Option<&WindowMatch>) -> Vec<WindowInfo> {
        let picked = matching.map(|matching| self.windows_matching(matching));
        self.shell
            .windows
            .iter()
            .filter(|window| window.mapped)
            .filter(|window| picked.as_ref().is_none_or(|ids| ids.contains(&window.id)))
            .map(|window| self.window_info(window))
            .collect()
    }

    pub(crate) fn layers_info(&self) -> Vec<LayerInfo> {
        let mut layers = Vec::new();
        for output in &self.shell.outputs {
            let map = map_of(output);
            for layer in map.layers() {
                let Some(geometry) = layer_geometry(layer) else {
                    continue;
                };
                let at = geometry.loc + output.current_location();
                let state = layer.asked();
                layers.push(LayerInfo {
                    namespace: layer.namespace().to_owned(),
                    layer: match layer.layer() {
                        Layer::Background => "background",
                        Layer::Bottom => "bottom",
                        Layer::Top => "top",
                        Layer::Overlay => "overlay",
                    }
                    .to_owned(),
                    output: output.name(),
                    x: at.x,
                    y: at.y,
                    width: geometry.size.w,
                    height: geometry.size.h,
                    keyboard: match state.keyboard_interactivity {
                        KeyboardInteractivity::None => "none",
                        KeyboardInteractivity::Exclusive => "exclusive",
                        KeyboardInteractivity::OnDemand => "on-demand",
                    }
                    .to_owned(),
                });
            }
        }
        layers
    }

    fn keyboard_layouts_request(&mut self, switch: Option<LayoutSwitch>) -> Response {
        let count = self.seat.keyboard.layouts().count();
        match switch {
            None => {}
            Some(LayoutSwitch::Next) => self.cycle_layout(false),
            Some(LayoutSwitch::Previous) => self.cycle_layout(true),
            Some(LayoutSwitch::Number(number)) if (1..=count).contains(&number) => {
                self.set_layout(u32::try_from(number - 1).unwrap_or(0));
            }
            Some(LayoutSwitch::Number(number)) => {
                return Response::error(format!("no keyboard layout {number}"));
            }
        }
        self.tell_keyboard_layout();
        let (names, active) = self.keyboard_layouts_now();
        Response::KeyboardLayouts {
            short: self.shell.desktop.input.layout.short_names(&names),
            names,
            active,
        }
    }

    pub(crate) fn tell_keyboard_layout(&mut self) {
        let now = self.keyboard_layouts_now();
        if self.told_layout.as_ref() == Some(&now) {
            return;
        }
        self.told_layout = Some(now.clone());
        let (layouts, active) = now;
        let event = Event::KeyboardLayout {
            short: self.shell.desktop.input.layout.short_names(&layouts),
            layouts,
            active,
        };
        self.subscribers
            .retain_mut(|subscriber| subscriber.tell(&event));
    }

    pub(crate) fn keyboard_layouts_now(&mut self) -> (Vec<String>, usize) {
        let keyboard = &self.seat.keyboard;
        let layouts: Vec<String> = keyboard
            .layouts()
            .map(|layout| keyboard.layout_name(layout).to_owned())
            .collect();
        (layouts, keyboard.active_layout() as usize + 1)
    }

    pub(crate) fn outputs_info(&self) -> Vec<OutputInfo> {
        let primary = self.primary_output();
        let pointer = Some(self.seat.pointer.current_location());
        let under_pointer = pointer.and_then(|at| self.output_at(at));
        self.heads
            .iter()
            .map(|head| {
                let output = &head.output;
                // One out of the layout takes no room in it.
                let (area, usable) = if self.enabled(output) {
                    (output_area(output), usable_area(output))
                } else {
                    Default::default()
                };
                OutputInfo {
                    name: output.name(),
                    x: area.loc.x,
                    y: area.loc.y,
                    width: area.size.w,
                    height: area.size.h,
                    scale: output.current_scale(),
                    powered: self.lit(output),
                    primary: primary.as_ref() == Some(output),
                    usable: Rect {
                        x: usable.loc.x,
                        y: usable.loc.y,
                        width: usable.size.w,
                        height: usable.size.h,
                    },
                    adaptive_sync: head.refresh_following,
                    hdr: self.backend.hdr(output) == Some(true),
                    ten_bit: self.backend.ten_bit(output) == Some(true),
                    tearing: self.shell.tearing(output),
                    pointer: under_pointer.as_ref() == Some(output),
                    pointer_at: pointer
                        .filter(|_| under_pointer.as_ref() == Some(output))
                        .map(|at| {
                            (
                                at.x.floor() as i32 - area.loc.x,
                                at.y.floor() as i32 - area.loc.y,
                            )
                        }),
                    warmth: self.shell.warmth.shown.round() as u32,
                    app_gamma: self.gamma.held(output),
                }
            })
            .collect()
    }

    fn screenshot(&mut self, shot: Shot, reply: Reply) {
        let (output, frame) = match shot {
            Shot::WindowAt(x, y) => {
                let point = (f64::from(x), f64::from(y)).into();
                let image = self
                    .window_under(point)
                    .and_then(|(id, _)| self.backend.gpu_mut().window_image(&mut self.shell, id));
                return reply.send(picture_alone(image, || {
                    format!("no window to picture at {x},{y}")
                }));
            }
            Shot::WindowAlone(id) => {
                let image = self.backend.gpu_mut().window_image(&mut self.shell, id);
                return reply.send(picture_alone(image, || {
                    format!("no window with id {id} to picture")
                }));
            }
            Shot::Drawn(name) => {
                let output = self
                    .heads
                    .iter()
                    .find(|head| head.output.name() == name)
                    .map(|head| head.output.clone());
                let image = match (&mut self.backend, output) {
                    (_, None) => Err(format!("no output named {name}")),
                    (Backend::Headless(headless), Some(output)) => headless
                        .drawn_image(&output)
                        .map_err(|error| format!("{error:#}")),
                    _ => Err(format!("{name} is no output in memory")),
                };
                return reply.send(match image {
                    Ok(image) => Response::Screenshot { image, frame: None },
                    Err(error) => Response::error(error),
                });
            }
            Shot::Screen => (self.shell.outputs.first().cloned(), None),
            Shot::Output(name) => match self
                .heads
                .iter()
                .find(|head| head.output.name() == name)
                .map(|head| head.output.clone())
            {
                Some(output) if !self.lit(&output) => {
                    return reply.send(Response::error(format!("{name} is turned off")));
                }
                Some(output) => (Some(output), None),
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
        let scale = output.current_scale();
        let whole: Rectangle<i32, Physical> = Rectangle::from_size(
            output
                .current_mode()
                .map(|mode| output.current_transform().transform_size(mode.size))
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
        let done = Box::new(move |image: Result<crate::control::Image, &str>| {
            reply.send(
                image.map_or_else(Response::error, |image| Response::Screenshot {
                    image,
                    frame: None,
                }),
            );
        });
        self.capture_output(
            &output,
            Capture {
                cursor: false,
                as_shown: true,
                into: CaptureInto::Memory { region, done },
            },
        );
    }

    fn inject_pointer(&mut self, action: PointerAction) {
        let time = InputTime::now();
        self.pointer_device_used();
        match action {
            PointerAction::MoveTo { x, y } => self.pointer_moved((x, y).into(), time),
            PointerAction::MoveBy { dx, dy } => {
                self.pointer_moved_by((dx, dy).into(), (dx, dy).into(), time);
            }
            PointerAction::Press(button) => self.pointer_button(button, ButtonState::Pressed, time),
            PointerAction::Release(button) => {
                self.pointer_button(button, ButtonState::Released, time);
            }
            PointerAction::Scroll { dx, dy } => {
                // A step of 1 is a wheel's detent, which clients hear as 120.
                let frame = [(Axis::Horizontal, dx), (Axis::Vertical, dy)]
                    .into_iter()
                    .filter(|&(_, delta)| delta != 0.0)
                    .fold(
                        AxisFrame::new(time).source(AxisSource::Wheel),
                        |frame, (axis, delta)| {
                            frame
                                .value(axis, delta)
                                .v120(axis, (delta * 120.0).round() as i32)
                        },
                    );
                self.pointer_scrolled(frame);
            }
            PointerAction::Swipe { fingers, dx, dy } => {
                for gesture in [
                    Gesture::SwipeBegin { fingers },
                    Gesture::SwipeUpdate {
                        delta: (dx, dy).into(),
                    },
                    Gesture::SwipeEnd { cancelled: false },
                ] {
                    self.gesture(gesture, time);
                }
            }
            PointerAction::SwipeBegin { fingers } => {
                self.gesture(Gesture::SwipeBegin { fingers }, time);
            }
            PointerAction::SwipeBy { dx, dy } => {
                self.gesture(
                    Gesture::SwipeUpdate {
                        delta: (dx, dy).into(),
                    },
                    time,
                );
            }
            PointerAction::SwipeEnd { cancelled } => {
                self.gesture(Gesture::SwipeEnd { cancelled }, time);
            }
            PointerAction::ScrollFingers { dx, dy } => {
                let frame = [(Axis::Horizontal, dx), (Axis::Vertical, dy)]
                    .into_iter()
                    .filter(|&(_, delta)| delta != 0.0)
                    .fold(
                        AxisFrame::new(time).source(AxisSource::Finger),
                        |frame, (axis, delta)| frame.value(axis, delta),
                    );
                self.pointer_scrolled(frame);
            }
            PointerAction::ScrollLifted => {
                let frame = AxisFrame::new(time)
                    .source(AxisSource::Finger)
                    .stop(Axis::Horizontal)
                    .stop(Axis::Vertical);
                self.pointer_scrolled(frame);
            }
            PointerAction::Pinch {
                fingers,
                scale,
                rotation,
            } => {
                for gesture in [
                    Gesture::PinchBegin { fingers },
                    Gesture::PinchUpdate {
                        delta: (0.0, 0.0).into(),
                        scale,
                        rotation,
                    },
                    Gesture::PinchEnd { cancelled: false },
                ] {
                    self.gesture(gesture, time);
                }
            }
        }
    }
}

fn picture_alone(
    image: Option<(Image, Rectangle<i32, Physical>)>,
    missing: impl FnOnce() -> String,
) -> Response {
    match image {
        Some((image, frame)) => Response::Screenshot {
            image,
            frame: Some([frame.loc.x, frame.loc.y, frame.size.w, frame.size.h]),
        },
        None => Response::error(missing()),
    }
}

fn keysym_named(name: &str) -> Keysym {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Keysym::Control_L,
        "shift" => Keysym::Shift_L,
        "alt" => Keysym::Alt_L,
        "super" | "meta" | "logo" => Keysym::Super_L,
        _ => xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE),
    }
}

fn no_workspace(target: WorkspaceTarget) -> String {
    match target {
        WorkspaceTarget::Number(number) => format!("no workspace {number}"),
        WorkspaceTarget::Back => "no workspace was shown before".to_owned(),
        WorkspaceTarget::Empty => "no workspace is empty".to_owned(),
        WorkspaceTarget::Left | WorkspaceTarget::Right | WorkspaceTarget::Last => {
            "no workspace there".to_owned()
        }
    }
}

fn too_long(timeout: Duration) -> Response {
    Response::error(format!("a timeout of {timeout:?} ends past any time"))
}

/// A window is only handed to a waiter once it has a size, so a screenshot
/// taken right after the wait sees it drawn.
fn ready(window: &Window, pattern: &str) -> bool {
    window.mapped
        && window.frame().size.w > 0
        && (window.app_id().contains(pattern) || window.title().contains(pattern))
}
