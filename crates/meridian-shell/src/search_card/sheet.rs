//! Search over the whole of a Mobile display: a sheet of glass over home
//! with the field at its bottom, over the keys, and what it finds above
//! the field. A finger up on home brings it in, Meridian posing it while
//! the finger has it; opened or closed otherwise, by home's own field
//! too, Meridian slides it up from the bottom edge and back down. A finger
//! down on it takes it shut, and a tap where it shows nothing closes it.

use meridian_toolkit::{
    Align, Output, Sides, Swipe, View, column, empty, overlay,
    style::{Style, Tier},
};

use super::{ACTION, Card, Message, Way};
use crate::{app_grid::Pull, session};

const BELOW: f32 = 16.0;

impl Card {
    pub(super) fn sheet_on(&self) -> Option<&Output> {
        self.display()
            .filter(|display| display.mobile && self.way == Way::Alone)
    }

    pub(super) fn open_by_itself(&mut self, output: Option<String>) {
        let mobile = self
            .outputs
            .iter()
            .find(|shown| output.as_ref().is_none_or(|name| *name == shown.name))
            .filter(|shown| shown.mobile && !self.shown);
        match mobile {
            Some(mobile) => self.slide(Some(mobile.name.clone())),
            None => self.open(output),
        }
    }

    pub(super) fn close(&mut self) {
        if self.sheet_on().is_some() && !self.pulled {
            self.pulled = true;
            self.slide(None);
        } else {
            self.closed();
        }
    }

    pub(super) fn pulled(&mut self, pull: Pull) {
        match pull {
            Pull::Open(output) => {
                if self.way != Way::Alone {
                    self.open(Some(output));
                }
                self.pulled = true;
            }
            Pull::Kept => self.pulled = false,
            Pull::Shut => {
                self.pulled = false;
                self.closed();
            }
        }
    }

    /// Meridian did not slide it in on the display `output` names, so it
    /// opens there at once; or out, so it goes at once.
    pub(super) fn not_slid(&mut self, output: Option<String>) {
        if output.is_some() {
            self.open(output);
        } else {
            self.pulled = false;
            self.closed();
        }
    }

    fn slide(&self, output: Option<String>) {
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let way = if output.is_some() { "in" } else { "out" };
            let mut words = vec!["slide", ACTION, way];
            words.extend(output.as_deref());
            if let Err(error) = session::ask_meridian(&words).await {
                tracing::warn!("meridian did not slide Search {way}: {error}");
                sender.send(Message::NotSlid(output));
            }
        });
    }

    pub(super) fn sheet(&self, style: &Style, output: &Output) -> View<Message> {
        #[expect(clippy::cast_precision_loss, reason = "the width of a display")]
        let width = output.width as f32;
        let bar = crate::mobile::bar_height(self.mobile.as_ref());
        let content = column(self.parts(style, width, None))
            .margin(Sides {
                top: bar,
                bottom: BELOW,
                ..Sides::default()
            })
            .align(Align::Fill, Align::End);
        overlay([
            empty()
                .expand(true, true)
                .part(style, Tier::Backdrop)
                .on_tap(Message::Close),
            content,
        ])
        .clip()
        .shut_by(Swipe::Down)
    }
}
