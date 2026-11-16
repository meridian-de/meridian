//! What the lock screen and the login screen show alike on each monitor:
//! the time and the date at the top; at the bottom the person, the password
//! with the keyboard layout beside it and the line under it, or the PIN
//! with a number pad under it on a touchscreen; and in the corner the
//! battery, the desktop to start where there is a choice, the on-screen
//! keys and the power. All of it rises above the on-screen keys while they
//! are docked on its monitor. Lock surfaces have nothing a
//! popover could be put on, so the menus open on the screen itself, each
//! on the monitor it was opened on. Two taps of a finger on nothing turn
//! the displays off until the next input.

mod battery;
pub mod look;

use std::{collections::HashMap, path::PathBuf, rc::Rc};

use gio::prelude::*;
use meridian_config::{
    Group, Store,
    groups::{self, HourFormat},
};
use meridian_control::{Follower, Keys, Layouts};
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Display, Font, Insets, Keysym, Output, Secret, Sender, Spring, Timer, View, Weight,
    Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion,
    avatar, battery,
    canvas::{DropShadow, Point},
    column, empty, grid, icon, label, overlay, paint, password_entry, radio, row, spinner, stack,
};

pub use crate::battery::Level;
use crate::{
    battery::Battery,
    look::{BACKDROP, DIM, WHITE, menu, menu_row, white},
};

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";
const TOP_MARGIN: f32 = 72.0;
const BOTTOM_MARGIN: f32 = 56.0;
const SPACING: f32 = 6.0;
const AVATAR: f32 = 108.0;
const ENTRY: [f32; 2] = [308.0, 40.0];
const ENTRY_SIDE: f32 = 14.0;
const LAYOUT: f32 = 40.0;
const LAYOUT_GAP: f32 = 8.0;
/// The line under the password, always as tall, so that the prompt does
/// not jump when something shows on it.
const LINE: f32 = 32.0;
const MENU_GAP: f32 = 8.0;
/// How far the corner keeps from the monitor's edges.
const CORNER_MARGIN: f32 = 24.0;
const ROUND: f32 = 34.0;
const DIGIT: f32 = 64.0;
const DIGIT_GAP: f32 = 12.0;
const DIGIT_FONT: Font = Font::BODY.weight(Weight::LIGHT).size(26.0);
const PIN_DOT: f32 = 10.0;
const SWITCH: f32 = 32.0;
const ICON: f32 = 16.0;
const CLOCK_FONT: Font = Font::BODY.weight(Weight::LIGHT).pixel_size(96.0).tabular();
const DATE_FONT: Font = Font::BODY.weight(Weight::MEDIUM).pixel_size(20.0);
const NAME_FONT: Font = Font::HEADING.size(15.0);
const LAYOUT_FONT: Font = Font::BODY.weight(Weight::SEMI_BOLD);
const BATTERY_FONT: Font = Font::BODY.tabular();
const PEEK: f32 = 0.7;
const CAPS_LOCK: f32 = 0.3;

/// What the power button offers. The login screen offers it all, logind
/// asking for a password where it must. The lock offers only Suspend, and
/// never lets logind ask, since nothing could show above the lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    All,
    Suspend,
}

/// One of the power button's actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    Suspend,
    Restart,
    PowerOff,
}

