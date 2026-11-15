//! The tool over every display frozen: what is chosen of them, the bar to
//! choose the kind of shot or recording with, and the bar to paint on what
//! is chosen with, beside it, for a shot; and the shots it and the keys
//! take, drawn off screen into pixels.

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use meridian_toolkit::meridian::OutputPictures;
use meridian_toolkit::{
    Align, Anchor, Component, Context, CopyError, Cursor, Display as Connection, Image, Insets,
    KeyboardInteractivity, Keystroke, Keysym, Layer, LayerOptions, Output, Phase, Pixels, Sender,
    Side, Surface, Touch, View, WidgetInput, WidgetLayout, WidgetLook, canvas::Color, copy, empty,
    image, image_part, label, layer, overlay, style::Style,
};

use super::{
    Keep, Screenshots, ShotError, Written,
    bars::{self, BAR_SHADOW},
    marks::{Beneath, Brush, Mark, Size, placed},
    recording::Source,
};

const DIM: f32 = 0.45;
const LEAST_DRAG: f64 = 4.0;
/// How far under the top bar the tool's bar hangs, as far as the cards that
/// open from the top bar do.
const BAR_GAP: i32 = 8;
const PAINT_GAP: i32 = 10;
const HANDLE_REACH: f64 = 10.0;
const HANDLE_RADIUS: f32 = 5.0;
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// The longest side of the picture a notification of a recording shows.
const THUMBNAIL: f64 = 360.0;
const WHITE: Color = [1.0; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Selection,
    Window,
    Screen,
}

impl Mode {
    pub(super) const ALL: [Self; 3] = [Self::Selection, Self::Window, Self::Screen];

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

