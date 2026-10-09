//! The tool over every display frozen: what is chosen of them, the bar to
//! choose the kind of shot or recording with, and the bar to paint on what
//! is chosen with, beside it, for a shot.

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gtk::{gdk, graphene, gsk};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use meridian_glass::{Corners, Tier};
use meridian_i18n::gettext;

use super::{
    Frozen, Keep, Screenshots, Written,
    bars::{self, BAR_SHADOW, PaintBar, ToolBar},
    marks::{self, Beneath, Brush, Mark, Size},
    recording::Source,
};
use crate::painted::Painted;

const DIM: f32 = 0.45;
const LEAST_DRAG: f64 = 4.0;
/// How far under the top bar the tool's bar hangs, as far as the cards that
/// open from the top bar do.
const BAR_GAP: i32 = 8;
const PAINT_GAP: i32 = 10;
const HANDLE_REACH: f64 = 10.0;
const HANDLE_RADIUS: f32 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Selection,
    Window,
    Screen,
}

impl Mode {
    pub(super) fn named(name: &str) -> Self {
        match name {
            "window" => Self::Window,
            "screen" => Self::Screen,
            _ => Self::Selection,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Selection => "selection",
            Self::Window => "window",
            Self::Screen => "screen",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Area {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
    radius: f64,
}

impl Area {
    pub(super) fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
            radius: 0.0,
        }
    }

    fn between((x, y): (f64, f64), (to_x, to_y): (f64, f64)) -> Self {
        Self::new(x.min(to_x), y.min(to_y), (x - to_x).abs(), (y - to_y).abs())
    }

    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    fn rect(&self) -> graphene::Rect {
        graphene::Rect::new(
            self.x as f32,
            self.y as f32,
            self.width as f32,
            self.height as f32,
        )
    }

    fn within(self, width: f64, height: f64) -> Self {
        let x = self.x.clamp(0.0, (width - 1.0).max(0.0));
        let y = self.y.clamp(0.0, (height - 1.0).max(0.0));
        Self {
            x,
            y,
            width: self.width.clamp(1.0, width - x),
            height: self.height.clamp(1.0, height - y),
            ..self
        }
    }
}

struct OnDisplay {
    area: Area,
    frame: (i32, i32, i32, i32),
    identifier: Option<String>,
}

struct Display {
    connector: String,
    monitor: gdk::Monitor,
    window: gtk::Window,
    canvas: Painted,
    area: gdk::Rectangle,
    frozen: Frozen,
    windows: Vec<OnDisplay>,
    room: (i32, i32),
}

impl Display {
    fn size(&self) -> (f64, f64) {
        (f64::from(self.area.width()), f64::from(self.area.height()))
    }

    fn whole(&self) -> Area {
        let (width, height) = self.size();
        Area::new(0.0, 0.0, width, height)
    }

    fn window_at(&self, x: f64, y: f64) -> Option<&OnDisplay> {
        self.windows
            .iter()
            .find(|window| window.area.contains(x, y))
    }
}

pub(super) struct Alone {
    pub(super) texture: gdk::Texture,
    place: graphene::Rect,
    pub(super) written: Written,
}

struct Chosen {
    display: usize,
    area: Area,
    alone: Option<Alone>,
    identifier: Option<String>,
}

enum Drag {
    New { display: usize, from: (f64, f64) },
    Move { start: Area },
    Resize { handle: (i8, i8), start: Area },
    Paint,
}

struct State {
    mode: Mode,
    video: bool,
    pointer: bool,
    chosen: Option<Chosen>,
    hovered: Option<(usize, Area)>,
    drag: Option<Drag>,
    dragged_from: (f64, f64),
    /// Whether the pointer went far enough since it was pressed that its
    /// release is no click.
    dragged_far: bool,
    brush: Option<Brush>,
    color: gdk::RGBA,
    size: Size,
    marks: Vec<Mark>,
    undone: Vec<Mark>,
    drawing: Option<Mark>,
    /// Counts the windows asked to be pictured alone, so that only the
    /// last one asked for is shown.
    asked: u32,
    take_when_pictured: Option<Keep>,
}

impl State {
    fn clear_marks(&mut self) {
        self.marks.clear();
        self.undone.clear();
        self.drawing = None;
    }
}

pub(super) struct Tool {
    screenshots: Weak<Screenshots>,
    displays: Vec<Display>,
    bar: gtk::Window,
    buttons: ToolBar,
    paint: PaintBar,
    state: RefCell<State>,
}

impl Tool {
    pub(super) fn new(
        screenshots: &Rc<Screenshots>,
        connector: &str,
        frozen: Vec<(gdk::Monitor, Frozen)>,
    ) -> Option<Rc<Self>> {
        let mut displays: Vec<Display> = frozen
            .into_iter()
            .map(|(monitor, frozen)| display(screenshots, monitor, frozen))
            .collect();
        let main = displays
            .iter()
            .position(|display| display.connector == connector)
            .unwrap_or(0);
        let main_monitor = displays.get(main)?.monitor.clone();

        let tool_bar = bars::tool_bar();
        let bar_box = tool_bar.bar.clone();
        let bar = layer(screenshots, &bar_box, "screenshot-bar", &main_monitor);
        bar.set_anchor(Edge::Top, true);
        bar.set_margin(
            Edge::Top,
            top_bar_height(&screenshots.application, &main_monitor) + BAR_GAP,
        );
        screenshots.glass.make(&bar_box, Corners::Pill, Tier::Bar);
        let (_, bar_height, _, _) = bar_box.measure(gtk::Orientation::Vertical, -1);
        displays[main].room.0 += BAR_GAP + bar_height;

        let paint = bars::paint_bar();
        paint.window.set_application(Some(&screenshots.application));
        let paint_window = &paint.window;
        paint_window.init_layer_shell();
        paint_window.set_namespace(Some("screenshot-paint"));
        paint_window.set_layer(Layer::Overlay);
        paint_window.set_exclusive_zone(-1);
        paint_window.set_anchor(Edge::Top, true);
        paint_window.set_anchor(Edge::Left, true);
        screenshots.glass.make(&paint.bar, Corners::Pill, Tier::Bar);
        let buttons = [bar_box.upcast_ref::<gtk::Widget>(), paint.bar.upcast_ref()]
            .into_iter()
            .flat_map(|bar| std::iter::successors(bar.first_child(), gtk::Widget::next_sibling))
            .filter(ObjectExt::is::<gtk::Button>);
        for button in buttons {
            if &button == tool_bar.capture.upcast_ref::<gtk::Widget>() {
                screenshots.glass.make(&button, Corners::Pill, Tier::Inset);
            } else {
                screenshots
                    .glass
                    .make_while(&button, Corners::Pill, meridian_glass::lit);
            }
        }

        let mode = screenshots.mode();
        let video = screenshots.video();
        let pointer_shown = screenshots.shows_pointer();
        tool_bar.pointer.set_active(pointer_shown);
        tool_bar.photo.set_active(!video);
        tool_bar.video.set_active(video);
        tool_bar
            .system_sound
            .set_active(screenshots.records_system_sound());
        tool_bar
            .microphone
            .set_active(screenshots.records_microphone());
        tool_bar.show_video(video);
        for (shown, button) in &tool_bar.modes {
            button.set_active(*shown == mode);
        }
        let tool = Rc::new(Self {
            screenshots: Rc::downgrade(screenshots),
            displays,
            bar,
            buttons: tool_bar,
            paint,
            state: RefCell::new(State {
                mode,
                video,
                pointer: pointer_shown,
                chosen: None,
                hovered: None,
                drag: None,
                dragged_from: (0.0, 0.0),
                dragged_far: false,
                brush: None,
                color: marks::color(marks::COLORS[0].1),
                size: Size::Medium,
                marks: Vec::new(),
                undone: Vec::new(),
                drawing: None,
                asked: 0,
                take_when_pictured: None,
            }),
        });
        if mode == Mode::Selection {
            tool.restore_selection(main);
        }
        for index in 0..tool.displays.len() {
            tool.follow_display(index);
        }
        tool.follow_bar();
        tool.follow_paint_bar();
        tool.give_keyboard(main);
        for display in &tool.displays {
            display.window.present();
        }
        // Over the displays frozen, mapped after them.
        tool.bar.present();
        tool.show_chosen();
        Some(tool)
    }

