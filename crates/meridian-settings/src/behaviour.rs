//! How windows answer the pointer, what the overview shows, whether frame
//! rates show, whether CPU and VRAM are prioritized for the focused app, and
//! whether Num Lock is on as the session starts, which meridian reads, and where and how the
//! shell saves screenshots and recordings.

use gio::prelude::*;
use meridian_device::Device;
use meridian_i18n::{gettext, gettext_f};
use std::rc::Rc;

use meridian_toolkit::{
    Sender, Steps, View, action_row, expander_row, preferences_page, style::Style,
};
use serde::Deserialize;

use crate::{
    chooser::{self, Asked},
    rows::{Choice, choices, group, installed_settings, row_button, spin, switch, write},
    window::{Message as Shown, Page, Ui},
};

/// A folder the shell saves to, and where it saves when none is chosen:
/// a folder in one of the user's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    Screenshots,
    Recordings,
}

impl Folder {
    fn key(self) -> &'static str {
        match self {
            Self::Screenshots => "screenshot-folder",
            Self::Recordings => "recording-folder",
        }
    }

    fn within(self) -> (glib::UserDirectory, &'static str) {
        match self {
            Self::Screenshots => (glib::UserDirectory::Pictures, "Screenshots"),
            Self::Recordings => (glib::UserDirectory::Videos, "Screencasts"),
        }
    }
}

#[derive(Clone)]
pub enum Message {
    Choose(Folder),
    Supported { cpu: bool, vram: bool },
}

struct Behaviour {
    behaviour: Option<gio::Settings>,
    cpu: bool,
    vram: bool,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let told = sender.clone();
    glib::spawn_future_local(async move {
        match crate::meridian::ask::<Answer>("priority").await {
            Ok(answer) => told.send(Shown::Behaviour(Message::Supported {
                cpu: answer.priority.cpu.supported,
                vram: answer.priority.vram.supported,
            })),
            Err(error) => tracing::warn!("whether apps can be prioritized is not known: {error}"),
        }
    });
    Box::new(Behaviour {
        behaviour: installed_settings(sender, "org.meridian.behaviour"),
        cpu: false,
        vram: false,
    })
}

fn gaps_row(ui: &Ui, style: &Style, behaviour: &gio::Settings) -> View<Shown> {
    const GAPS: &str = "window-gaps";
    let on = behaviour.boolean(GAPS);
    let expanded = ui.is_expanded(GAPS);
    let enable = if on {
        Shown::Write(behaviour.clone(), GAPS, false.to_variant())
    } else {
        Shown::Both(Rc::from([
            Shown::Write(behaviour.clone(), GAPS, true.to_variant()),
            Shown::Expand(GAPS.to_owned(), true),
        ]))
    };
    let room = |key, title: String| {
        spin(
            ui,
            style,
            behaviour,
            key,
            title,
            "",
            Steps::new(1.0, 48.0, 1.0),
        )
    };
    expander_row(
        style,
        gettext("Window Gaps"),
        "",
        [],
        expanded,
        Shown::Expand(GAPS.to_owned(), !expanded),
        Some((on, enable)),
        [
            room("tile-gap-inner", gettext("Room Between Windows")),
            room("tile-gap-outer", gettext("Room Around Windows")),
        ],
    )
    .key(GAPS)
}

#[derive(Deserialize)]
struct Answer {
    priority: Priority,
}

#[derive(Deserialize)]
struct Priority {
    cpu: Prioritized,
    vram: Prioritized,
}

#[derive(Deserialize)]
struct Prioritized {
    supported: bool,
}

