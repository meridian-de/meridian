use std::process::ExitCode;

use meridian_toolkit::prelude::*;

#[derive(Clone)]
enum Message {
    Increment,
    Decrement,
    Reset,
}

#[derive(Default)]
struct Counter {
    count: i32,
}

impl App for Counter {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Increment => self.count += 1,
            Message::Decrement => self.count -= 1,
            Message::Reset => self.count = 0,
        }
    }

    fn body(&self, _: &Context) -> Body<Message> {
        let controls = row![
            button("Decrease").on_press(Message::Decrement),
            button("Increase").suggested().on_press(Message::Increment),
        ]
        .spacing(12)
        .align(Align::Center, Align::Center);

        let content = col![
            label(self.count.to_string())
                .font(Font::TITLE)
                .align(Align::Center, Align::Center),
            controls,
            button("Reset")
                .flat()
                .enabled(self.count != 0)
                .on_press(Message::Reset)
                .align(Align::Center, Align::Center),
        ]
        .spacing(18)
        .align(Align::Center, Align::Center);

        Body::page(Page::new(content))
            .shortcut_in("Counter", "Increase", "<Control>plus", Message::Increment)
            .shortcut_in("Counter", "Decrease", "<Control>minus", Message::Decrement)
            .shortcut_in("Counter", "Reset", "<Control>r", Message::Reset)
    }
}

fn main() -> ExitCode {
    Program::new("com.example.Counter")
        .name("Counter")
        .size(360, 300)
        .run(|_| Counter::default())
}
