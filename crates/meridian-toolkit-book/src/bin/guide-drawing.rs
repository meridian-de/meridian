use std::process::ExitCode;

use meridian_toolkit::{canvas, paint, prelude::*};

#[derive(Clone)]
enum Message {
    ToggleHighlight,
    PushTestFrame,
}

struct DrawingApp {
    highlighted: bool,
    frame_index: u8,
    sink: FrameSink,
    pusher: FramePusher,
}

impl DrawingApp {
    // ANCHOR: frame_sink
    fn new(sender: &Sender<Message>) -> Self {
        let sink = sender.frame_sink();
        let pusher = sink.pusher();
        let app = Self {
            highlighted: false,
            frame_index: 0,
            sink,
            pusher,
        };
        app.push_gradient(0);
        app
    }

    fn push_gradient(&self, shift: u8) {
        let (width, height) = (160_u32, 90_u32);
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let blue = ((x * 255 / width) as u8).wrapping_add(shift);
                let green = (y * 255 / height) as u8;
                let red = 0x30;
                // Premultiplied ARGB8888 in native little-endian order (B, G, R, A).
                pixels.extend_from_slice(&[blue, green, red, 0xff]);
            }
        }
        let _ = self.pusher.push_pixels(width, height, width * 4, pixels);
    }
    // ANCHOR_END: frame_sink

    // ANCHOR: paint_and_paths
    fn vector_card() -> View<Message> {
        let filled = path(
            [
                Segment::Move(0.05, 0.85),
                Segment::Quad(0.35, 0.15, 0.65, 0.55),
                Segment::Cubic(0.78, 0.72, 0.88, 0.25, 0.95, 0.2),
                Segment::Line(0.95, 0.85),
                Segment::Close,
            ],
            Trace::Fill(paint::ACCENT_SOFT),
        )
        .fill_rule(canvas::FillRule::NonZero);

        let curve = pixel_path(
            [
                Segment::Move(12.0, 76.0),
                Segment::Quad(76.0, 14.0, 144.0, 50.0),
                Segment::Cubic(174.0, 66.0, 194.0, 22.0, 210.0, 18.0),
            ],
            Trace::Line(2.5, paint::ACCENT),
        )
        .cap(canvas::Cap::Round)
        .join(canvas::Join::Round)
        .dashes([8.0, 4.0], 0.0);

        overlay![filled, curve]
            .min_size(220, 90)
            .background(paint::CARD)
            .border(1.0, paint::CARD_RIM)
            .radius(12)
            .clip()
            .into_view()
    }
    // ANCHOR_END: paint_and_paths

    // ANCHOR: motion
    fn motion_tile(&self) -> View<Message> {
        let tint = if self.highlighted {
            paint::ACCENT_SOFT
        } else {
            paint::CARD
        };
        let badge = self.highlighted.then(|| {
            label("Active")
                .font(Font::SMALL)
                .color(paint::ACCENT_TEXT)
                .fade_transition(Spring::QUICK)
                .key("active-badge")
        });

        row![label("Tap to animate").expand_width(), ..badge]
            .padding(Insets::xy(16, 12))
            .background(tint)
            .border(1.0, paint::CARD_RIM)
            .radius(12)
            .animate(Spring::SWIFT)
            .color_transition(Spring::QUICK)
            .press_scale()
            .on_press(Message::ToggleHighlight)
            .into_view()
    }
    // ANCHOR_END: motion
}

impl App for DrawingApp {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::ToggleHighlight => self.highlighted = !self.highlighted,
            Message::PushTestFrame => {
                self.frame_index = self.frame_index.wrapping_add(32);
                self.push_gradient(self.frame_index);
            }
        }
    }

    fn body(&self, _: &Context) -> Body<Message> {
        let live_frame = frame_sink_contain(&self.sink)
            .min_size(240, 135)
            .radius(12)
            .clip();

        let content = col![
            Self::vector_card(),
            self.motion_tile(),
            live_frame,
            button("Push Next Frame")
                .suggested()
                .on_press(Message::PushTestFrame),
        ]
        .spacing(16)
        .margin(Insets::all(24));

        Body::page(Page::new(content))
    }
}

fn main() -> ExitCode {
    Program::new("com.example.GuideDrawing")
        .name("Drawing and Media")
        .size(460, 480)
        .run(|sender| DrawingApp::new(&sender))
}