    fn rect(&self) -> [f64; 4] {
        [self.x, self.y, self.width, self.height]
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

#[derive(Clone)]
pub(super) struct Frozen {
    pub(super) bare: Image,
    pub(super) pointed: Image,
}

impl Frozen {
    fn picture(&self, pointer: bool) -> &Image {
        if pointer { &self.pointed } else { &self.bare }
    }
}

struct OnDisplay {
    area: Area,
    frame: (i32, i32, i32, i32),
    identifier: Option<String>,
}

struct Display {
    output: Output,
    frozen: Frozen,
    windows: Vec<OnDisplay>,
    room: (i32, i32),
}

impl Display {
    fn size(&self) -> (f64, f64) {
        (f64::from(self.output.width), f64::from(self.output.height))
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

    fn scale(&self) -> f64 {
        let (width, _) = self.frozen.bare.size();
        f64::from(width) / self.size().0.max(1.0)
    }
}

struct Alone {
    picture: Image,
    place: Area,
    written: Written,
}

struct Chosen {
    display: usize,
    area: Area,
    alone: Option<Alone>,
    identifier: Option<String>,
    frame: (i32, i32, i32, i32),
}

impl Chosen {
    fn new(display: usize, area: Area) -> Self {
        Self {
            display,
            area,
            alone: None,
            identifier: None,
            frame: (0, 0, 0, 0),
        }
    }

    fn covers(&self, display: usize, (x, y): (f64, f64)) -> bool {
        self.display == display
            && self
                .alone
                .as_ref()
                .map_or(self.area, |alone| alone.place)
                .contains(x, y)
    }
}

#[derive(Clone, Copy)]
enum Drag {
    New { display: usize, from: (f64, f64) },
    Move { start: Area },
    Resize { handle: (i8, i8), start: Area },
    Paint,
}

struct Pressed {
    display: usize,
    from: (f64, f64),
    far: bool,
}

struct Writing {
    display: usize,
    at: (f64, f64),
    text: String,
}

pub(super) struct Tool {
    main: usize,
    displays: Vec<Display>,
    pub(super) mode: Mode,
    pub(super) video: bool,
    pub(super) pointer: bool,
    pub(super) system_sound: bool,
    pub(super) microphone: bool,
    chosen: Option<Chosen>,
    hovered: Option<(usize, Area)>,
    cursors: Vec<Cursor>,
    keyboard: usize,
    drag: Option<Drag>,
    pressed: Option<Pressed>,
    clicked: Option<(usize, (f64, f64), Instant)>,
    pub(super) brush: Option<Brush>,
    pub(super) color: usize,
    pub(super) size: Size,
    marks: Vec<Mark>,
    undone: Vec<Mark>,
    drawing: Option<Mark>,
    writing: Option<Writing>,
    /// Counts the windows asked to be pictured alone, so that only the
    /// last one asked for is shown.
    asked: u32,
    take_when_pictured: Option<Keep>,
}

struct Copying {
    id: u64,
    picture: Image,
    place: [f64; 4],
    cut: [f64; 4],
    marks: Vec<Mark>,
    scale: f64,
    then: Then,
}

#[derive(Clone)]
pub(super) enum Then {
    Keep(Keep),
    Record(Source),
}

#[derive(Clone)]
pub(super) enum Message {
    Open(Option<String>),
    Opened(String, Vec<(Output, Frozen)>),
    OpenFailed,
    Shoot { window: bool },
    RecordScreen,
    Pictured(Option<Image>, Then),
    Copied(u64, Result<Pixels, CopyError>),
    WindowPictured(u32, Option<(Written, Pixels, [i32; 4])>),
    Touched(usize, Touch),
    Pointed(usize, Option<(f32, f32)>),
    Key(Keystroke),
    Video(bool),
    Mode(Mode),
    ShowPointer,
    SystemSound,
    Microphone,
    Close,
    Brush(Brush),
    Color(usize),
    Size(Size),
    Undo,
    Redo,
    Take(Keep),
    Typed(String),
    Write,
    StopWriting,
}

pub(super) struct Shots {
    screenshots: Weak<Screenshots>,
    connection: Connection,
    sender: Sender<Message>,
    tool: Option<Tool>,
    opening: bool,
    copying: Vec<Copying>,
    next_copy: u64,
}

impl Shots {
    pub(super) fn new(
        screenshots: Weak<Screenshots>,
        connection: &Connection,
        sender: Sender<Message>,
    ) -> Self {
        Self {
            screenshots,
            connection: connection.clone(),
            sender,
            tool: None,
            opening: false,
            copying: Vec::new(),
            next_copy: 0,
        }
    }

    fn copy(
        &mut self,
        picture: Image,
        (place, cut): ([f64; 4], [f64; 4]),
        marks: Vec<Mark>,
        scale: f64,
        then: Then,
    ) {
        let id = self.next_copy;
        self.next_copy += 1;
        self.copying.push(Copying {
            id,
            picture,
            place,
            cut,
            marks,
            scale,
            then,
        });
    }

    fn copy_whole(&mut self, picture: Image, then: Then) {
        let (width, height) = picture.size();
        let whole = [0.0, 0.0, f64::from(width), f64::from(height)];
        let scale = match then {
            Then::Keep(_) => 1.0,
            Then::Record(_) => thumbnail_scale(whole),
        };
        self.copy(picture, (whole, whole), Vec::new(), scale, then);
    }

    fn open(&mut self, connector: Option<String>) {
        if self.tool.is_some() || self.opening {
            return;
        }
        self.opening = true;
        let (sender, connection) = (self.sender.clone(), self.connection.clone());
        glib::spawn_future_local(async move {
            let connector = match connector {
                Some(connector) => Ok(connector),
                None => crate::session::pointer_output().await,
            };
            match connector {
                Ok(connector) => freeze(&connection, connector, &sender),
                Err(error) => {
                    tracing::warn!("no screenshot: {error}");
                    sender.send(Message::OpenFailed);
                }
            }
        });
    }

    fn opened(&mut self, connector: &str, frozen: Vec<(Output, Frozen)>) {
        self.opening = false;
        let Some(screenshots) = self.screenshots.upgrade() else {
            return;
        };
        if frozen.is_empty() {
            tracing::warn!("no screenshot: {}", ShotError::Unpictured);
            return;
        }
        self.tool = Some(Tool::new(&screenshots, connector, frozen));
    }

    fn shoot(&self, window: bool) {
        if self.tool.is_some() || self.opening {
            return;
        }
        let Some(screenshots) = self.screenshots.upgrade() else {
            return;
        };
        if window {
            screenshots.shoot_window();
            return;
        }
        let pointer = screenshots.shows_pointer();
        self.picture_pointer_output(pointer, |_| Then::Keep(Keep::Both));
    }

    fn record_screen(&self) {
        let Some(screenshots) = self.screenshots.upgrade() else {
            return;
        };
        if screenshots.recording() {
            screenshots.stop_recording();
            return;
        }
        if self.tool.is_some() || self.opening {
            return;
        }
        self.picture_pointer_output(true, |connector| {
            Then::Record(Source::Display {
                connector,
                area: None,
            })
        });
    }

    fn picture_pointer_output(&self, pointer: bool, then: impl FnOnce(String) -> Then + 'static) {
        let (sender, connection) = (self.sender.clone(), self.connection.clone());
        glib::spawn_future_local(async move {
            let connector = match crate::session::pointer_output().await {
                Ok(connector) => connector,
                Err(error) => {
                    tracing::warn!("no picture of the display: {error}");
                    return;
                }
            };
            let then = then(connector.clone());
            connection.picture_output(&connector, pointer, move |picture| {
                sender.send(Message::Pictured(picture, then));
            });
        });
    }

    fn pictured(&mut self, picture: Option<Image>, then: Then) {
        match (picture, then) {
            (Some(picture), then) => self.copy_whole(picture, then),
            (None, Then::Keep(_)) => tracing::warn!("no screenshot: {}", ShotError::NoPictures),
            (None, Then::Record(source)) => {
                if let Some(screenshots) = self.screenshots.upgrade() {
                    screenshots.record(source, None);
                }
            }
        }
    }

    fn copied(&mut self, id: u64, pixels: Result<Pixels, CopyError>) {
        let Some(at) = self.copying.iter().position(|copying| copying.id == id) else {
            return;
        };
        let copying = self.copying.remove(at);
        let Some(screenshots) = self.screenshots.upgrade() else {
            return;
        };
        match (pixels, copying.then) {
            (Ok(pixels), Then::Keep(keep)) => screenshots.keep(pixels, keep),
            (Err(error), Then::Keep(_)) => tracing::warn!("the screenshot was not drawn: {error}"),
            (pixels, Then::Record(source)) => {
                let thumbnail = pixels
                    .inspect_err(|error| tracing::warn!("no picture of the recording: {error}"))
                    .ok()
                    .and_then(|pixels| super::thumbnail(&pixels));
                screenshots.record(source, thumbnail);
            }
        }
    }

    fn close(&mut self) {
        let Some(mut tool) = self.tool.take() else {
            return;
        };
        if let Some(screenshots) = self.screenshots.upgrade() {
            tool.keep_selection(&screenshots);
        }
        if let Some(alone) = tool.chosen.take().and_then(|chosen| chosen.alone) {
            alone.written.discard();
        }
    }

    fn take(&mut self, keep: Keep) {
        let Some(screenshots) = self.screenshots.upgrade() else {
            return;
        };
        let Some(tool) = self.tool.as_mut() else {
            return;
        };
        let Some(chosen) = tool.chosen.as_ref() else {
            return;
        };
        if tool.video {
            let (source, picture, cut) = tool.recorded();
            self.close();
            let (width, height) = picture.size();
            let place = [0.0, 0.0, f64::from(width), f64::from(height)];
            let scale = thumbnail_scale(cut);
            self.copy(
                picture,
                (place, cut),
                Vec::new(),
                scale,
                Then::Record(source),
            );
            return;
        }
        if tool.mode == Mode::Window && chosen.alone.is_none() {
            tool.take_when_pictured = Some(keep);
            return;
        }
        let (index, area) = (chosen.display, chosen.area);
        let marks = std::mem::take(&mut tool.marks);
        let alone = tool.chosen.as_mut().and_then(|chosen| chosen.alone.take());
        let display = &tool.displays[index];
        let (picture, place, cut, scale) = match &alone {
            Some(alone) => {
                let (width, _) = alone.picture.size();
                let place = alone.place.rect();
                (
                    alone.picture.clone(),
                    place,
                    place,
                    f64::from(width) / place[2].max(1.0),
                )
            }
            None => (
                display.frozen.picture(tool.pointer).clone(),
                display.whole().rect(),
                area.rect(),
                display.scale(),
            ),
        };
        self.close();
        match alone {
            Some(alone) if marks.is_empty() => screenshots.keep_written(alone.written, keep),
            alone => {
                if let Some(alone) = alone {
                    alone.written.discard();
                }
                self.copy(picture, (place, cut), marks, scale, Then::Keep(keep));
            }
        }
    }

    fn copies(&self) -> impl Iterator<Item = Surface<Message>> + '_ {
        self.copying.iter().map(|copying| {
            let [x, y, width, height] = copying.cut;
            let [left, top, across, _] = copying.place;
            let (pixels_across, _) = copying.picture.size();
            let to_pixels = f64::from(pixels_across) / across.max(1.0);
            #[expect(clippy::cast_possible_truncation, reason = "places on a picture")]
            let part = [x - left, y - top, width, height].map(|side| (side * to_pixels) as f32);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the size of a shot"
            )]
            let size = [width, height].map(|side| side.round().max(1.0) as u32);
            let place = copying.place.map(narrow);
            let beneath = Beneath {
                picture: &copying.picture,
                place,
            };
            let origin = (narrow(x), narrow(y));
            let mut drawn = vec![
                image_part(&copying.picture, (part[0], part[1], part[2], part[3]), 0)
                    .min_size(narrow(width), narrow(height)),
            ];
            drawn.extend(
                copying
                    .marks
                    .iter()
                    .map(|mark| mark.view(Some(&beneath), origin, (narrow(width), narrow(height)))),
            );
            let id = copying.id;
            copy(
                ("copy", id),
                (size[0], size[1]),
                copying.scale,
                overlay(drawn).clip(),
                move |pixels| Message::Copied(id, pixels),
            )
        })
    }
}

