//! How windows answer the pointer, what the overview shows, whether frame
//! rates show, whether CPU and VRAM are prioritized for the focused app, and
//! whether Num Lock is on as the session starts, which meridian reads, and where and how the
//! shell saves screenshots and recordings.

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{Widget, WidgetInput};
use std::rc::Rc;

use meridian_toolkit::{Sender, Steps, View, expander_row, list_row, sections};
use serde::Deserialize;

use meridian_config::groups;

use crate::{
    config,
    rows::{group, installed_settings, row_button, spin, switch},
    window::{Message as Shown, Page, Ui},
};
use meridian_toolkit::files::{self, Asked};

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

    fn field(self) -> fn(&mut groups::Screenshots) -> &mut String {
        match self {
            Self::Screenshots => |screenshots| &mut screenshots.folder,
            Self::Recordings => |screenshots| &mut screenshots.recording_folder,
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

fn gaps_row(ui: &Ui, behaviour: &gio::Settings) -> View<Shown> {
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
    let room = |key, title: String| spin(behaviour, key, title, "", Steps::new(1.0, 48.0, 1.0));
    expander_row(
        gettext("Window Gaps"),
        expanded,
        Shown::Expand(GAPS.to_owned(), !expanded),
        [
            room("tile-gap-inner", gettext("Room Between Windows")),
            room("tile-gap-outer", gettext("Room Around Windows")),
        ],
    )
    .enable_switch(on, enable)
    .key(GAPS)
    .into()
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
            Message::Choose(folder) => choose_folder(folder),
            Message::Supported { cpu, vram } => {
                self.cpu = cpu;
                self.vram = vram;
            }
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, ui: &Ui) -> View<Shown> {
        let Some(behaviour) = &self.behaviour else {
            return sections(Vec::<View<_>>::new()).into();
        };
        let switch = |key, title: &str, subtitle: &str| {
            switch(behaviour, key, gettext(title), gettext(subtitle))
        };
        let mut groups = vec![
            group(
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
                    gaps_row(ui,behaviour),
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
                gettext("Screenshots"),
                "",
                [
                    folder_row(Folder::Screenshots, &gettext("Save to the Pictures Folder")),
                    config::choices::<groups::Screenshots, _>(
                        |screenshots| &mut screenshots.compression,
                        "screenshot-compression",
                        gettext("Compression"),
                        gettext("Fast saves at once in larger files"),
                        vec![
                            (groups::Compression::Fast, gettext("Fast")),
                            (groups::Compression::Small, gettext("Small Files")),
                        ],
                    ),
                ],
            )
            .key("screenshots"),
            group(
                gettext("Screen Recordings"),
                "",
                [
                    folder_row(Folder::Recordings, &gettext("Save to the Videos Folder")),
                    config::choices::<groups::Screenshots, _>(
                        |screenshots| &mut screenshots.recording_quality,
                        "recording-quality",
                        gettext("Quality"),
                        gettext("High keeps fine detail in larger files"),
                        vec![
                            (groups::RecordingQuality::Standard, gettext("Standard")),
                            (groups::RecordingQuality::High, gettext("High")),
                        ],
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
        groups.push(group(gettext("Performance"), "", performance).key("performance"));
        groups.push(
            group(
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
        sections(groups).into()
    }
}

fn folder_row(folder: Folder, reset: &str) -> View<Shown> {
    let field = folder.field();
    let chosen = field(&mut config::get()).clone();
    let reset = (!chosen.is_empty()).then(|| {
        row_button(
            "edit-undo-symbolic",
            reset,
            config::changing::<groups::Screenshots>(move |screenshots| field(screenshots).clear()),
        )
    });
    list_row(gettext("Save Folder"))
        .subtitle(shown_folder(&chosen, folder))
        .suffixes(reset)
        .on_press(Shown::Behaviour(Message::Choose(folder)))
        .key(folder.key())
        .into()
}

fn choose_folder(folder: Folder) {
    glib::spawn_future_local(async move {
        let chosen = files::open(Asked {
            title: &gettext("Choose a Folder"),
            folder: true,
            multiple: false,
            filters: &[],
        })
        .await;
        match chosen {
            Ok(chosen) => {
                if let Some(path) = chosen.first() {
                    let path = path.to_string_lossy().into_owned();
                    let field = folder.field();
                    config::change::<groups::Screenshots>(|screenshots| *field(screenshots) = path);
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