    pub(super) fn close(&self) {
        let mut state = self.state.borrow_mut();
        if let Some(alone) = state.chosen.as_mut().and_then(|chosen| chosen.alone.take()) {
            alone.written.discard();
        }
        drop(state);
        self.paint.window.destroy();
        self.bar.destroy();
        for display in &self.displays {
            display.window.destroy();
        }
    }

    fn redraw(&self) {
        for display in &self.displays {
            display.canvas.queue_draw();
        }
    }

    fn give_keyboard(&self, to: usize) {
        for (index, display) in self.displays.iter().enumerate() {
            display.window.set_keyboard_mode(if index == to {
                KeyboardMode::Exclusive
            } else {
                KeyboardMode::None
            });
        }
    }

    fn follow_display(self: &Rc<Self>, index: usize) {
        let display = &self.displays[index];
        let weak = Rc::downgrade(self);
        display.canvas.set_draw(move |canvas, snapshot, _, _| {
            if let Some(tool) = weak.upgrade() {
                tool.draw(index, canvas, snapshot);
            }
        });

        let drag = gtk::GestureDrag::new();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |_, x, y| {
            if let Some(tool) = weak.upgrade() {
                tool.press(index, (x, y));
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(tool) = weak.upgrade() {
                tool.dragged(index, (dx, dy));
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(tool) = weak.upgrade() {
                tool.let_go(index);
            }
        });
        display.canvas.add_controller(drag);

        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, presses, x, y| {
            if let Some(tool) = weak.upgrade() {
                tool.clicked(index, presses, (x, y));
            }
        });
        display.canvas.add_controller(click);

        let motion = gtk::EventControllerMotion::new();
        // Coming back from a bar, a layer of its own, the pointer enters.
        let weak = Rc::downgrade(self);
        motion.connect_enter(move |_, x, y| {
            if let Some(tool) = weak.upgrade() {
                tool.hover(index, (x, y));
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(tool) = weak.upgrade() {
                tool.hover(index, (x, y));
            }
        });
        display.canvas.add_controller(motion);

        let keys = gtk::EventControllerKey::new();
        // Before the bars' buttons, which would take Enter for themselves.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            weak.upgrade()
                .map_or(glib::Propagation::Proceed, |tool| tool.key(key, modifiers))
        });
        display.window.add_controller(keys);
    }