impl Component for Shots {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Open(connector) => self.open(connector),
            Message::Opened(connector, frozen) => self.opened(&connector, frozen),
            Message::OpenFailed => self.opening = false,
            Message::Shoot { window } => self.shoot(window),
            Message::RecordScreen => self.record_screen(),
            Message::Pictured(picture, then) => self.pictured(picture, then),
            Message::Copied(id, pixels) => self.copied(id, pixels),
            Message::Close => self.close(),
            Message::Take(keep) => self.take(keep),
            message => {
                let Some(tool) = self.tool.as_mut() else {
                    return;
                };
                let screenshots = self.screenshots.upgrade();
                match tool.update(
                    message,
                    screenshots.as_ref(),
                    &self.connection,
                    &self.sender,
                ) {
                    Some(Message::Close) => self.close(),
                    Some(Message::Take(keep)) => self.take(keep),
                    _ => {}
                }
            }
        }
    }

    fn view(&self, cx: &Context) -> Vec<Surface<Message>> {
        let style = cx.style();
        let mut surfaces: Vec<Surface<Message>> = self
            .tool
            .as_ref()
            .map(|tool| tool.surfaces(style))
            .unwrap_or_default();
        surfaces.extend(self.copies());
        surfaces
    }
}

type Pictures = Vec<(Output, [Option<Option<Image>>; 2])>;

fn freeze(connection: &Connection, connector: String, sender: &Sender<Message>) {
    let outputs = connection.outputs();
    if outputs.is_empty() {
        sender.send(Message::OpenFailed);
        return;
    }
    let pictures: Rc<RefCell<Pictures>> = Rc::new(RefCell::new(
        outputs
            .iter()
            .map(|output| (output.clone(), [None, None]))
            .collect(),
    ));
    let connector = Rc::new(connector);
    for (index, output) in outputs.iter().enumerate() {
        for (shown, pointer) in [false, true].into_iter().enumerate() {
            let (pictures, sender, connector) =
                (Rc::clone(&pictures), sender.clone(), Rc::clone(&connector));
            connection.picture_output(&output.name, pointer, move |picture| {
                let all = {
                    let mut pictures = pictures.borrow_mut();
                    pictures[index].1[shown] = Some(picture);
                    pictures
                        .iter()
                        .all(|(_, both)| both.iter().all(Option::is_some))
                };
                if !all {
                    return;
                }
                let frozen = pictures
                    .take()
                    .into_iter()
                    .filter_map(|(output, [bare, pointed])| {
                        if let (Some(Some(bare)), Some(Some(pointed))) = (bare, pointed) {
                            Some((output, Frozen { bare, pointed }))
                        } else {
                            tracing::warn!("{} not pictured", output.name);
                            None
                        }
                    })
                    .collect();
                sender.send(Message::Opened((*connector).clone(), frozen));
            });
        }
    }
}

