// ANCHOR: all
// ANCHOR: use
use meridian_toolkit::prelude::*;
use meridian_toolkit::{Align, App, Body, Context, Font, Page, Program, button, column, label};
// ANCHOR_END: use

// ANCHOR: message
#[derive(Clone)]
enum Message {
    Add,
}
// ANCHOR_END: message

// ANCHOR: state
#[derive(Default)]
struct Counter {
    count: u32,
}
// ANCHOR_END: state

impl App for Counter {
    type Message = Message;

    // ANCHOR: update
    fn update(&mut self, message: Message) {
        match message {
            Message::Add => self.count += 1,
        }
    }
    // ANCHOR_END: update

    // ANCHOR: view
    fn body(&self, _: &Context) -> Body<Message> {
        let content = column![
            label(self.count.to_string()).font(Font::TITLE),
            button("Add One").suggested().on_press(Message::Add),
        ]
        .spacing(24.0)
        .align(Align::Center, Align::Center);
        Body::page(Page::new(content))
    }
    // ANCHOR_END: view
}

// ANCHOR: main
fn main() -> std::process::ExitCode {
    Program::new("com.example.Counter")
        .name("Counter")
        .size(360, 320)
        .run(|_| Counter::default())
}
// ANCHOR_END: main
// ANCHOR_END: all
