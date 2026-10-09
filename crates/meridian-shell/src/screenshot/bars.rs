//! The tool's bars: the one to choose the kind of shot with, and the one
//! to paint with.

use adw::prelude::*;
use gtk::{gdk, graphene, gsk};
use meridian_i18n::gettext;

use super::{
    marks::{self, Brush, Size},
    tool::Mode,
};
use crate::painted::Painted;

pub(super) const BAR_SHADOW: i32 = 12;

pub(super) struct PaintBar {
    pub(super) window: gtk::Window,
    pub(super) bar: gtk::Box,
    pub(super) brushes: Vec<(Brush, gtk::ToggleButton)>,
    pub(super) colors: Vec<(gdk::RGBA, gtk::ToggleButton)>,
    pub(super) sizes: Vec<(Size, gtk::ToggleButton)>,
    pub(super) undo: gtk::Button,
    pub(super) redo: gtk::Button,
    pub(super) copy: gtk::Button,
    pub(super) save: gtk::Button,
}

pub(super) struct ToolBar {
    pub(super) bar: gtk::Box,
    pub(super) photo: gtk::ToggleButton,
    pub(super) video: gtk::ToggleButton,
    pub(super) modes: Vec<(Mode, gtk::ToggleButton)>,
    pub(super) pointer: gtk::ToggleButton,
    pub(super) system_sound: gtk::ToggleButton,
    pub(super) microphone: gtk::ToggleButton,
    pub(super) capture: gtk::Button,
    pub(super) close: gtk::Button,
}

impl ToolBar {
    pub(super) fn show_video(&self, video: bool) {
        self.pointer.set_visible(!video);
        self.system_sound.set_visible(video);
        self.microphone.set_visible(video);
        if video {
            self.capture.set_icon_name("media-record-symbolic");
            self.capture
                .set_tooltip_text(Some(&gettext("Start Recording")));
        } else {
            self.capture.set_icon_name("camera-photo-symbolic");
            self.capture
                .set_tooltip_text(Some(&gettext("Take Screenshot")));
        }
    }
}

pub(super) fn tool_bar() -> ToolBar {
    let bar = gtk::Box::builder()
        .spacing(6)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Start)
        .margin_start(BAR_SHADOW)
        .margin_end(BAR_SHADOW)
        .margin_bottom(BAR_SHADOW)
        .css_classes(["screenshot-bar"])
        .build();
    let kind = |icon: &str, tooltip: String| {
        let button = gtk::ToggleButton::builder()
            .icon_name(icon)
            .tooltip_text(tooltip)
            .css_classes(["screenshot-kind"])
            .build();
        bar.append(&button);
        button
    };
    let photo = kind("camera-photo-symbolic", gettext("Screenshot"));
    let video = kind("camera-video-symbolic", gettext("Screen Recording"));
    video.set_group(Some(&photo));
    bar.append(
        &gtk::Separator::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_top(6)
            .margin_bottom(6)
            .build(),
    );
    let mut modes = Vec::new();
    let mut first: Option<gtk::ToggleButton> = None;
    for (mode, label) in [
        (Mode::Selection, gettext("Selection")),
        (Mode::Window, gettext("Window")),
        (Mode::Screen, gettext("Screen")),
    ] {
        let button = gtk::ToggleButton::builder()
            .label(label)
            .css_classes(["screenshot-mode"])
            .build();
        if let Some(first) = &first {
            button.set_group(Some(first));
        } else {
            first = Some(button.clone());
        }
        bar.append(&button);
        modes.push((mode, button));
    }
    let toggle = |icon: &str, tooltip: String| {
        let button = gtk::ToggleButton::builder()
            .icon_name(icon)
            .tooltip_text(tooltip)
            .css_classes(["screenshot-pointer"])
            .build();
        bar.append(&button);
        button
    };
    let pointer = toggle("input-mouse-symbolic", gettext("Show Pointer"));
    let system_sound = toggle("audio-speakers-symbolic", gettext("Record System Sound"));
    let microphone = toggle(
        "audio-input-microphone-symbolic",
        gettext("Record the Microphone"),
    );
    let capture = gtk::Button::builder()
        .icon_name("camera-photo-symbolic")
        .tooltip_text(gettext("Take Screenshot"))
        .css_classes(["screenshot-capture"])
        .build();
    let close = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text(gettext("Close"))
        .css_classes(["screenshot-close"])
        .build();
    bar.append(&capture);
    bar.append(&close);
    ToolBar {
        bar,
        photo,
        video,
        modes,
        pointer,
        system_sound,
        microphone,
        capture,
        close,
    }
}