fn thumbnail_scale(cut: [f64; 4]) -> f64 {
    (THUMBNAIL / cut[2].max(cut[3]).max(1.0)).min(1.0)
}

#[expect(clippy::cast_possible_truncation, reason = "places on a display")]
fn narrow(value: f64) -> f32 {
    value as f32
}

impl Tool {
    fn new(screenshots: &Screenshots, connector: &str, frozen: Vec<(Output, Frozen)>) -> Self {
        let mut displays: Vec<Display> = frozen
            .into_iter()
            .map(|(output, frozen)| {
                let top = screenshots.bar_height(&output.name);
                let bottom = screenshots.dock_top(&output).unwrap_or(output.height);
                Display {
                    windows: windows_on(screenshots, &output),
                    room: (top, bottom),
                    output,
                    frozen,
                }
            })
            .collect();
        let main = displays
            .iter()
            .position(|display| display.output.name == connector)
            .unwrap_or(0);
        displays[main].room.0 += BAR_GAP + bars::TOOL_BAR_HEIGHT;
        let cursors = vec![Cursor::Default; displays.len()];
        let mut tool = Self {
            main,
            displays,
            mode: screenshots.mode(),
            video: screenshots.video(),
            pointer: screenshots.shows_pointer(),
            system_sound: screenshots.records_system_sound(),
            microphone: screenshots.records_microphone(),
            chosen: None,
            hovered: None,
            cursors,
            keyboard: main,
            drag: None,
            pressed: None,
            clicked: None,
            brush: None,
            color: 0,
            size: Size::Medium,
            marks: Vec::new(),
            undone: Vec::new(),
            drawing: None,
            writing: None,
            asked: 0,
            take_when_pictured: None,
        };
        if tool.mode == Mode::Selection {
            tool.restore_selection(screenshots, main);
        }
        tool
    }

    fn update(
        &mut self,
        message: Message,
        screenshots: Option<&Rc<Screenshots>>,
        connection: &Connection,
        sender: &Sender<Message>,
    ) -> Option<Message> {
        match message {
            Message::Touched(index, touch) => {
                return self.touched(index, touch, screenshots, sender);
            }
            Message::Pointed(index, Some((x, y))) => {
                self.hover(index, (f64::from(x), f64::from(y)));
            }
            Message::Key(keystroke) => return self.key(&keystroke),
            Message::Video(video) => self.switch_video(video, screenshots),
            Message::Mode(mode) => self.switch_to(mode, screenshots),
            Message::ShowPointer => {
                self.pointer = !self.pointer;
                if let Some(screenshots) = screenshots {
                    screenshots.show_pointer(self.pointer);
                }
            }
            Message::SystemSound => {
                self.system_sound = !self.system_sound;
                if let Some(screenshots) = screenshots {
                    screenshots.keep_setting(super::SYSTEM_SOUND, &self.system_sound.into());
                }
            }
            Message::Microphone => {
                self.microphone = !self.microphone;
                if let Some(screenshots) = screenshots {
                    screenshots.keep_setting(super::MICROPHONE, &self.microphone.into());
                }
            }
            Message::Brush(brush) => self.pick(brush, self.brush != Some(brush)),
            Message::Color(color) => self.color = color,
            Message::Size(size) => self.size = size,
            Message::Undo => self.undo(),
            Message::Redo => self.redo(),
            Message::Typed(text) => {
                if let Some(writing) = &mut self.writing {
                    writing.text = text;
                }
            }
            Message::Write => self.write(),
            Message::StopWriting => self.writing = None,
            Message::WindowPictured(asked, pictured) => {
                return self.window_pictured(asked, pictured, connection);
            }
            _ => {}
        }
        None
    }

    fn color(&self) -> Color {
        super::marks::COLORS[self.color].1
    }

    fn key(&mut self, keystroke: &Keystroke) -> Option<Message> {
        if !keystroke.pressed {
            return None;
        }
        let modifiers = keystroke.modifiers;
        let control = modifiers.control;
        let key = keystroke.keysym;
        let enter = key == Keysym::Return || key == Keysym::KP_Enter;
        let is = |lower: Keysym, upper: Keysym| key == lower || key == upper;
        if self.video {
            return match (control, key) {
                (false, Keysym::Escape) => Some(Message::Close),
                (false, _) if enter => Some(Message::Take(Keep::Both)),
                _ => None,
            };
        }
        if key == Keysym::Escape && !control {
            return match self.brush {
                Some(brush) => {
                    self.pick(brush, false);
                    None
                }
                None => Some(Message::Close),
            };
        }
        if enter && !control {
            return Some(Message::Take(Keep::Both));
        }
        if control {
            if is(Keysym::c, Keysym::C) {
                return Some(Message::Take(Keep::Copy));
            }
            if is(Keysym::s, Keysym::S) {
                return Some(Message::Take(Keep::Save));
            }
            if is(Keysym::z, Keysym::Z) && modifiers.shift || is(Keysym::y, Keysym::Y) {
                self.redo();
            } else if is(Keysym::z, Keysym::Z) {
                self.undo();
            }
            return None;
        }
        let brush = [
            (Keysym::p, Brush::Pen),
            (Keysym::h, Brush::Highlighter),
            (Keysym::a, Brush::Arrow),
            (Keysym::b, Brush::Box),
            (Keysym::t, Brush::Text),
            (Keysym::r, Brush::Redact),
            (Keysym::n, Brush::Step),
        ]
        .into_iter()
        .find(|(lower, _)| key == *lower)
        .map(|(_, brush)| brush);
        if let Some(brush) = brush {
            self.pick(brush, true);
        }
        None
    }

