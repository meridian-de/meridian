use std::process::ExitCode;

use meridian_toolkit::{
    prelude::*,
    style::Tier,
    surface::{
        Anchor, Component, KeyboardInteractivity, Layer, LayerOptions, Surface, WidgetMaterial,
        WindowOptions, layer, window,
    },
};

#[derive(Clone)]
enum Message {
    ToggleDetails,
    CloseDetails,
}

#[derive(Default)]
struct StatusOverlay {
    details_open: bool,
}

// ANCHOR: component
impl Component for StatusOverlay {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::ToggleDetails => self.details_open = !self.details_open,
            Message::CloseDetails => self.details_open = false,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        let strip = row![
            label("Session Status").font(Font::HEADING).expand_width(),
            button(if self.details_open { "Hide" } else { "Details" })
                .flat()
                .on_press(Message::ToggleDetails),
        ]
        .padding(Insets::xy(16, 6))
        .align(Align::Fill, Align::Center)
        .part(Tier::Bar);

        let bar_options = LayerOptions::new()
            .layer(Layer::Top)
            .anchor(Anchor::Top | Anchor::Left | Anchor::Right)
            .size(0, 40)
            .exclusive_zone(40)
            .keyboard(KeyboardInteractivity::None)
            .namespace("status-strip");

        let mut surfaces = vec![layer("status-strip", bar_options, strip)];

        if self.details_open {
            let details = col![
                label("Custom Surface Window").font(Font::TITLE),
                label("Managed directly with surface::window and WindowOptions.").wrap(),
                button("Close").suggested().on_press(Message::CloseDetails),
            ]
            .spacing(12)
            .padding(20);

            let options = WindowOptions::new()
                .title("Status Details")
                .app_id("com.example.StatusOverlay")
                .size(360, 200);

            surfaces.push(window("details", options, details).on_close(Message::CloseDetails));
        }

        surfaces
    }
}
// ANCHOR_END: component

// ANCHOR: main
fn main() -> ExitCode {
    Program::new("com.example.StatusOverlay").run_component(|_, _| StatusOverlay::default())
}
// ANCHOR_END: main
