//! A Mobile display's bar as the Control Center's header. As the Control
//! Center's sheet comes down under the bar, the bar's plate fades into it
//! with all but the clock and the status, the clock grows into the time
//! alone at the header's top left and the date comes in under it; they go
//! back as it goes, all drawn by Meridian with the sheet's own motion.

use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Insets, Output, Paint, Placed, Pose, View, Widget, WidgetInput, WidgetLayout,
    WidgetLook, WidgetMotion,
    canvas::{Driver, Point},
    label, overlay,
    style::Tier,
};

use super::{Bars, Message};

const ROOM: f32 = 64.0;
const GROWN: f32 = 2.0;
const GAP: f32 = 2.0;
const DATE_FONT: &str = "Adwaita Sans 11";
const DATE_RISE: f32 = 8.0;
const ON_BACKDROP: Paint = Paint::styled(|style| {
    Paint::Color(if style.glass {
        style.glass(Tier::Backdrop).foreground
    } else {
        style.card.foreground
    })
});

const SHOWN: Pose = Pose {
    offset: Point { x: 0.0, y: 0.0 },
    scale: 1.0,
    opacity: 1.0,
};
const FADED: Pose = Pose {
    opacity: 0.0,
    ..SHOWN
};

const SIDE_ROOM: i32 = 16;

impl Bars {
    pub(super) fn header_sides(&self) -> f32 {
        const KEY: &str = "side-room";
        let sides = self
            .mobile
            .as_ref()
            .filter(|settings| settings.has_key(KEY))
            .map_or(SIDE_ROOM, |settings| settings.int(KEY).max(0));
        #[expect(clippy::cast_precision_loss, reason = "a few pixels")]
        {
            sides as f32
        }
    }

    pub(in crate::bar) fn header_room(&self, output: &str) -> f32 {
        if self.mobile_bar(output) { ROOM } else { 0.0 }
    }

    pub(super) fn passed(&self, output: &str, header: bool) -> f32 {
        let depth = self.bar_bottom() + if header { ROOM } else { 0.0 };
        #[expect(clippy::cast_precision_loss, reason = "the height of a display")]
        self.outputs
            .iter()
            .find(|shown| shown.name == output && shown.height > 0)
            .map_or(1.0, |shown| (depth / shown.height as f32).min(1.0))
    }

    pub(super) fn fading(&self, output: &str, view: View<Message>) -> View<Message> {
        view.driven_until(Driver::ControlCenter, self.passed(output, false), FADED)
    }

    pub(super) fn growing(&self, output: &str, time: View<Message>) -> View<Message> {
        let name = output.to_owned();
        let time = time.on_placed(move |placed| Message::ClockPlaced(name.clone(), placed));
        match self.clocks.get(output) {
            Some(&placed) => overlay![self.fading(output, time)]
                .driven(Driver::ControlCenter, self.grown(placed)),
            None => time,
        }
    }

    fn grown_time(&self, output: &str, placed: Placed) -> Option<View<Message>> {
        self.placed
            .get(output)?
            .iter()
            .find(|placement| placement.kind() == "clock")?;
        // As wide as the bar's clock, for the two to grow about the same
        // middle and land at the same left.
        let time = label(self.mobile_time())
            .font(super::applets::FONT)
            .min_size(placed.width, placed.height)
            .opacity(0.0)
            .driven_until(Driver::ControlCenter, self.passed(output, false), SHOWN)
            .align(Align::Start, Align::Start);
        let time = overlay![time]
            .driven(Driver::ControlCenter, self.grown(placed))
            .align(Align::Start, Align::Start)
            .margin(Insets {
                top: placed.y,
                left: placed.x,
                ..Insets::default()
            })
            .key("time");
        Some(time)
    }

    fn grown(&self, placed: Placed) -> Pose {
        let off = |from: f32, length: f32, to: f32| to - from + (GROWN - 1.0) * length / 2.0;
        Pose {
            offset: Point {
                x: off(placed.x, placed.width, self.header_sides()),
                y: off(placed.y, placed.height, self.bar_bottom() + GAP),
            },
            scale: GROWN,
            opacity: 1.0,
        }
    }

    fn bar_bottom(&self) -> f32 {
        #[expect(clippy::cast_precision_loss, reason = "the height of a bar")]
        {
            self.mobile_zone() as f32
        }
    }

    pub(super) fn with_header(&self, output: &Output, bar: View<Message>) -> View<Message> {
        let placed = self.clocks.get(&output.name).copied();
        let below =
            self.bar_bottom() + GAP + placed.map_or(0.0, |placed| placed.height * GROWN) + GAP;
        let date = self.now.as_ref().map_or_else(String::new, |now| {
            now.format(&gettext("%A, %B %-d"))
                .map(String::from)
                .unwrap_or_default()
        });
        let date = label(date)
            .font(DATE_FONT)
            .opacity(0.0)
            .offset(0.0, -DATE_RISE)
            .driven_until(
                Driver::ControlCenter,
                self.passed(&output.name, true),
                SHOWN,
            )
            .align(Align::Start, Align::Start)
            .margin(Insets {
                top: below,
                left: self.header_sides(),
                ..Insets::default()
            })
            .key("date");
        let time = placed.and_then(|placed| self.grown_time(&output.name, placed));
        // In the backdrop's colors, as the Control Center under it is.
        let header = overlay(time.into_iter().chain([date.into()])).foreground(ON_BACKDROP);
        let layers = vec![
            bar.inert().align(Align::Fill, Align::Start).key("bar"),
            header.key("header"),
        ];
        overlay(layers).min_size(0.0, self.bar_bottom() + ROOM)
    }
}