    fn pick(&mut self, brush: Brush, picked: bool) {
        if picked {
            self.brush = Some(brush);
        } else if self.brush == Some(brush) {
            self.brush = None;
        }
    }

    fn touched(
        &mut self,
        index: usize,
        touch: Touch,
        screenshots: Option<&Rc<Screenshots>>,
        sender: &Sender<Message>,
    ) -> Option<Message> {
        let at = (f64::from(touch.x), f64::from(touch.y));
        match touch.phase {
            Phase::Down => {
                self.pressed = Some(Pressed {
                    display: index,
                    from: at,
                    far: false,
                });
                self.press(index, at);
            }
            Phase::Moved => {
                let pressed = self.pressed.as_mut()?;
                let (dx, dy) = (at.0 - pressed.from.0, at.1 - pressed.from.1);
                pressed.far |= dx.hypot(dy) >= LEAST_DRAG;
                let (display, from) = (pressed.display, pressed.from);
                self.dragged(display, from, (dx, dy));
            }
            Phase::Up => {
                let pressed = self.pressed.take()?;
                self.let_go();
                if !pressed.far {
                    return self.clicked(pressed.display, pressed.from, screenshots, sender);
                }
            }
            Phase::Cancelled => {
                self.pressed = None;
                self.drag = None;
                self.drawing = None;
            }
        }
        None
    }

    fn press(&mut self, index: usize, at: (f64, f64)) {
        let chosen = self
            .chosen
            .as_ref()
            .filter(|chosen| chosen.display == index);
        let inside = chosen.is_some_and(|chosen| chosen.covers(index, at));
        let handle = chosen
            .filter(|_| self.mode == Mode::Selection)
            .and_then(|chosen| handle_at(&chosen.area, at).map(|handle| (handle, chosen.area)));
        self.drag = if let Some((handle, start)) = handle {
            Some(Drag::Resize { handle, start })
        } else if inside && let Some(brush) = self.brush {
            self.drawing = Mark::begin(brush, point_of(at), self.color(), self.size);
            self.drawing.is_some().then_some(Drag::Paint)
        } else if self.mode == Mode::Selection && inside {
            chosen.map(|chosen| Drag::Move { start: chosen.area })
        } else if self.mode == Mode::Selection && self.marks.is_empty() {
            Some(Drag::New {
                display: index,
                from: at,
            })
        } else {
            None
        };
    }

    fn dragged(&mut self, index: usize, from: (f64, f64), (dx, dy): (f64, f64)) {
        let (width, height) = self.displays[index].size();
        let area = match self.drag {
            Some(Drag::New { display, from }) if dx.hypot(dy) >= LEAST_DRAG => {
                let to = (
                    (from.0 + dx).clamp(0.0, width),
                    (from.1 + dy).clamp(0.0, height),
                );
                self.chosen = Some(Chosen::new(display, Area::between(from, to)));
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
                if let Some(mark) = self.drawing.as_mut() {
                    mark.extend(point_of((from.0 + dx, from.1 + dy)));
                }
                None
            }
            _ => None,
        };
        if let (Some(area), Some(chosen)) = (area, self.chosen.as_mut()) {
            chosen.area = area;
        }
    }

    fn let_go(&mut self) {
        let drag = self.drag.take();
        if matches!(drag, Some(Drag::Paint))
            && let Some(mark) = self.drawing.take()
        {
            self.marks.push(mark);
            self.undone.clear();
        }
        if let Some(chosen) = &self.chosen {
            self.keyboard = chosen.display;
        }
    }

    fn clicked(
        &mut self,
        index: usize,
        at: (f64, f64),
        screenshots: Option<&Rc<Screenshots>>,
        sender: &Sender<Message>,
    ) -> Option<Message> {
        let now = Instant::now();
        let double = self.clicked.take().is_some_and(|(display, near, when)| {
            display == index
                && now.duration_since(when) <= DOUBLE_CLICK
                && (near.0 - at.0).hypot(near.1 - at.1) < LEAST_DRAG
        });
        if !double {
            self.clicked = Some((index, at, now));
        }
        let inside = self
            .chosen
            .as_ref()
            .is_some_and(|chosen| chosen.covers(index, at));
        if double && inside {
            return Some(Message::Take(Keep::Both));
        }
        if double {
            return None;
        }
        match self.brush {
            Some(Brush::Text) if inside => {
                self.writing = Some(Writing {
                    display: index,
                    at,
                    text: String::new(),
                });
                return None;
            }
            Some(Brush::Step) if inside => {
                let number = self.marks.iter().filter(|mark| mark.is_step()).count() + 1;
                self.add(Mark::step(point_of(at), number, self.color(), self.size));
                return None;
            }
            Some(_) if inside => return None,
            _ => {}
        }
        if !self.marks.is_empty() {
            return None;
        }
        match self.mode {
            Mode::Selection if !inside => self.chosen = None,
            Mode::Selection => {}
            Mode::Window => self.choose_window(index, at, screenshots, sender),
            Mode::Screen => {
                self.chosen = Some(Chosen::new(index, self.displays[index].whole()));
                self.keyboard = index;
            }
        }
        None
    }