impl Leave {
    fn method(self) -> &'static str {
        match self {
            Self::Suspend => "Suspend",
            Self::Restart => "Reboot",
            Self::PowerOff => "PowerOff",
        }
    }

    fn label(self) -> String {
        match self {
            Self::Suspend => gettext("Suspend"),
            Self::Restart => gettext("Restart"),
            Self::PowerOff => gettext("Power Off"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Layouts,
    Desktops,
    Power,
}

#[derive(Hash)]
enum Part {
    Backdrop,
    Picture,
    Content,
    Layouts,
    Corner,
    Curtain,
    Menu,
}

/// What the line under the password says: the hint, a spinner while what
/// was typed is checked, or what went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Hint,
    Busy,
    Status(String),
}

/// What the face and what it follows tell it. Those the face does not take
/// itself, it hands back to the program.
#[derive(Clone)]
pub enum Said {
    Tick,
    Typed(Secret),
    /// Enter in the password, or the PIN's last digit.
    Submitted,
    /// A digit pressed on the number pad.
    Digit(char),
    /// The number pad's key that takes the last digit back.
    Erase,
    /// The link from the PIN to the password, or back.
    SwitchEntry,
    Touchscreen(bool),
    Reveal,
    /// A menu's button pressed on the output of that name.
    Toggle {
        output: String,
        menu: Menu,
    },
    Layout(usize),
    Desktop(usize),
    Leave(Leave),
    /// logind would not, for this.
    Refused(String),
    /// The on-screen keys' button.
    Keys,
    /// The name pressed.
    Person,
    /// Two taps of a finger on nothing.
    DoubleTapped,
    Escape {
        output: String,
        pressed: bool,
    },
    CapsLock(bool),
    Layouts(Layouts),
    OnScreenKeys(Keys),
    Battery(Option<Level>),
    /// How tall the top and the prompt are laid out on the output of that
    /// name.
    Sized {
        output: String,
        top: bool,
        height: f32,
    },
}

/// What a program puts on the face besides what is always on it.
pub struct Parts<M> {
    /// Over the backdrop, under everything else.
    pub backdrop: Option<View<M>>,
    /// Under the date.
    pub cards: Vec<View<M>>,
    /// Who else can log in, shown in place of the prompt while
    /// `showing_people`.
    pub people: Option<View<M>>,
    pub showing_people: bool,
    /// Black over it all, drawn while true and fading as it changes.
    pub curtain: Option<bool>,
}

impl<M> Default for Parts<M> {
    fn default() -> Self {
        Self {
            backdrop: None,
            cards: Vec::new(),
            people: None,
            showing_people: false,
            curtain: None,
        }
    }
}

/// The face's state, one for every monitor: they share the password, so
/// whichever has the keyboard takes the typing. It follows the clock, the
/// keyboard's layouts, the on-screen keys and the battery while it is kept.
pub struct Face {
    power: Power,
    tell: Rc<dyn Fn(Said)>,
    time: (String, String),
    pub name: String,
    pub picture: Option<PathBuf>,
    /// The name picks someone else.
    pub pickable: bool,
    pub password: Secret,
    pub placeholder: String,
    /// What is typed shows as dots, which a peek reveals.
    pub secret: bool,
    revealed: bool,
    refusals: u32,
    pub line: Line,
    pub hint: String,
    caps_lock: bool,
    /// The password takes nothing for now.
    pub waiting: bool,
    /// How many digits the PIN has, while it is asked for in place of the
    /// password.
    pub pin: Option<usize>,
    /// A PIN may be asked for: a link under the line switches.
    pub pin_offered: bool,
    touchscreen: bool,
    menu: Option<(String, Menu)>,
    layouts: Layouts,
    keys: Keys,
    battery: Option<Level>,
    heights: HashMap<String, [f32; 2]>,
    /// The desktops to start, and the one picked.
    pub desktops: Vec<String>,
    pub desktop: usize,
    _clock: Timer,
    _clock_format: FollowedPanel,
    _keyboard: Option<Follower>,
    _battery: Battery,
}

impl Face {
    /// A face with `power` in its corner, telling the component what it
    /// follows through `sender` as `wrap` makes messages of it. The
    /// component tells it Caps Lock as `display` does, and hands it all it
    /// is told this way.
    pub fn new<M: Clone + 'static>(
        power: Power,
        display: &Display,
        sender: &Sender<M>,
        wrap: fn(Said) -> M,
    ) -> Self {
        let told = sender.clone();
        let tell: Rc<dyn Fn(Said)> = Rc::new(move |said| told.send(wrap(said)));
        let clock = Rc::clone(&tell);
        let clock_format = FollowedPanel(
            Store::desktop().follow(&[groups::Panel::NAME], move |_| clock(Said::Tick)),
        );
        let keyboard = Rc::clone(&tell);
        let battery = Rc::clone(&tell);
        let touch = Rc::clone(&tell);
        display.on_touchscreen(move |there| touch(Said::Touchscreen(there)));
        Self {
            power,
            time: time_and_date().unwrap_or_default(),
            name: String::new(),
            picture: None,
            pickable: false,
            password: Secret::default(),
            placeholder: gettext("Password"),
            secret: true,
            revealed: false,
            refusals: 0,
            line: Line::Hint,
            hint: String::new(),
            caps_lock: display.caps_lock(),
            waiting: false,
            pin: None,
            pin_offered: false,
            touchscreen: display.touchscreen(),
            menu: None,
            layouts: Layouts::default(),
            keys: Keys::default(),
            battery: None,
            heights: HashMap::new(),
            desktops: Vec::new(),
            desktop: 0,
            _clock: sender.each_minute(wrap(Said::Tick)),
            _clock_format: clock_format,
            _keyboard: meridian_control::follow(
                &["keyboard-layout", "on-screen-keyboard"],
                move |told| {
                    if told["event"] == "keyboard-layout" {
                        keyboard(Said::Layouts(Layouts::told(told)));
                    } else if told["event"] == "on-screen-keyboard" {
                        keyboard(Said::OnScreenKeys(Keys::told(told)));
                    }
                },
            ),
            _battery: Battery::follow(move |level| battery(Said::Battery(level))),
            tell,
        }
    }

    /// Takes what the face said or was told; hands back what is for the
    /// program: the password submitted, or the PIN once all its digits are
    /// in, the name pressed, the switch between them, Escape with no menu
    /// to close.
    pub fn update(&mut self, said: Said) -> Option<Said> {
        match said {
            Said::Tick => {
                if let Some(now) = time_and_date() {
                    self.time = now;
                }
            }
            Said::Typed(text) => self.password = text,
            Said::Digit(digit) => {
                let length = self.pin?;
                let typed = self.password.as_str();
                if self.waiting || typed.len() >= length {
                    return None;
                }
                // As long as the PIN from the start, so that no copy of it
                // is left behind growing.
                let mut digits = String::with_capacity(length);
                digits.push_str(typed);
                digits.push(digit);
                self.password = Secret::from(digits);
                return (self.password.as_str().len() == length).then_some(Said::Submitted);
            }
            Said::Erase => {
                let typed = self.password.as_str();
                let kept = typed.char_indices().last().map_or(0, |(at, _)| at);
                self.password = Secret::from(&typed[..kept]);
            }
            Said::Touchscreen(there) => self.touchscreen = there,
            Said::Reveal => self.revealed = !self.revealed,
            Said::Toggle { output, menu } => {
                let open = self.menu.as_ref() == Some(&(output.clone(), menu));
                self.menu = (!open).then_some((output, menu));
            }
            Said::Layout(index) => {
                self.menu = None;
                meridian_control::switch_layout(index + 1);
            }
            Said::Desktop(index) => {
                self.menu = None;
                self.desktop = index;
            }
            Said::Leave(leave) => {
                self.menu = None;
                ask_logind(leave, self.power, Rc::clone(&self.tell));
            }
            Said::Refused(text) => self.line = Line::Status(text),
            Said::Keys => meridian_control::tell("on-screen-keyboard toggle"),
            Said::DoubleTapped => meridian_control::tell("output power off"),
            Said::Escape { output, pressed } => {
                if pressed && self.menu.as_ref().is_some_and(|(on, _)| *on == output) {
                    self.menu = None;
                } else {
                    return Some(Said::Escape { output, pressed });
                }
            }
            Said::CapsLock(on) => self.caps_lock = on,
            Said::Layouts(layouts) => self.layouts = layouts,
            Said::OnScreenKeys(keys) => self.keys = keys,
            Said::Battery(level) => self.battery = level,
            Said::Sized {
                output,
                top,
                height,
            } => self.heights.entry(output).or_default()[usize::from(!top)] = height,
            Said::Submitted | Said::Person | Said::SwitchEntry => return Some(said),
        }
        None
    }

    /// Asks for the PIN of `length` digits in place of the password, or the
    /// password again; what was typed is let go either way.
    pub fn ask_pin(&mut self, length: Option<usize>) {
        self.pin = length;
        self.password = Secret::default();
        self.revealed = false;
    }

    /// Shakes the password: what it held was refused.
    pub fn refuse(&mut self) {
        self.refusals = self.refusals.wrapping_add(1);
    }

    pub fn close_menu(&mut self) {
        self.menu = None;
    }

    /// The face on `output`, in `style`, with `parts` on it; what it says
    /// going to the component as `wrap` makes messages of it.
    pub fn view<M: Clone + 'static>(
        &self,
        output: &Output,
        wrap: fn(Said) -> M,
        parts: Parts<M>,
    ) -> View<M> {
        let lift = if self.keys.output.as_deref() == Some(output.name.as_str()) {
            self.keys.height.max(0) as f32
        } else {
            0.0
        };
        let open = self
            .menu
            .as_ref()
            .filter(|(on, _)| *on == output.name)
            .map(|(_, menu)| *menu);
        let prompt = self.prompt(output, open, wrap);
        let bottom = match parts.people {
            Some(people) => stack(parts.showing_people, [prompt.key(false), people.key(true)])
                .crossfade(Spring::QUICK)
                .into(),
            None => prompt,
        };
        let mut layers = vec![
            empty()
                .background(BACKDROP)
                .on_double_tap(wrap(Said::DoubleTapped))
                .key(Part::Backdrop),
        ];
        layers.extend(parts.backdrop.map(|backdrop| backdrop.key(Part::Picture)));
        // The prompt keeps to the foot, and the top fades away where there
        // is not room for both: above the on-screen keys, or over a number
        // pad.
        let room = output.height as f32 - TOP_MARGIN - BOTTOM_MARGIN - lift;
        let crowded = self
            .heights
            .get(&output.name)
            .is_some_and(|[top, prompt]| top + prompt > room);
        let sized = |top: bool| {
            let output = output.name.clone();
            move |_, height| {
                wrap(Said::Sized {
                    output: output.clone(),
                    top,
                    height,
                })
            }
        };
        layers.push(
            overlay![
                self.top(parts.cards)
                    .on_sized(sized(true))
                    .opacity(if crowded { 0.0 } else { 1.0 })
                    .animate(Spring::SMOOTH)
                    .enabled(!crowded)
                    .align(Align::Center, Align::Start),
                bottom
                    .on_sized(sized(false))
                    .align(Align::Center, Align::End),
            ]
            .margin(Insets {
                top: TOP_MARGIN,
                bottom: BOTTOM_MARGIN + lift,
                ..Insets::default()
            })
            .key(Part::Content),
        );
        if open == Some(Menu::Layouts) {
            layers.push(self.layouts_menu(wrap, lift).key(Part::Layouts));
        }
        if let Some(menu) = self.corner_menu(open, wrap, lift) {
            layers.push(menu.key(Part::Menu));
        }
        layers.push(self.corner(output, open, wrap, lift).key(Part::Corner));
        if let Some(drawn) = parts.curtain {
            layers.push(
                empty()
                    .background([0.0, 0.0, 0.0, 1.0])
                    .opacity(if drawn { 1.0 } else { 0.0 })
                    .animate(Spring::SMOOTH)
                    .key(Part::Curtain),
            );
        }
        let output = output.name.clone();
        overlay(layers).foreground(WHITE).on_key(move |struck| {
            (struck.keysym == Keysym::Escape && !struck.repeat).then(|| {
                wrap(Said::Escape {
                    output: output.clone(),
                    pressed: struck.pressed,
                })
            })
        })
    }

    fn top<M>(&self, cards: Vec<View<M>>) -> View<M> {
        let shadowed = |text: &str, font: Font, y: f32, blur: f32, alpha: f32| {
            label(text)
                .font(font)
                .align(Align::Center, Align::Start)
                .drop_shadow(DropShadow {
                    offset: Point { x: 0.0, y },
                    blur,
                    color: [0.0, 0.0, 0.0, alpha],
                })
        };
        let (time, date) = &self.time;
        column![
            shadowed(time, CLOCK_FONT, 2.0, 12.0, 0.25),
            shadowed(date, DATE_FONT, 1.0, 6.0, 0.3),
            ..cards,
        ]
        .spacing(SPACING)
        .into()
    }

    fn prompt<M: Clone + 'static>(
        &self,
        output: &Output,
        open: Option<Menu>,
        wrap: fn(Said) -> M,
    ) -> View<M> {
        let name = overlay![
            label(&self.name)
                .font(NAME_FONT)
                .align(Align::Center, Align::Center)
                .margin(Insets {
                    top: 5.0,
                    right: 10.0,
                    bottom: 5.0,
                    left: 10.0,
                })
        ]
        .min_size(0.0, ROUND)
        .radius(6.0)
        .align(Align::Center, Align::Start)
        .margin(Insets {
            bottom: 4.0,
            ..Insets::default()
        });
        let name = if self.pickable {
            name.flat_control()
                .on_press(wrap(Said::Person))
                .focusable(false)
        } else {
            name
        };
        let password = match self.pin {
            Some(length) => self.pin_field(length, wrap),
            None => self.password_field(wrap),
        };
        let typing = if self.layouts.names.len() > 1 && self.pin.is_none() {
            let shown = self.layouts.active.saturating_sub(1);
            let short = self.layouts.short.get(shown).map_or("", String::as_str);
            let checked = white(0.18);
            let button = overlay![
                label(short)
                    .font(LAYOUT_FONT)
                    .align(Align::Center, Align::Center)
            ]
            .min_size(LAYOUT, LAYOUT)
            .radius(LAYOUT / 2.0)
            .background(if open == Some(Menu::Layouts) {
                checked
            } else {
                white(0.1)
            })
            .hover_background(checked)
            .pressed_background(checked)
            .on_press(wrap(Said::Toggle {
                output: output.name.clone(),
                menu: Menu::Layouts,
            }))
            .focusable(false)
            .align(Align::Start, Align::Center)
            .margin(Insets {
                left: LAYOUT_GAP,
                ..Insets::default()
            });
            // As wide on the other side, so that the password stays in the
            // middle.
            row![empty().min_size(LAYOUT + LAYOUT_GAP, 0.0), password, button].into()
        } else {
            password
        };
        let line = self.hint_line();
        let pad = (self.pin.is_some() && self.touchscreen).then(|| self.number_pad(wrap));
        column![
            avatar(AVATAR, &self.name).picture(self.picture.as_deref()),
            name,
            typing.align(Align::Center, Align::Start),
            line,
            ..pad,
            ..self.switch_entry(wrap),
        ]
        .spacing(SPACING)
        .into()
    }

    fn hint_line<M: 'static>(&self) -> View<M> {
        let hint = if self.caps_lock && self.pin.is_none() {
            gettext("Caps Lock is on")
        } else {
            self.hint.clone()
        };
        let (shown, status) = match &self.line {
            Line::Hint => (0, ""),
            Line::Busy => (1, ""),
            Line::Status(status) => (2, status.as_str()),
        };
        stack(
            shown,
            [
                label(hint)
                    .wrap()
                    .opacity(DIM)
                    .align(Align::Center, Align::Center)
                    .key(0)
                    .into(),
                spinner().key(1),
                label(status)
                    .wrap()
                    .color(paint::ERROR_TEXT)
                    .align(Align::Center, Align::Center)
                    .key(2)
                    .into(),
            ],
        )
        .min_size(0.0, LINE)
        .margin(Insets {
            top: SPACING,
            ..Insets::default()
        })
        .into()
    }

    fn switch_entry<M: Clone + 'static>(&self, wrap: fn(Said) -> M) -> Option<View<M>> {
        if !self.pin_offered {
            return None;
        }
        let text = if self.pin.is_some() {
            gettext("Use Password")
        } else {
            gettext("Use PIN")
        };
        Some(
            overlay![
                label(text)
                    .opacity(DIM)
                    .align(Align::Center, Align::Center)
                    .margin(Insets {
                        right: 12.0,
                        left: 12.0,
                        ..Insets::default()
                    })
            ]
            .min_size(0.0, SWITCH)
            .radius(SWITCH / 2.0)
            .flat_control()
            .on_press(wrap(Said::SwitchEntry))
            .focusable(false)
            .align(Align::Center, Align::Start),
        )
    }

    fn number_pad<M: Clone + 'static>(&self, wrap: fn(Said) -> M) -> View<M> {
        let key = |view: View<M>, pressed: Said, name: String| {
            overlay![view.align(Align::Center, Align::Center)]
                .min_size(DIGIT, DIGIT)
                .radius(DIGIT / 2.0)
                .background(white(0.1))
                .hover_background(white(0.18))
                .pressed_background(white(0.26))
                .accessible_name(name)
                .on_press(wrap(pressed))
                .focusable(false)
                .enabled(!self.waiting)
        };
        let mut keys: Vec<View<M>> = ('1'..='9')
            .chain(['0'])
            .enumerate()
            .map(|(place, digit)| {
                let (column, row) = if digit == '0' {
                    (1, 3)
                } else {
                    (place % 3, place / 3)
                };
                key(
                    label(digit.to_string()).font(DIGIT_FONT).into(),
                    Said::Digit(digit),
                    digit.to_string(),
                )
                .cell(column, row, 1, 1)
            })
            .collect();
        keys.push(
            key(
                icon("edit-clear-symbolic", ICON * 1.5).into(),
                Said::Erase,
                gettext("Delete"),
            )
            .cell(2, 3, 1, 1),
        );
        grid(keys)
            .grid_spacing(DIGIT_GAP, DIGIT_GAP)
            .align(Align::Center, Align::Start)
            .margin(Insets {
                top: SPACING,
                bottom: SPACING,
                ..Insets::default()
            })
            .into()
    }

    /// A dot for each of the PIN's digits in the password's pill, those
    /// typed lit. It takes the digits and Backspace from the keyboard
    /// directly instead of using a text field, so no input method or
    /// on-screen keys come up for it.
    fn pin_field<M: Clone + 'static>(&self, length: usize, wrap: fn(Said) -> M) -> View<M> {
        let typed = self.password.as_str().len();
        let dots = (0..length).map(|place| {
            empty()
                .min_size(PIN_DOT, PIN_DOT)
                .radius(PIN_DOT / 2.0)
                .background(if place < typed { WHITE } else { white(0.3) })
        });
        self.pill(
            row(dots)
                .spacing(PIN_DOT)
                .align(Align::Center, Align::Center)
                .into(),
        )
        .accessible_name(gettext("PIN"))
        .autofocus()
        .on_key(move |struck| {
            if !struck.pressed {
                return None;
            }
            if struck.keysym == Keysym::BackSpace {
                return Some(wrap(Said::Erase));
            }
            let mut chars = struck.text.chars();
            match (chars.next(), chars.next()) {
                (Some(digit), None) if digit.is_ascii_digit() => Some(wrap(Said::Digit(digit))),
                _ => None,
            }
        })
    }

    fn password_field<M: Clone + 'static>(&self, wrap: fn(Said) -> M) -> View<M> {
        let revealed = self.revealed || !self.secret;
        let mut inside: Vec<View<_>> = vec![
            password_entry(&self.password)
                .placeholder(&self.placeholder)
                .show_password(revealed)
                .on_password_input(move |text| wrap(Said::Typed(text)))
                .on_submit(wrap(Said::Submitted))
                .autofocus()
                .expand_width()
                .align(Align::Fill, Align::Center)
                .into(),
        ];
        if self.secret && self.caps_lock && !self.waiting && self.pin.is_none() {
            inside.push(
                icon("caps-lock-symbolic", ICON)
                    .opacity(CAPS_LOCK)
                    .align(Align::Center, Align::Center)
                    .into(),
            );
        }
        if self.secret && self.pin.is_none() {
            let peek = if revealed {
                "view-conceal-symbolic"
            } else {
                "view-reveal-symbolic"
            };
            inside.push(
                icon(peek, ICON)
                    .opacity(PEEK)
                    .accessible_name(gettext("Show Text"))
                    .toggled(revealed)
                    .on_press(wrap(Said::Reveal))
                    .focusable(false)
                    .align(Align::Center, Align::Center)
                    .into(),
            );
        }
        self.pill(
            row(inside)
                .spacing(SPACING)
                .margin(Insets {
                    right: ENTRY_SIDE,
                    left: ENTRY_SIDE,
                    ..Insets::default()
                })
                .into(),
        )
    }

    fn pill<M: Clone + 'static>(&self, inside: View<M>) -> View<M> {
        let radius = ENTRY[1] / 2.0;
        overlay![look::highlight(radius, 0.2), inside]
            .min_size(ENTRY[0], ENTRY[1])
            .radius(radius)
            .background(white(0.14))
            .focus_background(white(0.2))
            .focus_within()
            .box_shadow(look::shadow(4.0, 16.0, 0.18))
            .refused(self.refusals)
            .enabled(!self.waiting)
    }

    fn layouts_menu<M: Clone + 'static>(&self, wrap: fn(Said) -> M, lift: f32) -> View<M> {
        let shown = self.layouts.active.saturating_sub(1);
        let rows = self.layouts.names.iter().enumerate().map(|(index, name)| {
            menu_row(
                row![
                    radio(index == shown),
                    label(name).align(Align::Start, Align::Center),
                ]
                .spacing(4.0)
                .into(),
            )
            .flat_control()
            .on_press(wrap(Said::Layout(index)))
        });
        // Centered on the layout's button, which is beside the password,
        // which is in the middle.
        let middle = ENTRY[0] / 2.0 + LAYOUT_GAP + LAYOUT / 2.0;
        menu(rows.collect())
            .align(Align::Center, Align::End)
            .margin(Insets {
                left: 2.0 * middle,
                bottom: BOTTOM_MARGIN
                    + lift
                    + LINE
                    + 2.0 * SPACING
                    + ENTRY[1]
                    + MENU_GAP
                    + if self.pin_offered {
                        SWITCH + SPACING
                    } else {
                        0.0
                    },
                ..Insets::default()
            })
    }

    fn corner<M: Clone + 'static>(
        &self,
        output: &Output,
        open: Option<Menu>,
        wrap: fn(Said) -> M,
        lift: f32,
    ) -> View<M> {
        let toggle = |menu: Menu| {
            wrap(Said::Toggle {
                output: output.name.clone(),
                menu,
            })
        };
        let checked = |view: View<M>, menu: Menu| {
            if open == Some(menu) {
                view.background(paint::CONTROL)
            } else {
                view
            }
        };
        let mut buttons: Vec<View<_>> = Vec::new();
        if let Some(level) = &self.battery {
            buttons.push(
                row![
                    battery(&level.charge, ICON).align(Align::Center, Align::Center),
                    label(format!("{} %", level.percentage.round()))
                        .font(BATTERY_FONT)
                        .align(Align::Start, Align::Center),
                ]
                .spacing(4.0)
                .align(Align::Start, Align::Center)
                .margin(Insets {
                    right: 4.0,
                    ..Insets::default()
                })
                .into(),
            );
        }
        if self.desktops.len() > 1 {
            let name = self.desktops.get(self.desktop).map_or("", String::as_str);
            let desktop = overlay![
                row![
                    label(name).align(Align::Start, Align::Center),
                    icon("pan-up-symbolic", ICON).align(Align::Center, Align::Center),
                ]
                .spacing(SPACING)
                .margin(Insets {
                    right: 12.0,
                    left: 12.0,
                    ..Insets::default()
                })
            ]
            .min_size(0.0, 32.0)
            .radius(16.0)
            .flat_control()
            .on_press(toggle(Menu::Desktops))
            .focusable(false)
            .align(Align::Start, Align::Center);
            buttons.push(checked(desktop, Menu::Desktops));
        }
        if self.keys.available {
            buttons.push(round("input-keyboard-symbolic").on_press(wrap(Said::Keys)));
        }
        buttons.push(checked(
            round("system-shutdown-symbolic").on_press(toggle(Menu::Power)),
            Menu::Power,
        ));
        row(buttons)
            .spacing(8.0)
            .align(Align::End, Align::End)
            .margin(Insets {
                right: CORNER_MARGIN,
                bottom: CORNER_MARGIN + lift,
                ..Insets::default()
            })
            .into()
    }

    fn corner_menu<M: Clone + 'static>(
        &self,
        open: Option<Menu>,
        wrap: fn(Said) -> M,
        lift: f32,
    ) -> Option<View<M>> {
        let menu = match open {
            Some(Menu::Desktops) => Some(menu(
                self.desktops
                    .iter()
                    .enumerate()
                    .map(|(index, name)| {
                        menu_row(
                            row![
                                radio(index == self.desktop),
                                label(name).align(Align::Start, Align::Center),
                            ]
                            .spacing(4.0)
                            .into(),
                        )
                        .flat_control()
                        .on_press(wrap(Said::Desktop(index)))
                    })
                    .collect(),
            )),
            Some(Menu::Power) => {
                let mut leaving = vec![Leave::Suspend];
                if self.power == Power::All {
                    leaving.extend([Leave::Restart, Leave::PowerOff]);
                }
                Some(menu(
                    leaving
                        .into_iter()
                        .map(|leave| {
                            menu_row(
                                label(leave.label())
                                    .align(Align::Center, Align::Center)
                                    .into(),
                            )
                            .min_size(0.0, 36.0)
                            .flat_control()
                            .on_press(wrap(Said::Leave(leave)))
                        })
                        .collect(),
                ))
            }
            Some(Menu::Layouts) | None => None,
        };
        menu.map(|menu| {
            menu.align(Align::End, Align::End).margin(Insets {
                right: CORNER_MARGIN,
                bottom: CORNER_MARGIN + lift + ROUND + MENU_GAP,
                ..Insets::default()
            })
        })
    }
}

