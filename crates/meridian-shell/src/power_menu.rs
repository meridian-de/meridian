//! The power menu of a phone or a tablet: four large round buttons with
//! their names, Power Off, Restart, Suspend and Log Out, over the screen
//! dimmed. The power button held opens it, and on a Mobile display so does
//! the Control Center's power button. A tap acts at once, opening the menu
//! being the deliberate step; Escape or a tap beside the buttons closes it.

use std::rc::Rc;

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Anchor, App, Component, Context, KeyboardInteractivity, Keysym, Layer, LayerOptions,
    Sender, Spring, Surface, View, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, column,
    label, layer, overlay, row, style::Choices, symbol,
};

use crate::{Shell, session};

/// The app action meridian runs as the power button is held.
pub const ACTION: &str = "power-menu";
/// A button, its symbol, and the room between buttons and under each
/// before its name.
const BUTTON: f32 = 80.0;
const SYMBOL: f32 = 28.0;
const SPACING: f32 = 32.0;
const NAME_GAP: f32 = 10.0;
const NAME_FONT: &str = "Adwaita Sans 11";
const DIMMED: f32 = 0.6;
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

/// Opens the menu while kept.
pub struct PowerMenu {
    _app: App<Menu>,
}

impl PowerMenu {
    pub fn new(shell: &Rc<Shell>, application: &gio::Application) -> Rc<Self> {
        let app = App::new(&shell.display, |sender| Menu {
            shell: Rc::clone(shell),
            sender,
            open: false,
            opened: 0,
        });
        let sender = app.sender();
        let action = gio::SimpleAction::new(ACTION, None);
        action.connect_activate(move |_, _| sender.send(Message::Open));
        application.add_action(&action);
        Rc::new(Self { _app: app })
    }
}

#[derive(Clone)]
enum Message {
    Open,
    Chosen(Choice),
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    PowerOff,
    Restart,
    Suspend,
    LogOut,
}

impl Choice {
    const ALL: [Self; 4] = [Self::PowerOff, Self::Restart, Self::Suspend, Self::LogOut];

    fn icon(self) -> &'static str {
        match self {
            Self::PowerOff => "system-shutdown-symbolic",
            Self::Restart => "system-reboot-symbolic",
            Self::Suspend => "weather-clear-night-symbolic",
            Self::LogOut => "system-log-out-symbolic",
        }
    }

    fn name(self) -> String {
        match self {
            Self::PowerOff => gettext("Power Off"),
            Self::Restart => gettext("Restart"),
            Self::Suspend => gettext("Suspend"),
            Self::LogOut => gettext("Log Out"),
        }
    }

    fn act(self) {
        match self {
            Self::PowerOff => session::call_logind("PowerOff"),
            Self::Restart => session::call_logind("Reboot"),
            Self::Suspend => session::call_logind("Suspend"),
            // Ending meridian ends the session it is.
            Self::LogOut => session::tell_meridian("quit"),
        }
    }
}

struct Menu {
    shell: Rc<Shell>,
    sender: Sender<Message>,
    open: bool,
    opened: u64,
}

impl Menu {
    fn close(&mut self) {
        if std::mem::take(&mut self.open) {
            self.shell.overlays.closed(ACTION);
        }
    }

    fn button(choice: Choice) -> View<Message> {
        let round = overlay![symbol(choice.icon(), SYMBOL).align(Align::Center, Align::Center)]
            .min_size(BUTTON, BUTTON)
            .radius(BUTTON / 2.0)
            .control(true)
            .on_press(Message::Chosen(choice));
        column![
            round.align(Align::Center, Align::Start),
            label(choice.name())
                .font(NAME_FONT)
                .foreground(WHITE)
                .align(Align::Center, Align::Start),
        ]
        .spacing(NAME_GAP)
        .into()
    }
}

impl Component for Menu {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Open if !self.open => {
                let sender = self.sender.clone();
                self.shell
                    .overlays
                    .opening(ACTION, move || sender.send(Message::Close));
                self.open = true;
                self.opened += 1;
            }
            Message::Open => {}
            Message::Chosen(choice) => {
                self.close();
                choice.act();
            }
            Message::Close => self.close(),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        if !self.open {
            return Vec::new();
        }
        let [first, second, third, fourth] = Choice::ALL.map(Self::button);
        let buttons = column![
            row![first, second].spacing(SPACING).homogeneous(),
            row![third, fourth].spacing(SPACING).homogeneous(),
        ]
        .spacing(SPACING)
        .align(Align::Center, Align::Center);
        let dimmed = overlay![buttons]
            .background([0.0, 0.0, 0.0, DIMMED])
            .on_press(Message::Close)
            .on_key(|keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Escape).then_some(Message::Close)
            });
        vec![
            layer(
                ("power-menu", self.opened),
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                    exclusive_zone: -1,
                    keyboard: KeyboardInteractivity::Exclusive,
                    namespace: ACTION.to_owned(),
                    ..LayerOptions::default()
                },
                dimmed,
            )
            .fading_out(Spring::SWIFT),
        ]
    }
}