    fn choose_window(
        &mut self,
        index: usize,
        at: (f64, f64),
        screenshots: Option<&Rc<Screenshots>>,
        sender: &Sender<Message>,
    ) {
        let display = &self.displays[index];
        let Some(window) = display.window_at(at.0, at.1) else {
            return;
        };
        if let Some(alone) = self.chosen.take().and_then(|chosen| chosen.alone) {
            alone.written.discard();
        }
        self.chosen = Some(Chosen {
            identifier: window.identifier.clone(),
            frame: window.frame,
            ..Chosen::new(index, window.area)
        });
        self.asked += 1;
        self.take_when_pictured = None;
        self.keyboard = index;
        // A recording shows the window as it is, with no picture of it
        // alone to wait for.
        let Some(screenshots) = screenshots.filter(|_| !self.video) else {
            return;
        };
        #[expect(clippy::cast_possible_truncation, reason = "a point on a display")]
        let point = (
            display.output.x + at.0.round() as i32,
            display.output.y + at.1.round() as i32,
        );
        let (asked, sender) = (self.asked, sender.clone());
        let pictured = screenshots.picture_window(point);
        glib::spawn_future_local(async move {
            let pictured = pictured
                .await
                .inspect_err(|error| tracing::warn!("no picture of the window: {error}"))
                .ok();
            sender.send(Message::WindowPictured(asked, pictured));
        });
    }

    fn window_pictured(
        &mut self,
        asked: u32,
        pictured: Option<(Written, Pixels, [i32; 4])>,
        connection: &Connection,
    ) -> Option<Message> {
        let (written, pixels, inside) = pictured?;
        let current = self.asked == asked;
        let Some(chosen) = self.chosen.as_mut().filter(|_| current) else {
            written.discard();
            return None;
        };
        let Some(picture) =
            connection.image_from_pixels(pixels.width, pixels.height, pixels.stride, &pixels.bytes)
        else {
            written.discard();
            return None;
        };
        let display = &self.displays[chosen.display];
        chosen.alone = Some(Alone {
            place: placed_alone(
                picture.size(),
                inside,
                chosen.frame,
                (display.output.x, display.output.y),
            ),
            picture,
            written,
        });
        self.take_when_pictured.take().map(Message::Take)
    }

    fn hover(&mut self, index: usize, at: (f64, f64)) {
        let display = &self.displays[index];
        self.hovered = match self.mode {
            Mode::Window => display
                .window_at(at.0, at.1)
                .map(|window| (index, window.area)),
            Mode::Screen => Some((index, display.whole())),
            Mode::Selection => None,
        };
        if self.drag.is_none() {
            self.cursors[index] = self.cursor_at(index, at);
        }
    }

    fn write(&mut self) {
        let Some(writing) = self.writing.take() else {
            return;
        };
        let text = writing.text.trim();
        if !text.is_empty() {
            self.add(Mark::text(
                point_of(writing.at),
                text,
                self.color(),
                self.size,
            ));
        }
    }

    fn add(&mut self, mark: Mark) {
        self.marks.push(mark);
        self.undone.clear();
    }

    fn undo(&mut self) {
        if let Some(mark) = self.marks.pop() {
            self.undone.push(mark);
        }
    }

    fn redo(&mut self) {
        if let Some(mark) = self.undone.pop() {
            self.marks.push(mark);
        }
    }

    pub(super) fn capturable(&self) -> bool {
        self.chosen
            .as_ref()
            .is_some_and(|chosen| self.video || self.mode != Mode::Window || chosen.alone.is_some())
    }

    pub(super) fn undoable(&self) -> bool {
        !self.marks.is_empty()
    }

    pub(super) fn redoable(&self) -> bool {
        !self.undone.is_empty()
    }

    fn restore_selection(&mut self, screenshots: &Screenshots, index: usize) {
        let display = &self.displays[index];
        let kept = screenshots.selections().remove(&display.output.name);
        if let Some((x, y, width, height)) = kept {
            let (display_width, display_height) = display.size();
            let area = Area::new(
                f64::from(x),
                f64::from(y),
                f64::from(width),
                f64::from(height),
            )
            .within(display_width, display_height);
            self.chosen = Some(Chosen::new(index, area));
        }
    }

    fn keep_selection(&self, screenshots: &Screenshots) {
        let Some(chosen) = self
            .chosen
            .as_ref()
            .filter(|_| self.mode == Mode::Selection)
        else {
            return;
        };
        let area = chosen.area;
        let mut selections = screenshots.selections();
        #[expect(clippy::cast_possible_truncation, reason = "places on a display")]
        selections.insert(
            self.displays[chosen.display].output.name.clone(),
            (
                area.x.round() as i32,
                area.y.round() as i32,
                area.width.round() as i32,
                area.height.round() as i32,
            ),
        );
        screenshots.keep_selections(&selections);
    }

    fn switch_video(&mut self, video: bool, screenshots: Option<&Rc<Screenshots>>) {
        if self.video == video {
            return;
        }
        self.video = video;
        if let Some(alone) = self.chosen.as_mut().and_then(|chosen| chosen.alone.take()) {
            alone.written.discard();
        }
        self.take_when_pictured = None;
        self.clear_marks();
        self.brush = None;
        if let Some(screenshots) = screenshots {
            screenshots.keep_setting(super::VIDEO, &video.into());
        }
    }

