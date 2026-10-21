//! HDR on the card: a control that switches it, there only while a display
//! can show it, which with more than one such display opens a page of
//! them; and in the display card, a peak brightness slider for each
//! display in HDR. The displays are followed as display settings follow
//! them.

use std::{
    cell::RefCell,
    os::fd::{AsFd, AsRawFd},
    rc::Rc,
};

use meridian_displays::{arrangement::Head, client::Outputs, hdr_peak};
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{Sender, View, style::Style};

use super::{
    Event, Page,
    parts::{choice, page},
};
use crate::bar::{Bars, Message};

const PEAK_RANGE: f64 = 1000.0;
const PEAK_FLOOR: f64 = 100.0;
const PEAK_STEP: f64 = 10.0;

pub(super) struct Hdr {
    outputs: Rc<RefCell<Outputs>>,
    watch: Option<glib::SourceId>,
}

impl Hdr {
    pub(super) fn new(sender: &Sender<Message>) -> Option<Self> {
        let outputs = Outputs::connect()
            .inspect_err(|error| tracing::warn!("cannot follow the displays' HDR: {error}"))
            .ok()?;
        let fd = outputs.as_fd().as_raw_fd();
        let outputs = Rc::new(RefCell::new(outputs));
        let (followed, sender) = (Rc::downgrade(&outputs), sender.clone());
        let watch = glib_unix::unix_fd_add_local(
            fd,
            glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
            move |_, _| {
                let Some(outputs) = followed.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                let changed = outputs.borrow_mut().dispatch();
                match changed {
                    Ok(changed) => {
                        if changed {
                            sender.send(Message::Center(Event::Changed));
                        }
                        glib::ControlFlow::Continue
                    }
                    Err(error) => {
                        tracing::warn!("cannot follow the displays' HDR: {error}");
                        sender.send(Message::Center(Event::HdrLost));
                        glib::ControlFlow::Break
                    }
                }
            },
        );
        Some(Self {
            outputs,
            watch: Some(watch),
        })
    }

    pub(super) fn capable(&self) -> Vec<Head> {
        self.outputs
            .borrow()
            .heads()
            .into_iter()
            .filter(|head| head.enabled && head.hdr_capable)
            .collect()
    }

    pub(super) fn switch(&self, name: &str) {
        let mut outputs = self.outputs.borrow_mut();
        let on = !outputs
            .heads()
            .iter()
            .any(|head| head.name == name && head.hdr);
        match outputs.set_hdr(name, on) {
            Ok(true) => {
                if !outputs.keep(outputs.primary().as_deref()) {
                    tracing::warn!("there are no settings to keep HDR on {name} in");
                }
            }
            Ok(false) => tracing::warn!("{name} did not switch HDR"),
            Err(error) => tracing::warn!("cannot switch HDR on {name}: {error}"),
        }
    }

    pub(super) fn peaks(&self) -> Vec<(String, f64)> {
        self.capable()
            .into_iter()
            .filter(|head| head.hdr)
            .filter_map(|head| {
                let peak = head.hdr_peak?;
                Some((
                    head.name,
                    level_of(f64::from(peak.drawn), f64::from(peak.default)),
                ))
            })
            .collect()
    }

    pub(super) fn set_peak(&self, name: &str, level: f64) {
        let head = self.capable().into_iter().find(|head| head.name == name);
        let Some((head, peak)) = head.and_then(|head| head.hdr_peak.map(|peak| (head, peak)))
        else {
            return;
        };
        let default = f64::from(peak.default);
        let peak = peak_at(level, default);
        let own = (peak - default).abs() >= PEAK_STEP;
        hdr_peak::save(&head.identity(), own.then_some(peak));
    }
}

impl Drop for Hdr {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            watch.remove();
        }
    }
}

impl Bars {
    pub(super) fn hdr_pressed(&mut self) {
        let Some(hdr) = &self.center.hdr else {
            return;
        };
        if let [head] = hdr.capable().as_slice() {
            hdr.switch(&head.name);
        } else {
            self.turn_to(Page::Hdr, false);
        }
    }

    pub(super) fn hdr_page(&self, style: &Style) -> View<Message> {
        let capable = self
            .center
            .hdr
            .as_ref()
            .map(Hdr::capable)
            .unwrap_or_default();
        let list = capable
            .into_iter()
            .map(|head| {
                choice(
                    style,
                    Some("video-display-symbolic"),
                    &self.display_title(&head.name),
                    head.hdr,
                    Message::Center(Event::HdrSwitch(head.name)),
                )
            })
            .collect();
        page(
            style,
            &gettext("HDR"),
            None,
            Message::Center(Event::Back),
            list,
        )
    }

    pub(super) fn peak_title(&self, name: &str, of: usize) -> String {
        if of > 1 {
            gettext_f(
                "HDR Peak Brightness of {display}",
                &[("display", &self.display_title(name))],
            )
        } else {
            gettext("HDR Peak Brightness")
        }
    }
}

fn top(default: f64) -> f64 {
    PEAK_RANGE.max(default)
}

fn level_of(peak: f64, default: f64) -> f64 {
    ((peak - PEAK_FLOOR) / (top(default) - PEAK_FLOOR)).clamp(0.0, 1.0)
}

fn peak_at(level: f64, default: f64) -> f64 {
    let peak = PEAK_FLOOR + level * (top(default) - PEAK_FLOOR);
    (peak / PEAK_STEP).round() * PEAK_STEP
}