    fn key(self: &Rc<Self>, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        if self.state.borrow().video {
            match (control, key.to_lower()) {
                (false, gdk::Key::Escape) => self.close_all(),
                (false, gdk::Key::Return | gdk::Key::KP_Enter) => self.take(Keep::Both),
                _ => return glib::Propagation::Proceed,
            }
            return glib::Propagation::Stop;
        }
        match (control, key.to_lower()) {
            (false, gdk::Key::Escape) => {
                let brush = self.state.borrow().brush;
                match brush {
                    Some(brush) => self.pick(brush, false),
                    None => self.close_all(),
                }
            }
            (false, gdk::Key::Return | gdk::Key::KP_Enter) => self.take(Keep::Both),
            (true, gdk::Key::c) => self.take(Keep::Copy),
            (true, gdk::Key::s) => self.take(Keep::Save),
            (true, gdk::Key::z) if shift => self.redo(),
            (true, gdk::Key::z) => self.undo(),
            (true, gdk::Key::y) => self.redo(),
            (false, key) => {
                let brush = match key {
                    gdk::Key::p => Brush::Pen,
                    gdk::Key::h => Brush::Highlighter,
                    gdk::Key::a => Brush::Arrow,
                    gdk::Key::b => Brush::Box,
                    gdk::Key::t => Brush::Text,
                    gdk::Key::r => Brush::Redact,
                    gdk::Key::n => Brush::Step,
                    _ => return glib::Propagation::Proceed,
                };
                self.pick(brush, true);
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn close_all(&self) {
        if let Some(screenshots) = self.screenshots.upgrade() {
            self.keep_selection(&screenshots);
            screenshots.close_tool();
        }
    }

    fn pick(&self, brush: Brush, picked: bool) {
        if let Some((_, button)) = self.paint.brushes.iter().find(|(shown, _)| *shown == brush) {
            button.set_active(picked);
        }
    }

    fn press(&self, index: usize, at: (f64, f64)) {
        let mut state = self.state.borrow_mut();
        state.dragged_from = at;
        state.dragged_far = false;
        let (mode, brush) = (state.mode, state.brush);
        let chosen = state
            .chosen
            .as_ref()
            .filter(|chosen| chosen.display == index)
            .map(|chosen| (chosen.area, chosen.alone.as_ref().map(|alone| alone.place)));
        let inside = chosen.is_some_and(|(area, place)| match place {
            Some(place) => place.contains_point(&point(at)),
            None => area.contains(at.0, at.1),
        });
        let handle = chosen
            .filter(|_| mode == Mode::Selection)
            .and_then(|(area, _)| handle_at(&area, at).map(|handle| (handle, area)));
        state.drag = if let Some((handle, start)) = handle {
            Some(Drag::Resize { handle, start })
        } else if inside && let Some(brush) = brush {
            let mark = Mark::begin(brush, point_of(at), state.color, state.size);
            let painting = mark.is_some();
            state.drawing = mark;
            painting.then_some(Drag::Paint)
        } else if mode == Mode::Selection && inside {
            chosen.map(|(start, _)| Drag::Move { start })
        } else if mode == Mode::Selection && state.marks.is_empty() {
            Some(Drag::New {
                display: index,
                from: at,
            })
        } else {
            None
        };
    }

    fn dragged(&self, index: usize, (dx, dy): (f64, f64)) {
        let mut state = self.state.borrow_mut();
        let (from_x, from_y) = state.dragged_from;
        state.dragged_far |= dx.hypot(dy) >= LEAST_DRAG;
        let (width, height) = self.displays[index].size();
        let area = match state.drag {
            Some(Drag::New { display, from }) if dx.hypot(dy) >= LEAST_DRAG => {
                let to = (
                    (from.0 + dx).clamp(0.0, width),
                    (from.1 + dy).clamp(0.0, height),
                );
                state.chosen = Some(Chosen {
                    display,
                    area: Area::between(from, to),
                    alone: None,
                    identifier: None,
                });
                None
            }
            Some(Drag::Move { start }) => Some(Area {
                x: (start.x + dx).clamp(0.0, width - start.width),
                y: (start.y + dy).clamp(0.0, height - start.height),
                ..start
            }),
            Some(Drag::Resize { handle, start }) => {
                Some(resized(start, handle, (dx, dy), width, height))
            }
            Some(Drag::Paint) => {
                if let Some(mark) = state.drawing.as_mut() {
                    mark.extend(point_of((from_x + dx, from_y + dy)));
                }
                None
            }
            _ => return,
        };
        if let (Some(area), Some(chosen)) = (area, state.chosen.as_mut()) {
            chosen.area = area;
        }
        let painting = matches!(state.drag, Some(Drag::Paint));
        drop(state);
        if !painting {
            self.paint.window.set_visible(false);
        }
        self.show_capturable();
        self.displays[index].canvas.queue_draw();
    }

    fn let_go(&self, index: usize) {
        let mut state = self.state.borrow_mut();
        let drag = state.drag.take();
        if matches!(drag, Some(Drag::Paint))
            && let Some(mark) = state.drawing.take()
        {
            state.marks.push(mark);
            state.undone.clear();
        }
        let chosen = state.chosen.as_ref().map(|chosen| chosen.display);
        drop(state);
        if let Some(display) = chosen {
            self.give_keyboard(display);
        }
        self.show_chosen();
        self.displays[index].canvas.queue_draw();
    }

    fn clicked(self: &Rc<Self>, index: usize, presses: i32, at: (f64, f64)) {
        let state = self.state.borrow();
        let inside = state.chosen.as_ref().is_some_and(|chosen| {
            chosen.display == index
                && match &chosen.alone {
                    Some(alone) => alone.place.contains_point(&point(at)),
                    None => chosen.area.contains(at.0, at.1),
                }
        });
        let (mode, brush, painted) = (state.mode, state.brush, !state.marks.is_empty());
        let dragged = state.dragged_far;
        drop(state);
        if dragged {
            return;
        }
        if presses == 2 && inside {
            self.take(Keep::Both);
            return;
        }
        if presses != 1 {
            return;
        }
        match brush {
            Some(Brush::Text) if inside => return self.ask_text(index, at),
            Some(Brush::Step) if inside => return self.add_step(index, at),
            Some(_) if inside => return,
            _ => {}
        }
        if painted {
            return;
        }
        match mode {
            Mode::Selection if !inside => {
                self.state.borrow_mut().chosen = None;
                self.show_chosen();
            }
            Mode::Selection => {}
            Mode::Window => self.choose_window(index, at),
            Mode::Screen => {
                self.state.borrow_mut().chosen = Some(Chosen {
                    display: index,
                    area: self.displays[index].whole(),
                    alone: None,
                    identifier: None,
                });
                self.give_keyboard(index);
                self.show_chosen();
            }
        }
    }

    fn choose_window(self: &Rc<Self>, index: usize, at: (f64, f64)) {
        let display = &self.displays[index];
        let Some(window) = display.window_at(at.0, at.1) else {
            return;
        };
        let (area, frame) = (window.area, window.frame);
        let (asked, video) = {
            let mut state = self.state.borrow_mut();
            if let Some(alone) = state.chosen.take().and_then(|chosen| chosen.alone) {
                alone.written.discard();
            }
            state.chosen = Some(Chosen {
                display: index,
                area,
                alone: None,
                identifier: window.identifier.clone(),
            });
            state.asked += 1;
            state.take_when_pictured = None;
            (state.asked, state.video)
        };
        self.give_keyboard(index);
        self.show_chosen();
        // A recording shows the window as it is, with no picture of it
        // alone to wait for.
        if video {
            return;
        }
        let Some(screenshots) = self.screenshots.upgrade() else {
            return;
        };
        let point = (
            display.area.x() + at.0.round() as i32,
            display.area.y() + at.1.round() as i32,
        );
        let origin = (display.area.x(), display.area.y());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let pictured = screenshots.picture_window(point).await;
            let Some(tool) = weak.upgrade() else {
                if let Ok((written, _, _)) = pictured {
                    written.discard();
                }
                return;
            };
            let (written, texture, inside) = match pictured {
                Ok(pictured) => pictured,
                Err(error) => {
                    tracing::warn!("no picture of the window: {error}");
                    return;
                }
            };
            let mut state = tool.state.borrow_mut();
            let current = state.asked == asked;
            let Some(chosen) = state.chosen.as_mut().filter(|_| current) else {
                written.discard();
                return;
            };
            chosen.alone = Some(Alone {
                place: placed(&texture, inside, frame, origin),
                texture,
                written,
            });
            let take = state.take_when_pictured.take();
            drop(state);
            tool.show_chosen();
            if let Some(keep) = take {
                tool.take(keep);
            }
        });
    }

    fn hover(&self, index: usize, at: (f64, f64)) {
        let mut state = self.state.borrow_mut();
        let display = &self.displays[index];
        let hovered = match state.mode {
            Mode::Window => display
                .window_at(at.0, at.1)
                .map(|window| (index, window.area)),
            Mode::Screen => Some((index, display.whole())),
            Mode::Selection => None,
        };
        let changed = state.hovered.map(|(at, area)| (at, area.rect()))
            != hovered.map(|(at, area)| (at, area.rect()));
        state.hovered = hovered;
        let cursor = if state.drag.is_some() {
            None
        } else {
            Some(cursor_at(&state, index, at))
        };
        drop(state);
        if let Some(cursor) = cursor {
            display.canvas.set_cursor_from_name(Some(cursor));
        }
        if changed {
            self.redraw();
        }
    }

    fn ask_text(self: &Rc<Self>, index: usize, at: (f64, f64)) {
        let canvas = self.displays[index].canvas.clone();
        let entry = gtk::Entry::builder()
            .placeholder_text(gettext("Text"))
            .width_chars(18)
            .build();
        let popover = gtk::Popover::builder().child(&entry).build();
        popover.set_parent(&canvas);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(
            at.0.round() as i32,
            at.1.round() as i32,
            1,
            1,
        )));
        let weak = Rc::downgrade(self);
        let shown = popover.clone();
        entry.connect_activate(move |entry| {
            let text = entry.text().trim().to_owned();
            if let (false, Some(tool)) = (text.is_empty(), weak.upgrade()) {
                let (color, size) = {
                    let state = tool.state.borrow();
                    (state.color, state.size)
                };
                tool.add(Mark::text(&canvas, point_of(at), &text, color, size));
            }
            shown.popdown();
        });
        popover.connect_closed(|popover| {
            let popover = popover.clone();
            glib::idle_add_local_once(move || popover.unparent());
        });
        popover.popup();
        entry.grab_focus();
    }

    fn add_step(&self, index: usize, at: (f64, f64)) {
        let (number, color, size) = {
            let state = self.state.borrow();
            let steps = state.marks.iter().filter(|mark| mark.is_step()).count();
            (steps + 1, state.color, state.size)
        };
        self.add(Mark::step(
            &self.displays[index].canvas,
            point_of(at),
            number,
            color,
            size,
        ));
    }

    fn add(&self, mark: Mark) {
        let mut state = self.state.borrow_mut();
        state.marks.push(mark);
        state.undone.clear();
        drop(state);
        self.show_undoable();
        self.redraw();
    }

    fn undo(&self) {
        let mut state = self.state.borrow_mut();
        if let Some(mark) = state.marks.pop() {
            state.undone.push(mark);
        }
        drop(state);
        self.show_undoable();
        self.redraw();
    }

    fn redo(&self) {
        let mut state = self.state.borrow_mut();
        if let Some(mark) = state.undone.pop() {
            state.marks.push(mark);
        }
        drop(state);
        self.show_undoable();
        self.redraw();
    }

    fn show_undoable(&self) {
        let state = self.state.borrow();
        self.paint.undo.set_sensitive(!state.marks.is_empty());
        self.paint.redo.set_sensitive(!state.undone.is_empty());
    }

    fn show_capturable(&self) {
        let state = self.state.borrow();
        let ready = state.chosen.as_ref().is_some_and(|chosen| {
            state.video || state.mode != Mode::Window || chosen.alone.is_some()
        });
        self.buttons.capture.set_sensitive(ready);
        self.paint.copy.set_sensitive(ready);
        self.paint.save.set_sensitive(ready);
    }

    fn show_chosen(&self) {
        self.show_capturable();
        self.show_undoable();
        self.redraw();
        let state = self.state.borrow();
        let Some(chosen) = state.chosen.as_ref().filter(|_| !state.video) else {
            drop(state);
            self.paint.window.set_visible(false);
            return;
        };
        let display = &self.displays[chosen.display];
        let around = match &chosen.alone {
            Some(alone) => Area::new(
                f64::from(alone.place.x()),
                f64::from(alone.place.y()),
                f64::from(alone.place.width()),
                f64::from(alone.place.height()),
            ),
            None => chosen.area,
        };
        let (_, width, _, _) = self.paint.bar.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, _, _) = self.paint.bar.measure(gtk::Orientation::Vertical, width);
        let (width, height) = (width + 2 * BAR_SHADOW, height + BAR_SHADOW);
        let (left, top) = paint_bar_place(around, (width, height), display.size().0, display.room);
        let window = &self.paint.window;
        window.set_monitor(Some(&display.monitor));
        window.set_margin(Edge::Left, left);
        window.set_margin(Edge::Top, top);
        drop(state);
        window.set_visible(true);
    }

    fn restore_selection(&self, index: usize) {
        let Some(screenshots) = self.screenshots.upgrade() else {
            return;
        };
        let display = &self.displays[index];
        let kept = screenshots.selections().remove(&display.connector);
        if let Some((x, y, width, height)) = kept {
            let (display_width, display_height) = display.size();
            let area = Area::new(
                f64::from(x),
                f64::from(y),
                f64::from(width),
                f64::from(height),
            )
            .within(display_width, display_height);
            self.state.borrow_mut().chosen = Some(Chosen {
                display: index,
                area,
                alone: None,
                identifier: None,
            });
        }
    }

    fn keep_selection(&self, screenshots: &Screenshots) {
        let state = self.state.borrow();
        let Some(chosen) = state
            .chosen
            .as_ref()
            .filter(|_| state.mode == Mode::Selection)
        else {
            return;
        };
        let area = chosen.area;
        let mut selections = screenshots.selections();
        selections.insert(
            self.displays[chosen.display].connector.clone(),
            (
                area.x.round() as i32,
                area.y.round() as i32,
                area.width.round() as i32,
                area.height.round() as i32,
            ),
        );
        screenshots.keep_selections(&selections);
    }

    fn follow_bar(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.buttons.video.connect_toggled(move |button| {
            if let Some(tool) = weak.upgrade() {
                tool.switch_video(button.is_active());
            }
        });
        for (button, key) in [
            (&self.buttons.system_sound, super::SYSTEM_SOUND),
            (&self.buttons.microphone, super::MICROPHONE),
        ] {
            let weak = Rc::downgrade(self);
            button.connect_toggled(move |button| {
                if let Some(screenshots) =
                    weak.upgrade().and_then(|tool| tool.screenshots.upgrade())
                {
                    screenshots.keep_setting(key, &button.is_active().to_variant());
                }
            });
        }
        for (mode, button) in &self.buttons.modes {
            let (weak, mode) = (Rc::downgrade(self), *mode);
            button.connect_toggled(move |button| {
                if let (true, Some(tool)) = (button.is_active(), weak.upgrade()) {
                    tool.switch_to(mode);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.buttons.pointer.connect_toggled(move |button| {
            if let Some(tool) = weak.upgrade() {
                tool.state.borrow_mut().pointer = button.is_active();
                if let Some(screenshots) = tool.screenshots.upgrade() {
                    screenshots.show_pointer(button.is_active());
                }
                tool.redraw();
            }
        });
        let weak = Rc::downgrade(self);
        self.buttons.close.connect_clicked(move |_| {
            if let Some(tool) = weak.upgrade() {
                tool.close_all();
            }
        });
        let weak = Rc::downgrade(self);
        self.buttons.capture.connect_clicked(move |_| {
            if let Some(tool) = weak.upgrade() {
                tool.take(Keep::Both);
            }
        });
    }

    fn switch_video(&self, video: bool) {
        let mut state = self.state.borrow_mut();
        if state.video == video {
            return;
        }
        state.video = video;
        if let Some(alone) = state.chosen.as_mut().and_then(|chosen| chosen.alone.take()) {
            alone.written.discard();
        }
        state.take_when_pictured = None;
        state.clear_marks();
        let brush = state.brush;
        drop(state);
        if let Some(brush) = brush {
            self.pick(brush, false);
        }
        self.buttons.show_video(video);
        if let Some(screenshots) = self.screenshots.upgrade() {
            screenshots.keep_setting(super::VIDEO, &video.to_variant());
        }
        self.show_chosen();
    }

    fn switch_to(&self, mode: Mode) {
        let mut state = self.state.borrow_mut();
        if state.mode == mode {
            return;
        }
        state.mode = mode;
        let display = state.chosen.take().map(|chosen| {
            if let Some(alone) = chosen.alone {
                alone.written.discard();
            }
            chosen.display
        });
        state.hovered = None;
        state.take_when_pictured = None;
        state.clear_marks();
        drop(state);
        if let Some(screenshots) = self.screenshots.upgrade() {
            screenshots.keep_mode(mode);
        }
        if mode == Mode::Selection
            && let Some(display) = display.or(Some(0))
        {
            self.restore_selection(display);
        }
        self.show_chosen();
    }

    fn follow_paint_bar(self: &Rc<Self>) {
        for (brush, button) in &self.paint.brushes {
            let (weak, brush) = (Rc::downgrade(self), *brush);
            button.connect_toggled(move |button| {
                let Some(tool) = weak.upgrade() else {
                    return;
                };
                let mut state = tool.state.borrow_mut();
                if button.is_active() {
                    state.brush = Some(brush);
                    drop(state);
                    for (other, button) in &tool.paint.brushes {
                        if *other != brush {
                            button.set_active(false);
                        }
                    }
                } else if state.brush == Some(brush) {
                    state.brush = None;
                }
            });
        }
        for (color, button) in &self.paint.colors {
            let (weak, color) = (Rc::downgrade(self), *color);
            button.connect_toggled(move |button| {
                if let (true, Some(tool)) = (button.is_active(), weak.upgrade()) {
                    tool.state.borrow_mut().color = color;
                }
            });
        }
        for (size, button) in &self.paint.sizes {
            let (weak, size) = (Rc::downgrade(self), *size);
            button.connect_toggled(move |button| {
                if let (true, Some(tool)) = (button.is_active(), weak.upgrade()) {
                    tool.state.borrow_mut().size = size;
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.paint.undo.connect_clicked(move |_| {
            if let Some(tool) = weak.upgrade() {
                tool.undo();
            }
        });
        let weak = Rc::downgrade(self);
        self.paint.redo.connect_clicked(move |_| {
            if let Some(tool) = weak.upgrade() {
                tool.redo();
            }
        });
        let weak = Rc::downgrade(self);
        self.paint.copy.connect_clicked(move |_| {
            if let Some(tool) = weak.upgrade() {
                tool.take(Keep::Copy);
            }
        });
        let weak = Rc::downgrade(self);
        self.paint.save.connect_clicked(move |_| {
            if let Some(tool) = weak.upgrade() {
                tool.take(Keep::Save);
            }
        });
    }

    fn take(&self, keep: Keep) {
        let Some(screenshots) = self.screenshots.upgrade() else {
            return;
        };
        if self.state.borrow().video {
            self.record(&screenshots);
            return;
        }
        let mut state = self.state.borrow_mut();
        let Some(chosen) = state.chosen.as_ref() else {
            return;
        };
        if state.mode == Mode::Window && chosen.alone.is_none() {
            state.take_when_pictured = Some(keep);
            return;
        }
        let shot = if state.marks.is_empty()
            && let Some(alone) = state.chosen.as_mut().and_then(|chosen| chosen.alone.take())
        {
            Shot::Written(alone.written)
        } else {
            let shot = self.composite(&state);
            if let Some(alone) = state.chosen.as_mut().and_then(|chosen| chosen.alone.take()) {
                alone.written.discard();
            }
            let Some(shot) = shot else {
                tracing::warn!("the screenshot could not be cut");
                return;
            };
            Shot::Texture(shot)
        };
        drop(state);
        self.keep_selection(&screenshots);
        screenshots.close_tool();
        match shot {
            Shot::Written(written) => screenshots.keep_written(written, keep),
            Shot::Texture(texture) => screenshots.keep(&texture, keep),
        }
    }

    fn record(&self, screenshots: &Rc<Screenshots>) {
        let state = self.state.borrow();
        let Some(chosen) = state.chosen.as_ref() else {
            return;
        };
        let display = &self.displays[chosen.display];
        let picture = display.frozen.picture(true);
        let scale = f64::from(picture.width()) / display.size().0.max(1.0);
        let area = chosen.area;
        let pixels = [area.x, area.y, area.width, area.height].map(|value| value * scale);
        let source = match (&chosen.identifier, state.mode) {
            (Some(identifier), Mode::Window) => Source::Window(identifier.clone()),
            (_, Mode::Screen) => Source::Display {
                connector: display.connector.clone(),
                area: None,
            },
            _ => Source::Display {
                connector: display.connector.clone(),
                area: Some(pixels.map(|value| value.round() as i32)),
            },
        };
        let [x, y, width, height] = pixels.map(|value| value as f32);
        let thumbnail = super::thumbnail(picture, graphene::Rect::new(x, y, width, height));
        drop(state);
        self.keep_selection(screenshots);
        screenshots.close_tool();
        screenshots.record(source, thumbnail);
    }

    fn composite(&self, state: &State) -> Option<gdk::Texture> {
        let chosen = state.chosen.as_ref()?;
        let display = &self.displays[chosen.display];
        let renderer = display.canvas.native()?.renderer()?;
        let snapshot = gtk::Snapshot::new();
        let (picture, place, cut) = if let Some(alone) = &chosen.alone {
            (&alone.texture, alone.place, alone.place)
        } else {
            let (width, height) = display.size();
            let place = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
            (
                display.frozen.picture(state.pointer),
                place,
                chosen.area.rect(),
            )
        };
        let scale = picture.width() as f32 / place.width().max(1.0);
        let size = (
            (cut.width() * scale).round().max(1.0),
            (cut.height() * scale).round().max(1.0),
        );
        snapshot.scale(scale, scale);
        snapshot.translate(&graphene::Point::new(-cut.x(), -cut.y()));
        snapshot.append_texture(picture, &place);
        snapshot.push_clip(&cut);
        let beneath = Beneath {
            picture,
            place,
            renderer: &renderer,
        };
        for mark in &state.marks {
            mark.paint(&snapshot, Some(&beneath));
        }
        snapshot.pop();
        let node = snapshot.to_node()?;
        Some(renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, size.0, size.1))))
    }

    fn draw(&self, index: usize, canvas: &Painted, snapshot: &gtk::Snapshot) {
        let display = &self.displays[index];
        let state = self.state.borrow();
        let (width, height) = display.size();
        let whole = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
        let picture = display.frozen.picture(state.pointer);
        snapshot.append_texture(picture, &whole);
        let dim = gdk::RGBA::new(0.0, 0.0, 0.0, DIM);
        let chosen = state
            .chosen
            .as_ref()
            .filter(|chosen| chosen.display == index);
        let hovered = state
            .hovered
            .filter(|(at, _)| *at == index && state.chosen.is_none())
            .map(|(_, area)| area);
        let Some(shown) = chosen.map(|chosen| chosen.area).or(hovered) else {
            snapshot.append_color(&dim, &whole);
            return;
        };
        let renderer = canvas.native().and_then(|native| native.renderer());
        if let Some(alone) = chosen.and_then(|chosen| chosen.alone.as_ref()) {
            snapshot.append_color(&dim, &whole);
            snapshot.append_texture(&alone.texture, &alone.place);
            if let Some(renderer) = &renderer {
                paint_marks(
                    snapshot,
                    &state,
                    &alone.texture,
                    alone.place,
                    alone.place,
                    renderer,
                );
            }
            return;
        }
        let shape = gsk::RoundedRect::from_rect(shown.rect(), shown.radius as f32);
        // Dim all but the shape.
        snapshot.push_mask(gsk::MaskMode::InvertedAlpha);
        snapshot.push_rounded_clip(&shape);
        snapshot.append_color(&gdk::RGBA::BLACK, shape.bounds());
        snapshot.pop();
        snapshot.pop();
        snapshot.append_color(&dim, &whole);
        snapshot.pop();
        if chosen.is_some()
            && let Some(renderer) = &renderer
        {
            paint_marks(snapshot, &state, picture, whole, shown.rect(), renderer);
        }
        let white = gdk::RGBA::WHITE;
        snapshot.append_border(&shape, &[2.0; 4], &[white; 4]);
        if chosen.is_some() && state.mode == Mode::Selection {
            draw_handles(snapshot, &shown);
            let scale = f64::from(picture.width()) / width.max(1.0);
            draw_size(snapshot, canvas, &shown, scale);
        }
    }
}

enum Shot {
    Written(Written),
    Texture(gdk::Texture),
}

fn display(screenshots: &Rc<Screenshots>, monitor: gdk::Monitor, frozen: Frozen) -> Display {
    let canvas = Painted::new(|_, _, _, _| {});
    canvas.set_hexpand(true);
    canvas.set_vexpand(true);
    let window = layer(screenshots, &canvas, "screenshot", &monitor);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_title(Some(&gettext("Screenshot")));
    let area = monitor.geometry();
    let room = (
        top_bar_height(&screenshots.application, &monitor),
        dock_top(&screenshots.application, &monitor).unwrap_or(area.height()),
    );
    Display {
        room,
        connector: monitor
            .connector()
            .map(|connector| connector.to_string())
            .unwrap_or_default(),
        windows: windows_on(screenshots, &area),
        monitor,
        window,
        canvas,
        area,
        frozen,
    }
}

fn layer(
    screenshots: &Screenshots,
    child: &impl IsA<gtk::Widget>,
    namespace: &str,
    monitor: &gdk::Monitor,
) -> gtk::Window {
    let window = gtk::Window::builder()
        .application(&screenshots.application)
        .title(gettext("Screenshot Bar"))
        .css_classes(["screenshot-tool"])
        .child(child)
        .build();
    window.init_layer_shell();
    window.set_namespace(Some(namespace));
    window.set_layer(Layer::Overlay);
    window.set_monitor(Some(monitor));
    window.set_exclusive_zone(-1);
    window
}

fn windows_on(screenshots: &Screenshots, area: &gdk::Rectangle) -> Vec<OnDisplay> {
    let mut windows: Vec<_> = screenshots
        .wayland
        .windows()
        .into_iter()
        .filter(|window| !window.minimized)
        .filter_map(|window| {
            let frame = window
                .frame
                .filter(|frame| frame.width > 0 && frame.height > 0)?;
            Some((window.last_active, frame, window.corners, window.identifier))
        })
        .collect();
    windows.sort_by_key(|(last_active, ..)| std::cmp::Reverse(*last_active));
    windows
        .into_iter()
        .filter_map(|(_, frame, corners, identifier)| {
            let left = frame.x.max(area.x());
            let top = frame.y.max(area.y());
            let right = (frame.x + frame.width).min(area.x() + area.width());
            let bottom = (frame.y + frame.height).min(area.y() + area.height());
            (right > left && bottom > top).then(|| OnDisplay {
                area: Area {
                    radius: f64::from(corners),
                    ..Area::new(
                        f64::from(left - area.x()),
                        f64::from(top - area.y()),
                        f64::from(right - left),
                        f64::from(bottom - top),
                    )
                },
                frame: (frame.x, frame.y, frame.width, frame.height),
                identifier,
            })
        })
        .collect()
}

fn placed(
    texture: &gdk::Texture,
    inside: [i32; 4],
    (x, y, width, _): (i32, i32, i32, i32),
    origin: (i32, i32),
) -> graphene::Rect {
    let scale = inside[2] as f32 / width.max(1) as f32;
    let scale = if scale > 0.0 { scale } else { 1.0 };
    graphene::Rect::new(
        (x - origin.0) as f32 - inside[0] as f32 / scale,
        (y - origin.1) as f32 - inside[1] as f32 / scale,
        texture.width() as f32 / scale,
        texture.height() as f32 / scale,
    )
}

fn paint_marks(
    snapshot: &gtk::Snapshot,
    state: &State,
    picture: &gdk::Texture,
    place: graphene::Rect,
    clip: graphene::Rect,
    renderer: &gsk::Renderer,
) {
    let beneath = Beneath {
        picture,
        place,
        renderer,
    };
    snapshot.push_clip(&clip);
    for mark in state.marks.iter().chain(state.drawing.iter()) {
        mark.paint(snapshot, Some(&beneath));
    }
    snapshot.pop();
}

fn handles(area: &Area) -> [((i8, i8), (f64, f64)); 8] {
    let (left, top) = (area.x, area.y);
    let (right, bottom) = (area.x + area.width, area.y + area.height);
    let (middle, center) = (area.y + area.height / 2.0, area.x + area.width / 2.0);
    [
        ((-1, -1), (left, top)),
        ((0, -1), (center, top)),
        ((1, -1), (right, top)),
        ((1, 0), (right, middle)),
        ((1, 1), (right, bottom)),
        ((0, 1), (center, bottom)),
        ((-1, 1), (left, bottom)),
        ((-1, 0), (left, middle)),
    ]
}

fn handle_at(area: &Area, (x, y): (f64, f64)) -> Option<(i8, i8)> {
    handles(area)
        .into_iter()
        .find(|(_, (handle_x, handle_y))| (x - handle_x).hypot(y - handle_y) <= HANDLE_REACH)
        .map(|(handle, _)| handle)
}

fn resized(
    start: Area,
    (sideways, upways): (i8, i8),
    (dx, dy): (f64, f64),
    width: f64,
    height: f64,
) -> Area {
    let (mut left, mut top) = (start.x, start.y);
    let (mut right, mut bottom) = (start.x + start.width, start.y + start.height);
    match sideways {
        -1 => left = (left + dx).clamp(0.0, width),
        1 => right = (right + dx).clamp(0.0, width),
        _ => {}
    }
    match upways {
        -1 => top = (top + dy).clamp(0.0, height),
        1 => bottom = (bottom + dy).clamp(0.0, height),
        _ => {}
    }
    let area = Area::between((left, top), (right, bottom));
    Area {
        width: area.width.max(1.0),
        height: area.height.max(1.0),
        ..area
    }
}

fn cursor_at(state: &State, index: usize, at: (f64, f64)) -> &'static str {
    let chosen = state
        .chosen
        .as_ref()
        .filter(|chosen| chosen.display == index);
    let inside = chosen.is_some_and(|chosen| match &chosen.alone {
        Some(alone) => alone.place.contains_point(&point(at)),
        None => chosen.area.contains(at.0, at.1),
    });
    if let (Mode::Selection, Some(chosen)) = (state.mode, chosen)
        && let Some(handle) = handle_at(&chosen.area, at)
    {
        return match handle {
            (-1, -1) => "nw-resize",
            (0, -1) => "n-resize",
            (1, -1) => "ne-resize",
            (1, 0) => "e-resize",
            (1, 1) => "se-resize",
            (0, 1) => "s-resize",
            (-1, 1) => "sw-resize",
            _ => "w-resize",
        };
    }
    match (state.mode, inside, state.brush) {
        (_, true, Some(Brush::Text)) => "text",
        (Mode::Selection, true, None) => "move",
        (_, true, Some(_)) | (Mode::Selection, false, _) => "crosshair",
        _ => "default",
    }
}

fn draw_handles(snapshot: &gtk::Snapshot, area: &Area) {
    let border = gdk::RGBA::new(0.0, 0.0, 0.0, 0.35);
    for (_, (x, y)) in handles(area) {
        let circle = gsk::RoundedRect::from_rect(
            graphene::Rect::new(
                x as f32 - HANDLE_RADIUS,
                y as f32 - HANDLE_RADIUS,
                HANDLE_RADIUS * 2.0,
                HANDLE_RADIUS * 2.0,
            ),
            HANDLE_RADIUS,
        );
        snapshot.push_rounded_clip(&circle);
        snapshot.append_color(&gdk::RGBA::WHITE, circle.bounds());
        snapshot.pop();
        snapshot.append_border(&circle, &[1.0; 4], &[border; 4]);
    }
}

fn draw_size(snapshot: &gtk::Snapshot, canvas: &Painted, area: &Area, scale: f64) {
    let text = format!(
        "{} × {}",
        (area.width * scale).round(),
        (area.height * scale).round()
    );
    let layout = canvas.create_pango_layout(Some(&text));
    let (_, logical) = layout.pixel_extents();
    let (width, height) = (logical.width() as f32 + 12.0, logical.height() as f32 + 6.0);
    let above = area.y as f32 - height - 6.0;
    let top = if above >= 0.0 {
        above
    } else {
        area.y as f32 + 6.0
    };
    let left = area.x as f32 + if above >= 0.0 { 0.0 } else { 6.0 };
    let label = gsk::RoundedRect::from_rect(graphene::Rect::new(left, top, width, height), 6.0);
    snapshot.push_rounded_clip(&label);
    snapshot.append_color(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.7), label.bounds());
    snapshot.pop();
    snapshot.save();
    snapshot.translate(&graphene::Point::new(left + 6.0, top + 3.0));
    snapshot.append_layout(&layout, &gdk::RGBA::WHITE);
    snapshot.restore();
}

fn paint_bar_place(
    around: Area,
    (width, height): (i32, i32),
    display_width: f64,
    (room_top, room_bottom): (i32, i32),
) -> (i32, i32) {
    let middle = (around.x + around.width / 2.0) as i32;
    let left = (middle - width / 2).clamp(
        PAINT_GAP,
        (display_width as i32 - width - PAINT_GAP).max(PAINT_GAP),
    );
    let bottom = (around.y + around.height) as i32;
    let below = bottom + PAINT_GAP;
    let above = around.y as i32 - PAINT_GAP - height;
    let top = if below + height <= room_bottom - PAINT_GAP {
        below
    } else if above >= room_top + PAINT_GAP {
        above
    } else {
        (bottom.min(room_bottom) - height - PAINT_GAP).max(room_top + PAINT_GAP)
    };
    (left, top)
}

fn point(at: (f64, f64)) -> graphene::Point {
    graphene::Point::new(at.0 as f32, at.1 as f32)
}

fn point_of(at: (f64, f64)) -> (f32, f32) {
    (at.0 as f32, at.1 as f32)
}

fn top_bar_height(application: &adw::Application, monitor: &gdk::Monitor) -> i32 {
    shell_window(application, "panel", monitor).map_or(0, |window| window.height())
}

fn dock_top(application: &adw::Application, monitor: &gdk::Monitor) -> Option<i32> {
    let window = shell_window(application, "dock", monitor)?;
    let mut within = vec![window.clone().upcast::<gtk::Widget>()];
    let plate = std::iter::from_fn(|| {
        let widget = within.pop()?;
        within.extend(std::iter::successors(widget.first_child(), |child| {
            child.next_sibling()
        }));
        Some(widget)
    })
    .find(|widget| widget.has_css_class("dock-plate"))?;
    let bounds = plate.compute_bounds(&window)?;
    let height = monitor.geometry().height();
    let top = height - window.height() + bounds.y() as i32;
    (top < height).then_some(top)
}

fn shell_window(
    application: &adw::Application,
    class: &str,
    monitor: &gdk::Monitor,
) -> Option<gtk::Window> {
    application
        .windows()
        .into_iter()
        .filter(|window| window.has_css_class(class))
        .find(|window| {
            window
                .surface()
                .and_then(|surface| WidgetExt::display(window).monitor_at_surface(&surface))
                .as_ref()
                == Some(monitor)
        })
}
