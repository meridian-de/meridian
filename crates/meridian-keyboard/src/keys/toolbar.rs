//! Along the top of the plate: the menu of modes, resize, the emoji, the
//! clipboard's history, the row of extra keys, the pin keeping the keys up
//! and the button sending them down, as a finger sliding down it does too;
//! while resized, Reset and Done instead, and after a glide its words.
//! Beside the one-handed keys, buttons back to the whole width and over to
//! the other side.

use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Axis, Drag, DragPhase, Finger, Side as PopoverSide, Sides, Spring, View, column, empty,
    icon, label, overlay, row, stack,
    style::{Style, Tier},
};

use super::{
    Keys, Message, Shown,
    look::{self, TOOL_SPACING, TOOL_WIDTH, tool, worded},
    place::Resize,
};
use crate::kept::{Mode, Side};

/// How tall the toolbar is, and the room under it and at its ends.
pub const TOOLBAR_HEIGHT: f32 = 36.0;
pub const TOOLBAR_BELOW: f32 = 2.0;
const TOOLBAR_ENDS: f32 = 3.0;
/// How many buttons it has, and so how wide it is at least.
const TOOLS: f32 = 7.0;
pub const TOOLBAR_WIDTH: f32 = TOOLS * TOOL_WIDTH + TOOLS * TOOL_SPACING + 2.0 * TOOLBAR_ENDS;
const SWIPE_DOWN: f32 = 60.0;
const MODE_HEIGHT: f32 = 32.0;
const MENU_PADDING: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Bar {
    Tools,
    Resizing,
    Words,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Modes,
    Emoji,
    Clipboard,
    ExtraKeys,
    Pin,
    Hide,
}

impl Keys {
    pub(super) fn use_tool(&mut self, tool: Tool) {
        match tool {
            Tool::Modes => self.modes_open = !self.modes_open,
            Tool::Emoji => self.turn_to(Shown::Emoji),
            Tool::Clipboard => self.turn_to(Shown::Clipboard),
            Tool::ExtraKeys => self.kept.set_extra_keys(!self.kept.extras().keys),
            Tool::Pin => self.kept.set_pinned(!self.kept.pinned()),
            Tool::Hide => meridian_control::tell("on-screen-keyboard off"),
        }
    }

    pub(super) fn toolbar_view(&self, style: &Style) -> View<Message> {
        let mut modes = tool(
            style,
            "input-keyboard-symbolic",
            gettext("Keyboard Mode"),
            Message::Tool(Tool::Modes),
            self.modes_open,
        );
        if self.modes_open {
            modes = modes
                .popover(PopoverSide::Top, self.modes_menu(style))
                .on_popover_dismissed(Message::ModesDismissed);
        }
        // The login screen's keep along the bottom at the size that suits.
        let shaped = (!self.login_screen).then(|| {
            [
                modes,
                tool(
                    style,
                    "zoom-fit-best-symbolic",
                    gettext("Resize"),
                    Message::Resize(Resize::Start),
                    false,
                ),
            ]
        });
        let tools = row(shaped.into_iter().flatten().chain([
            tool(
                style,
                "face-smile-symbolic",
                gettext("Emoji"),
                Message::Tool(Tool::Emoji),
                false,
            ),
            tool(
                style,
                "edit-paste-symbolic",
                gettext("Clipboard History"),
                Message::Tool(Tool::Clipboard),
                false,
            ),
            tool(
                style,
                "utilities-terminal-symbolic",
                gettext("Extra Keys"),
                Message::Tool(Tool::ExtraKeys),
                self.extras.keys,
            ),
            empty().expand(true, false),
            tool(
                style,
                "view-pin-symbolic",
                gettext("Keep Up"),
                Message::Tool(Tool::Pin),
                self.kept.pinned(),
            ),
            tool(
                style,
                "go-down-symbolic",
                gettext("Hide"),
                Message::Tool(Tool::Hide),
                false,
            ),
        ]))
        .spacing(TOOL_SPACING)
        .key(Bar::Tools);
        let resizing = row([
            worded(
                style,
                &gettext("Reset"),
                Message::Resize(Resize::Reset),
                false,
            ),
            empty().expand(true, false),
            worded(style, &gettext("Done"), Message::Resize(Resize::Done), true),
        ])
        .spacing(TOOL_SPACING)
        .key(Bar::Resizing);
        let strip = self
            .strip
            .as_ref()
            .map(|strip| strip.view(style).key(Bar::Words));
        let shown = match &self.strip {
            _ if self.resizing => Bar::Resizing,
            Some(_) => Bar::Words,
            None => Bar::Tools,
        };
        stack(shown, [tools, resizing].into_iter().chain(strip))
            .crossfade(Spring::QUICK)
            .on_drag_along(Axis::Down, Message::ToolbarDragged)
            .least(0.0, TOOLBAR_HEIGHT)
            .margin(Sides {
                top: 0.0,
                right: TOOLBAR_ENDS,
                bottom: TOOLBAR_BELOW,
                left: TOOLBAR_ENDS,
            })
    }

    fn modes_menu(&self, style: &Style) -> View<Message> {
        let mobile = self.output().is_some_and(|display| self.on_mobile(display));
        let offered = Mode::ALL
            .into_iter()
            .filter(|mode| !(mobile && matches!(mode, Mode::Split | Mode::Centred)));
        let items = offered.map(|mode| {
            let (name, text) = match mode {
                Mode::Docked => ("input-keyboard-symbolic", gettext("Docked")),
                Mode::Centred => ("format-justify-center-symbolic", gettext("Centred")),
                Mode::Floating => ("keyboard-floating-symbolic", gettext("Floating")),
                Mode::Split => ("view-dual-symbolic", gettext("Split")),
                Mode::OneHanded => ("sidebar-show-right-symbolic", gettext("One-Handed")),
            };
            let item = overlay([row([icon(name, 16.0), label(text)])
                .spacing(12.0)
                .margin(Sides {
                    top: 0.0,
                    right: 16.0,
                    bottom: 0.0,
                    left: 12.0,
                })
                .align(Align::Start, Align::Center)])
            .least(0.0, MODE_HEIGHT)
            .radius(look::CARD_RADIUS)
            .flat_control(style)
            .on_press(Message::Mode(mode));
            if mode == self.mode {
                item.foreground(style.accent.color)
            } else {
                item
            }
        });
        column([column(items).margin(Sides::all(MENU_PADDING))])
            .part(style, Tier::Menu)
            .radius(look::CARD_RADIUS)
    }

    pub(super) fn side_view(&self, style: &Style) -> View<Message> {
        let swap = match self.one_handed_side {
            Side::Right => "go-previous-symbolic",
            Side::Left => "go-next-symbolic",
        };
        column([
            tool(
                style,
                "view-fullscreen-symbolic",
                gettext("Full Width"),
                Message::Mode(Mode::Docked),
                false,
            ),
            tool(
                style,
                swap,
                gettext("Other Side"),
                Message::SwapSides,
                false,
            ),
        ])
        .spacing(12.0)
        .align(Align::Center, Align::Center)
        .expand(true, true)
    }
}

pub(super) fn dragged(drag: Drag) {
    if drag.finger != Finger::Pointer
        && drag.phase == DragPhase::Ended
        && drag.dy > SWIPE_DOWN
        && drag.dy > 2.0 * drag.dx.abs()
    {
        meridian_control::tell("on-screen-keyboard off");
    }
}
