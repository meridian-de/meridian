// ANCHOR: all
// ANCHOR: use
use meridian_toolkit::prelude::*;
use meridian_toolkit::{
    About, Align, AppWindow, AppWindowMessage, Body, Component, Context, Display, Font, Page,
    Program, Sender, Surface, WindowOptions, button, column, label,
};
// ANCHOR_END: use

const ID: &str = "com.example.Counter";

// ANCHOR: message
#[derive(Clone)]
enum Message {
    Add,
    Window(AppWindowMessage),
    Close,
}
// ANCHOR_END: message

// ANCHOR: state
struct Counter {
    count: u32,
    window: AppWindow,
    closed: bool,
}

impl Counter {
    fn new(sender: &Sender<Message>, display: &Display) -> Self {
        let about = About {
            name: "Counter".to_owned(),
            ..About::default()
        };
        Self {
            count: 0,
            window: AppWindow::new(display, about, sender, Message::Window),
            closed: false,
        }
    }
}
// ANCHOR_END: state

impl Component for Counter {
    type Message = Message;

    // ANCHOR: update
    fn update(&mut self, message: Message) {
        match message {
            Message::Add => self.count += 1,
            Message::Window(message) => self.window.update(message),
            Message::Close => self.closed = true,
        }
    }
    // ANCHOR_END: update

    // ANCHOR: view
    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        if self.closed {
            return Vec::new();
        }
        let content = column![
            label(self.count.to_string()).font(Font::TITLE),
            button("Add One").suggested().on_press(Message::Add),
        ]
        .spacing(24.0)
        .align(Align::Center, Align::Center);
        let options = WindowOptions {
            title: "Counter".to_owned(),
            app_id: ID.to_owned(),
            size: (360, 320),
            ..WindowOptions::default()
        };
        let body = Body::page(Page::new(content));
        vec![
            self.window
                .window("counter", options, body, Message::Window, Message::Close),
        ]
    }
    // ANCHOR_END: view
}

// ANCHOR: main
fn main() -> std::process::ExitCode {
    Program::new(ID).run(|sender, display| Counter::new(&sender, display))
}
// ANCHOR_END: main
// ANCHOR_END: all