    fn switch_to(&mut self, mode: Mode, screenshots: Option<&Rc<Screenshots>>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        let display = self.chosen.take().map(|chosen| {
            if let Some(alone) = chosen.alone {
                alone.written.discard();
            }
            chosen.display
        });
        self.hovered = None;
        self.take_when_pictured = None;
        self.clear_marks();
        let Some(screenshots) = screenshots else {
            return;
        };
        screenshots.keep_mode(mode);
        if mode == Mode::Selection {
            self.restore_selection(screenshots, display.unwrap_or(0));
        }
    }

    fn clear_marks(&mut self) {
        self.marks.clear();
        self.undone.clear();
        self.drawing = None;
    }

    fn recorded(&self) -> (Source, Image, [f64; 4]) {
        let chosen = self.chosen.as_ref().expect("something chosen");
        let display = &self.displays[chosen.display];
        let scale = display.scale();
        let area = chosen.area;
        let pixels = [area.x, area.y, area.width, area.height].map(|value| value * scale);
        #[expect(clippy::cast_possible_truncation, reason = "places on a display")]
        let source = match (&chosen.identifier, self.mode) {
            (Some(identifier), Mode::Window) => Source::Window(identifier.clone()),
            (_, Mode::Screen) => Source::Display {
                connector: display.output.name.clone(),
                area: None,
            },
            _ => Source::Display {
                connector: display.output.name.clone(),
                area: Some(pixels.map(|value| value.round() as i32)),
            },
        };
        (source, display.frozen.pointed.clone(), pixels)
    }

    fn cursor_at(&self, index: usize, at: (f64, f64)) -> Cursor {
        let chosen = self
            .chosen
            .as_ref()
            .filter(|chosen| chosen.display == index);
        let inside = chosen.is_some_and(|chosen| chosen.covers(index, at));
        if let (Mode::Selection, Some(chosen)) = (self.mode, chosen)
            && let Some(handle) = handle_at(&chosen.area, at)
        {
            return match handle {
                (-1, -1) => Cursor::NorthWestResize,
                (0, -1) => Cursor::NorthResize,
                (1, -1) => Cursor::NorthEastResize,
                (1, 0) => Cursor::EastResize,
                (1, 1) => Cursor::SouthEastResize,
                (0, 1) => Cursor::SouthResize,
                (-1, 1) => Cursor::SouthWestResize,
                _ => Cursor::WestResize,
            };
        }
        match (self.mode, inside, self.brush) {
            (_, true, Some(Brush::Text)) => Cursor::Text,
            (Mode::Selection, true, None) => Cursor::Move,
            (_, true, Some(_)) | (Mode::Selection, false, _) => Cursor::Crosshair,
            _ => Cursor::Default,
        }
    }

    fn surfaces(&self, style: &Style) -> Vec<Surface<Message>> {
        let mut surfaces: Vec<Surface<Message>> = (0..self.displays.len())
            .map(|index| self.display_surface(index))
            .collect();
        let main = &self.displays[self.main].output;
        surfaces.push(layer(
            "screenshot-bar",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top,
                margins: [BAR_GAP, 0, 0, 0],
                output: Some(main.name.clone()),
                namespace: "screenshot-bar".to_owned(),
                ..LayerOptions::default()
            },
            bars::tool_bar(style, self),
        ));
        if let Some(paint) = self.paint_bar(style) {
            surfaces.push(paint);
        }
        surfaces
    }

    fn paint_bar(&self, style: &Style) -> Option<Surface<Message>> {
        let chosen = self.chosen.as_ref().filter(|_| !self.video)?;
        if matches!(
            self.drag,
            Some(Drag::New { .. } | Drag::Move { .. } | Drag::Resize { .. })
        ) {
            return None;
        }
        let display = &self.displays[chosen.display];
        let around = chosen
            .alone
            .as_ref()
            .map_or(chosen.area, |alone| alone.place);
        let (width, height) = bars::PAINT_BAR_SIZE;
        let size = (width + 2 * BAR_SHADOW, height + BAR_SHADOW);
        let (left, top) = paint_bar_place(around, size, display.size().0, display.room);
        Some(layer(
            "screenshot-paint",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                exclusive_zone: -1,
                margins: [top, 0, 0, left],
                output: Some(display.output.name.clone()),
                namespace: "screenshot-paint".to_owned(),
                ..LayerOptions::default()
            },
            bars::paint_bar(style, self),
        ))
    }

    fn display_surface(&self, index: usize) -> Surface<Message> {
        let display = &self.displays[index];
        layer(
            ("screenshot", display.output.name.clone()),
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                exclusive_zone: -1,
                keyboard: if index == self.keyboard {
                    KeyboardInteractivity::Exclusive
                } else {
                    KeyboardInteractivity::None
                },
                output: Some(display.output.name.clone()),
                namespace: "screenshot".to_owned(),
                ..LayerOptions::default()
            },
            self.display_view(index),
        )
    }

    fn display_view(&self, index: usize) -> View<Message> {
        let display = &self.displays[index];
        let picture = display.frozen.picture(self.pointer);
        let dim = || empty().background([0.0, 0.0, 0.0, DIM]);
        let mut shown = vec![image(picture), dim()];
        let chosen = self
            .chosen
            .as_ref()
            .filter(|chosen| chosen.display == index);
        let hovered = self
            .hovered
            .filter(|(at, _)| *at == index && self.chosen.is_none())
            .map(|(_, area)| area);
        let place = display.whole().rect().map(narrow);
        if let Some(alone) = chosen.and_then(|chosen| chosen.alone.as_ref()) {
            let [x, y, width, height] = alone.place.rect().map(narrow);
            shown.push(placed(image(&alone.picture).min_size(width, height), x, y));
            shown.push(self.marks_over(
                &alone.picture,
                alone.place.rect().map(narrow),
                alone.place,
            ));
        } else if let Some(area) = chosen.map(|chosen| chosen.area).or(hovered) {
            let scale = display.scale();
            #[expect(clippy::cast_possible_truncation, reason = "places on a picture")]
            let part = area.rect().map(|side| (side * scale) as f32);
            let [x, y, width, height] = area.rect().map(narrow);
            shown.push(placed(
                image_part(picture, (part[0], part[1], part[2], part[3]), 0)
                    .min_size(width, height)
                    .radius(narrow(area.radius)),
                x,
                y,
            ));
            if chosen.is_some() {
                shown.push(self.marks_over(picture, place, area));
            }
            shown.push(placed(
                empty()
                    .min_size(width, height)
                    .radius(narrow(area.radius))
                    .border(2.0, WHITE),
                x,
                y,
            ));
            if chosen.is_some() && self.mode == Mode::Selection {
                shown.extend(handles(&area));
                shown.push(size_label(&area, scale));
            }
        }
        if let Some(writing) = self
            .writing
            .as_ref()
            .filter(|writing| writing.display == index)
        {
            shown.push(writing_at(writing));
        }
        overlay(shown)
            .cursor(self.cursors[index])
            .on_touch(move |touch| Some(Message::Touched(index, touch)))
            .on_pointer(move |at| Message::Pointed(index, at))
            .on_key(|keystroke| Some(Message::Key(keystroke.clone())))
            .focusable(true)
            .autofocus()
            .no_focus_ring()
    }

    fn marks_over(&self, picture: &Image, place: [f32; 4], area: Area) -> View<Message> {
        let beneath = Beneath { picture, place };
        let origin = (narrow(area.x), narrow(area.y));
        let [x, y, width, height] = area.rect().map(narrow);
        placed(
            overlay(
                self.marks
                    .iter()
                    .chain(self.drawing.iter())
                    .map(|mark| mark.view(Some(&beneath), origin, (width, height))),
            )
            .min_size(width, height)
            .clip(),
            x,
            y,
        )
    }
}