pub(super) fn paint_bar() -> PaintBar {
    let bar = gtk::Box::builder()
        .spacing(2)
        .valign(gtk::Align::Start)
        .margin_start(BAR_SHADOW)
        .margin_end(BAR_SHADOW)
        .margin_bottom(BAR_SHADOW)
        .css_classes(["screenshot-bar", "screenshot-paint"])
        .build();
    let separator = || {
        gtk::Separator::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_start(4)
            .margin_end(4)
            .build()
    };
    let brushes = brush_buttons(&bar);
    bar.append(&separator());
    let colors = color_buttons(&bar);
    bar.append(&separator());
    let sizes = size_buttons(&bar);
    bar.append(&separator());
    let button = |icon: &str, tooltip: String| {
        let button = gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(tooltip)
            .css_classes(["screenshot-action"])
            .build();
        bar.append(&button);
        button
    };
    let undo = button("edit-undo-symbolic", gettext("Undo (Ctrl+Z)"));
    let redo = button("edit-redo-symbolic", gettext("Redo (Ctrl+Shift+Z)"));
    bar.append(&separator());
    let copy = button("edit-copy-symbolic", gettext("Copy (Ctrl+C)"));
    let save = button("document-save-symbolic", gettext("Save (Ctrl+S)"));
    let window = gtk::Window::builder()
        .title(gettext("Screenshot Paint Bar"))
        .css_classes(["screenshot-tool"])
        .child(&bar)
        .build();
    PaintBar {
        window,
        bar,
        brushes,
        colors,
        sizes,
        undo,
        redo,
        copy,
        save,
    }
}

fn brush_buttons(bar: &gtk::Box) -> Vec<(Brush, gtk::ToggleButton)> {
    Brush::ALL
        .into_iter()
        .map(|brush| {
            let (name, key) = match brush {
                Brush::Pen => (gettext("Pen"), "P"),
                Brush::Highlighter => (gettext("Highlighter"), "H"),
                Brush::Arrow => (gettext("Arrow"), "A"),
                Brush::Box => (gettext("Box"), "B"),
                Brush::Text => (gettext("Text"), "T"),
                Brush::Redact => (gettext("Hide"), "R"),
                Brush::Step => (gettext("Numbered Step"), "N"),
            };
            let button = gtk::ToggleButton::builder()
                .child(&marks::icon(brush))
                .tooltip_text(format!("{name} ({key})"))
                .build();
            bar.append(&button);
            (brush, button)
        })
        .collect()
}

fn color_buttons(bar: &gtk::Box) -> Vec<(gdk::RGBA, gtk::ToggleButton)> {
    let mut colors: Vec<(gdk::RGBA, gtk::ToggleButton)> = Vec::new();
    for (name, spec) in marks::COLORS {
        let swatch = gtk::Box::builder()
            .width_request(16)
            .height_request(16)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .css_classes([
                "screenshot-swatch",
                &format!("screenshot-{}", name.to_lowercase()),
            ])
            .build();
        let button = gtk::ToggleButton::builder()
            .child(&swatch)
            .tooltip_text(gettext(name))
            .active(colors.is_empty())
            .build();
        if let Some((_, first)) = colors.first() {
            button.set_group(Some(first));
        }
        bar.append(&button);
        colors.push((marks::color(spec), button));
    }
    colors
}

fn size_buttons(bar: &gtk::Box) -> Vec<(Size, gtk::ToggleButton)> {
    let mut sizes: Vec<(Size, gtk::ToggleButton)> = Vec::new();
    for size in Size::ALL {
        let dot = Painted::new(move |dot, snapshot, width, height| {
            let radius = size.dot() / 2.0;
            let circle = gsk::RoundedRect::from_rect(
                graphene::Rect::new(
                    width / 2.0 - radius,
                    height / 2.0 - radius,
                    radius * 2.0,
                    radius * 2.0,
                ),
                radius,
            );
            snapshot.push_rounded_clip(&circle);
            snapshot.append_color(&dot.color(), circle.bounds());
            snapshot.pop();
        });
        dot.set_size_request(16, 16);
        let name = match size {
            Size::Small => gettext("Thin"),
            Size::Medium => gettext("Medium"),
            Size::Large => gettext("Thick"),
        };
        let button = gtk::ToggleButton::builder()
            .child(&dot)
            .tooltip_text(name)
            .active(size == Size::Medium)
            .build();
        if let Some((_, first)) = sizes.first() {
            button.set_group(Some(first));
        }
        bar.append(&button);
        sizes.push((size, button));
    }
    sizes
}