fn round<M>(name: &str) -> View<M> {
    overlay![icon(name, ICON).align(Align::Center, Align::Center)]
        .min_size(ROUND, ROUND)
        .radius(ROUND / 2.0)
        .flat_control()
        .focusable(false)
        .align(Align::Start, Align::Center)
}

fn time_and_date() -> Option<(String, String)> {
    let now = glib::DateTime::now_local().ok()?;
    let twelve_hour =
        Store::desktop().get::<groups::Panel>().clock_format == HourFormat::TwelveHour;
    let time = now
        .format(if twelve_hour { "%-l:%M %p" } else { "%H:%M" })
        .unwrap_or_default();
    let date = now.format("%A, %B %-d").unwrap_or_default();
    Some((time.into(), date.into()))
}

struct FollowedPanel(Option<glib::SourceId>);

impl Drop for FollowedPanel {
    fn drop(&mut self) {
        if let Some(source) = self.0.take() {
            source.remove();
        }
    }
}

pub fn settings_if_installed(schema: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    Some(gio::Settings::new(schema))
}

fn ask_logind(leave: Leave, power: Power, tell: Rc<dyn Fn(Said)>) {
    let method = leave.method();
    glib::spawn_future_local(async move {
        let bus = match gio::bus_get_future(gio::BusType::System).await {
            Ok(bus) => bus,
            Err(error) => {
                tracing::warn!("no system bus to {method} on: {error}");
                return;
            }
        };
        let interactive = power == Power::All;
        if let Err(error) = bus
            .call_future(
                Some(LOGIND),
                LOGIND_PATH,
                LOGIND_MANAGER,
                method,
                Some(&(interactive,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
        {
            tracing::warn!("logind refused to {method}: {error}");
            if !interactive {
                tell(Said::Refused(gettext("Not allowed while locked")));
            }
        }
    });
}