impl Page for Behaviour {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let Shown::Behaviour(message) = message else {
            return;
        };
        match *message {
            Message::Choose(folder) => {
                if let Some(behaviour) = self.behaviour.clone() {
                    choose_folder(behaviour, folder);
                }
            }
            Message::Supported { cpu, vram } => {
                self.cpu = cpu;
                self.vram = vram;
            }
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let Some(behaviour) = &self.behaviour else {
            return preferences_page([]);
        };
        let switch = |key, title: &str, subtitle: &str| {
            switch(style, behaviour, key, gettext(title), gettext(subtitle))
        };
        let mut groups = vec![
            group(
                style,
                gettext("Windows"),
                "",
                [
                    switch(
                        "cascade-windows",
                        "Cascade New Windows",
                        "Each opens a step down and across from the last, rather than in the middle",
                    ),
                    switch(
                        "resize-with-right-button",
                        "Resize with Right Button",
                        "Super and the right button resize a window; otherwise the middle button does",
                    ),
                    switch(
                        "edge-tiling",
                        "Tile at Screen Edges",
                        "A window dropped at a side covers half the screen, at a corner a quarter, at the top all of it",
                    ),
                    gaps_row(ui, style, behaviour),
                    switch(
                        "snap-layouts",
                        "Snap Layouts",
                        "Resting on a maximize button offers halves, thirds and quarters",
                    ),
                    switch(
                        "swallow-terminals",
                        "Open in the Terminal's Place",
                        "A window opened from a terminal hides it and takes its place until it closes",
                    ),
                ],
            )
            .key("windows"),
            group(
                style,
                gettext("Overview"),
                "",
                [
                    switch(
                        "hot-corner",
                        "Hot Corner",
                        "Pushing the pointer into the top left corner opens the overview",
                    ),
                    switch(
                        "overview-hides-top-bar",
                        "Hide the Top Bar",
                        "While the overview is open",
                    ),
                    switch(
                        "overview-hides-dock",
                        "Hide the Dock",
                        "While the overview is open",
                    ),
                    switch(
                        "bottom-edge-gestures",
                        "One Finger from the Bottom",
                        "On a touchscreen, up and held opens the overview and along the edge goes between workspaces, as three fingers do",
                    ),
                ],
            )
            .key("overview"),
            group(
                style,
                gettext("Screenshots"),
                "",
                [
                    folder_row(
                        style,
                        behaviour,
                        Folder::Screenshots,
                        &gettext("Save to the Pictures Folder"),
                    ),
                    choices(
                        ui,
                        style,
                        behaviour,
                        "screenshot-compression",
                        gettext("Compression"),
                        gettext("Fast saves at once in larger files"),
                        vec![
                            Choice::new("fast", gettext("Fast")),
                            Choice::new("small", gettext("Small Files")),
                        ],
                        None,
                    ),
                ],
            )
            .key("screenshots"),
            group(
                style,
                gettext("Screen Recordings"),
                "",
                [
                    folder_row(
                        style,
                        behaviour,
                        Folder::Recordings,
                        &gettext("Save to the Videos Folder"),
                    ),
                    choices(
                        ui,
                        style,
                        behaviour,
                        "recording-quality",
                        gettext("Quality"),
                        gettext("High keeps fine detail in larger files"),
                        vec![
                            Choice::new("standard", gettext("Standard")),
                            Choice::new("high", gettext("High")),
                        ],
                        None,
                    ),
                ],
            )
            .key("recordings"),
        ];
        let mut performance = vec![switch(
            "performance-overlay",
            "Frame Rate and Delays",
            "Frames a second, drawing time and input delay in a corner of every display",
        )];
        if self.cpu {
            performance.push(switch(
                "cpu-for-focused-app",
                "Prioritize CPU for the Focused App",
                "When the CPU is fully busy, background apps wait longer",
            ));
        }
        if self.vram {
            performance.push(switch(
                "vram-for-focused-app",
                "Prioritize VRAM for the Focused App",
                "When VRAM runs out, background apps are moved to system memory first",
            ));
        }
        groups.push(group(style, gettext("Performance"), "", performance).key("performance"));
        groups.push(
            group(
                style,
                gettext("Keyboard"),
                "",
                [switch(
                    "num-lock-at-start",
                    "Num Lock On at Start",
                    "The keypad types numbers from the start of the session",
                )],
            )
            .key("keyboard"),
        );
        groups.push(
            group(
                style,
                gettext("Device"),
                "",
                [choices(
                    ui,
                    style,
                    behaviour,
                    meridian_device::DEVICE_TYPE,
                    gettext("Device Type"),
                    gettext("Picks the defaults of the panel, the dock, the gestures and the power button; settings changed by hand keep their values"),
                    std::iter::once(Choice::new(
                        "automatic",
                        gettext_f(
                            "Automatic ({device})",
                            &[("device", &device_name(Device::of_this_machine()))],
                        ),
                    ))
                    .chain(
                        Device::ALL
                            .into_iter()
                            .map(|device| Choice::new(device.name(), device_name(device))),
                    )
                    .collect(),
                    None,
                ),
                choices(
                    ui,
                    style,
                    behaviour,
                    meridian_device::LAYOUT,
                    gettext("Layout"),
                    gettext("Mobile keeps every window filling the built-in screen, one to a workspace; a display plugged in is always laid out as a desktop"),
                    vec![
                        Choice::new(
                            "automatic",
                            gettext_f(
                                "Automatic ({layout})",
                                &[(
                                    "layout",
                                    &layout_name(Device::of(Some(behaviour)) == Device::Phone),
                                )],
                            ),
                        ),
                        Choice::new("mobile", layout_name(true)),
                        Choice::new("desktop", layout_name(false)),
                    ],
                    None,
                )],
            )
            .key("device"),
        );
        preferences_page(groups)
    }
}

fn layout_name(mobile: bool) -> String {
    if mobile {
        gettext("Mobile")
    } else {
        gettext("Desktop")
    }
}

fn device_name(device: Device) -> String {
    match device {
        Device::Phone => gettext("Phone"),
        Device::Tablet => gettext("Tablet"),
        Device::Laptop => gettext("Laptop"),
        Device::Desktop => gettext("Desktop"),
    }
}

fn folder_row(
    style: &Style,
    behaviour: &gio::Settings,
    folder: Folder,
    reset: &str,
) -> View<Shown> {
    let chosen = behaviour.string(folder.key());
    let reset = (!chosen.is_empty()).then(|| {
        row_button(
            "edit-undo-symbolic",
            reset,
            Shown::Write(behaviour.clone(), folder.key(), "".to_variant()),
        )
    });
    action_row(
        style,
        gettext("Save Folder"),
        shown_folder(&chosen, folder),
        [],
        reset,
        Some(Shown::Behaviour(Message::Choose(folder))),
    )
    .key(folder.key())
}

fn choose_folder(behaviour: gio::Settings, folder: Folder) {
    glib::spawn_future_local(async move {
        let chosen = chooser::choose(Asked {
            title: &gettext("Choose a Folder"),
            folder: true,
            multiple: false,
            filters: &[],
        })
        .await;
        match chosen {
            Ok(chosen) => {
                if let Some(path) = chosen.first() {
                    write(
                        &behaviour,
                        folder.key(),
                        &path.to_string_lossy().to_variant(),
                    );
                }
            }
            Err(error) => tracing::warn!("no folder was chosen: {error}"),
        }
    });
}

fn shown_folder(chosen: &str, folder: Folder) -> String {
    let path = if chosen.is_empty() {
        let (within, named) = folder.within();
        glib::user_special_dir(within)
            .unwrap_or_else(glib::home_dir)
            .join(named)
    } else {
        chosen.into()
    };
    match path.strip_prefix(glib::home_dir()) {
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => path.display().to_string(),
    }
}