fn writing_at(writing: &Writing) -> View<Message> {
    let (x, y) = (narrow(writing.at.0), narrow(writing.at.1));
    placed(
        empty()
            .min_size(1.0, 1.0)
            .popover(Side::Bottom, bars::text_field(&writing.text))
            .on_popover_dismissed(Message::StopWriting),
        x,
        y,
    )
}

fn windows_on(screenshots: &Screenshots, output: &Output) -> Vec<OnDisplay> {
    let mut windows: Vec<_> = screenshots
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
            let left = frame.x.max(output.x);
            let top = frame.y.max(output.y);
            let right = (frame.x + frame.width).min(output.x + output.width);
            let bottom = (frame.y + frame.height).min(output.y + output.height);
            (right > left && bottom > top).then(|| OnDisplay {
                area: Area {
                    radius: f64::from(corners),
                    ..Area::new(
                        f64::from(left - output.x),
                        f64::from(top - output.y),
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

fn placed_alone(
    (picture_width, picture_height): (u32, u32),
    inside: [i32; 4],
    (x, y, width, _): (i32, i32, i32, i32),
    origin: (i32, i32),
) -> Area {
    let scale = f64::from(inside[2]) / f64::from(width.max(1));
    let scale = if scale > 0.0 { scale } else { 1.0 };
    Area::new(
        f64::from(x - origin.0) - f64::from(inside[0]) / scale,
        f64::from(y - origin.1) - f64::from(inside[1]) / scale,
        f64::from(picture_width) / scale,
        f64::from(picture_height) / scale,
    )
}

fn handle_points(area: &Area) -> [((i8, i8), (f64, f64)); 8] {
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
    handle_points(area)
        .into_iter()
        .find(|(_, (handle_x, handle_y))| (x - handle_x).hypot(y - handle_y) <= HANDLE_REACH)
        .map(|(handle, _)| handle)
}

fn handles(area: &Area) -> impl Iterator<Item = View<Message>> {
    handle_points(area).into_iter().map(|(_, (x, y))| {
        placed(
            empty()
                .min_size(HANDLE_RADIUS * 2.0, HANDLE_RADIUS * 2.0)
                .radius(HANDLE_RADIUS)
                .background(WHITE)
                .border(1.0, [0.0, 0.0, 0.0, 0.35]),
            narrow(x) - HANDLE_RADIUS,
            narrow(y) - HANDLE_RADIUS,
        )
    })
}

fn size_label(area: &Area, scale: f64) -> View<Message> {
    const HEIGHT: f32 = 24.0;
    let text = format!(
        "{} × {}",
        (area.width * scale).round(),
        (area.height * scale).round()
    );
    let above = narrow(area.y) - HEIGHT - 6.0;
    let (left, top) = if above >= 0.0 {
        (narrow(area.x), above)
    } else {
        (narrow(area.x) + 6.0, narrow(area.y) + 6.0)
    };
    placed(
        overlay![label(text).color(WHITE).margin(Insets {
            top: 3.0,
            right: 6.0,
            bottom: 3.0,
            left: 6.0,
        })]
        .min_size(0.0, HEIGHT)
        .radius(6.0)
        .background([0.0, 0.0, 0.0, 0.7])
        .align(Align::Start, Align::Start),
        left,
        top,
    )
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

#[expect(clippy::cast_possible_truncation, reason = "places on a display")]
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

#[expect(clippy::cast_possible_truncation, reason = "places on a display")]
fn point_of(at: (f64, f64)) -> (f32, f32) {
    (at.0 as f32, at.1 as f32)
}
