//! How windows answer the pointer, what the overview shows, whether frame
//! rates show, whether CPU and VRAM are prioritized for the focused app,
//! whether the desktop shows icons, in the overview too, and whether Num Lock
//! is on as the session starts, which meridian reads, and where and how the
//! shell saves screenshots and recordings.

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Sender, Steps, View, action_row, preferences_page,
    style::{DISABLED, Style},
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
    desktop_icons: bool,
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
        desktop_icons: glib::find_program_in_path("spiral-desktop").is_some(),
        cpu: false,
        vram: false,
    })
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
        let gap = |key, title: &str, subtitle: &str| {
            spin(
                ui,
                style,
                behaviour,
                key,
                gettext(title),
                gettext(subtitle),
                Steps::new(0.0, 48.0, 1.0),
            )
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
                    gap(
                        "tile-gap-inner",
                        "Room Between Tiled Windows",
                        "In pixels; none has them touch, square",
                    ),
                    gap(
                        "tile-gap-outer",
                        "Room Around Tiled Windows",
                        "In pixels, to the edges of the screen, the top bar and the dock",
                    ),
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
        if self.desktop_icons {
            let icons = behaviour.boolean("desktop-icons");
            groups.push(
                group(
                    style,
                    gettext("Desktop"),
                    "",
                    [
                        switch(
                            "desktop-icons",
                            "Icons on the Desktop",
                            "The files of the Desktop folder, and the trash, on the wallpaper",
                        ),
                        switch(
                            "overview-shows-desktop-icons",
                            "Icons in the Overview",
                            "The desktop's icons stay on the workspaces while the overview is open",
                        )
                        .sensitive(icons)
                        .opacity(if icons { 1.0 } else { DISABLED }),
                    ],
                )
                .key("desktop"),
            );
        }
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
        preferences_page(groups)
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
