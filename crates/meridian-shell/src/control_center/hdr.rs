//! HDR on the card: a control that switches it, there only while a display
//! can show it, which with more than one such display opens a list of them;
//! and in the display card, a peak brightness slider for each display in
//! HDR. The displays are followed as display settings follow them.

use std::{
    cell::{Cell, RefCell},
    os::fd::{AsFd, AsRawFd},
    rc::Rc,
};

use adw::prelude::*;
use meridian_displays::{arrangement::Head, client::Outputs, hdr_peak};
use meridian_i18n::{gettext, gettext_f};

use super::{
    display_title,
    parts::{Page, set_class, slider},
};

const PEAK_RANGE: f64 = 1000.0;
const PEAK_FLOOR: f64 = 100.0;
const PEAK_STEP: f64 = 10.0;

pub struct Hdr {
    outputs: RefCell<Outputs>,
    pub button: gtk::Button,
    pub page: Page,
    /// The peak sliders, for the display card.
    pub peaks: gtk::Box,
    sliders: RefCell<Vec<(String, gtk::Scale)>>,
    following: Rc<Cell<bool>>,
}

impl Hdr {
    /// None where the compositor does not tell of the displays.
    pub fn new() -> Option<Rc<Self>> {
        let outputs = Outputs::connect()
            .inspect_err(|error| tracing::warn!("cannot follow the displays' HDR: {error}"))
            .ok()?;
        let hdr = Rc::new(Self {
            outputs: RefCell::new(outputs),
            button: gtk::Button::builder().visible(false).build(),
            page: Page::new(&gettext("HDR"), false),
            peaks: gtk::Box::new(gtk::Orientation::Vertical, 2),
            sliders: RefCell::default(),
            following: Rc::default(),
        });
        let fd = hdr.outputs.borrow().as_fd().as_raw_fd();
        let weak = Rc::downgrade(&hdr);
        glib_unix::unix_fd_add_local(
            fd,
            glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
            move |_, _| {
                let Some(hdr) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                let changed = hdr.outputs.borrow_mut().dispatch();
                match changed {
                    Ok(changed) => {
                        if changed {
                            hdr.show();
                        }
                        glib::ControlFlow::Continue
                    }
                    Err(error) => {
                        tracing::warn!("cannot follow the displays' HDR: {error}");
                        hdr.button.set_visible(false);
                        glib::ControlFlow::Break
                    }
                }
            },
        );
        hdr.show();
        Some(hdr)
    }

    /// The displays on that can show HDR.
    pub fn capable(&self) -> Vec<Head> {
        self.outputs
            .borrow()
            .heads()
            .into_iter()
            .filter(|head| head.enabled && head.hdr_capable)
            .collect()
    }

    /// Switches HDR on the display `name`, kept with the displays' layout.
    pub fn switch(&self, name: &str, on: bool) {
        let mut outputs = self.outputs.borrow_mut();
        match outputs.set_hdr(name, on) {
            Ok(true) => {
                if !outputs.keep(outputs.primary().as_deref()) {
                    tracing::warn!("there are no settings to keep HDR on {name} in");
                }
            }
            Ok(false) => tracing::warn!("{name} did not switch HDR"),
            Err(error) => tracing::warn!("cannot switch HDR on {name}: {error}"),
        }
        drop(outputs);
        self.show();
    }

    /// The list of the displays, each switched by a click; `title` names
    /// one.
    pub fn show_list(self: &Rc<Self>, title: fn(&str) -> String) {
        self.page.clear_choices();
        for head in self.capable() {
            let choice =
                self.page
                    .add_choice(Some("video-display-symbolic"), &title(&head.name), head.hdr);
            let weak = Rc::downgrade(self);
            choice.connect_clicked(move |_| {
                if let Some(hdr) = weak.upgrade() {
                    hdr.switch(&head.name, !head.hdr);
                    hdr.show_list(title);
                }
            });
        }
    }

    fn show(&self) {
        let capable = self.capable();
        self.button.set_visible(!capable.is_empty());
        set_class(&self.button, "on", capable.iter().any(|head| head.hdr));
        self.show_peaks(&capable);
    }

    fn show_peaks(&self, capable: &[Head]) {
        let shown: Vec<(&Head, u32, u32)> = capable
            .iter()
            .filter(|head| head.hdr)
            .filter_map(|head| head.hdr_peak.map(|peak| (head, peak.drawn, peak.default)))
            .collect();
        let same = {
            let sliders = self.sliders.borrow();
            sliders.len() == shown.len()
                && sliders
                    .iter()
                    .zip(&shown)
                    .all(|((kept, _), (head, _, _))| *kept == head.name)
        };
        if !same {
            while let Some(child) = self.peaks.first_child() {
                self.peaks.remove(&child);
            }
            let mut sliders = Vec::new();
            for &(head, _, default) in &shown {
                let scale = slider(&gettext("HDR Peak Brightness"));
                let (identity, default) = (head.identity(), f64::from(default));
                let following = Rc::clone(&self.following);
                scale.connect_value_changed(move |scale| {
                    if following.get() {
                        return;
                    }
                    let peak = peak_at(scale.value(), default);
                    // Its default peak again is no peak of its own.
                    let own = (peak - default).abs() >= PEAK_STEP;
                    hdr_peak::save(&identity, own.then_some(peak));
                });
                let label = if shown.len() > 1 {
                    gettext_f(
                        "HDR Peak Brightness of {display}",
                        &[("display", &display_title(&head.name))],
                    )
                } else {
                    gettext("HDR Peak Brightness")
                };
                self.peaks.append(
                    &gtk::Label::builder()
                        .label(label)
                        .css_classes(["caption", "dim-label"])
                        .xalign(0.0)
                        .ellipsize(gtk::pango::EllipsizeMode::End)
                        .build(),
                );
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                row.append(&slider_icon(&["slider-icon", "dim-icon"]));
                row.append(&scale);
                row.append(&slider_icon(&["slider-icon"]));
                self.peaks.append(&row);
                sliders.push((head.name.clone(), scale));
            }
            self.sliders.replace(sliders);
        }
        self.peaks.set_visible(!shown.is_empty());
        self.following.set(true);
        for ((_, scale), (_, peak, default)) in self.sliders.borrow().iter().zip(&shown) {
            scale.set_value(level_of(f64::from(*peak), f64::from(*default)));
        }
        self.following.set(false);
    }
}

fn slider_icon(classes: &[&str]) -> gtk::Image {
    gtk::Image::builder()
        .icon_name("display-brightness-symbolic")
        .css_classes(classes)
        .build()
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
