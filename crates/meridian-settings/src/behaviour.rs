//! How windows answer the pointer, what the overview shows, whether frame
//! rates show, whether CPU and VRAM are prioritized for the focused app, and
//! whether Num Lock is on as the session starts, which meridian reads, and where and how the
//! shell saves screenshots and recordings.

use meridian_i18n::tr;
use meridian_toolkit::{Widget, WidgetInput, WidgetLook, style::DISABLED, switch_row};
use std::{collections::HashMap, os::unix::fs::PermissionsExt, rc::Rc};

use meridian_toolkit::{Sender, Steps, View, expander_row, list_row, sections};
use serde::Deserialize;
use zbus::{proxy::MethodFlags, zvariant::OwnedValue};

use meridian_config::groups;
use meridian_files::user;

use crate::{
    autostart, config,
    rows::{group, row_button},
    window::{Message as Shown, Page, Ui},
};
use meridian_toolkit::files::{self, Asked};

const DESKTOP_ICONS_PROGRAM: &str = "spiral-desktop";
const DESKTOP_ICONS_ENTRY: &str = "io.github.sachesi.spiral.Desktop.desktop";
const DESKTOP_ICONS_APP_ID: &str = "io.github.sachesi.spiral.Desktop";
const DESKTOP_ICONS_FALLBACK: &str = "\
[Desktop Entry]
Type=Application
Name=Desktop Icons
Comment=Show the files of the desktop folder on the wallpaper
Exec=spiral-desktop
TryExec=spiral-desktop
Icon=io.github.sachesi.spiral
Terminal=false
OnlyShowIn=meridian;
";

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

    fn within(self) -> (user::Folder, &'static str) {
        match self {
            Self::Screenshots => (user::Folder::Pictures, "Screenshots"),
            Self::Recordings => (user::Folder::Videos, "Screencasts"),
        }
    }
}

#[derive(Clone)]
pub enum Message {
    Choose(Folder),
    DesktopIcons(bool),
    Supported { cpu: bool, vram: bool },
}

struct Behaviour {
    desktop_icons_available: bool,
    desktop_icons_on: bool,
    cpu: bool,
    vram: bool,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let told = sender.clone();
    meridian_loop::spawn(async move {
        match meridian_control::ask_json::<Answer>(&["priority"]).await {
            Ok(answer) => told.send(Shown::Behaviour(Message::Supported {
                cpu: answer.priority.cpu.supported,
                vram: answer.priority.vram.supported,
            })),
            Err(error) => tracing::warn!("whether apps can be prioritized is not known: {error}"),
        }
    });
    Box::new(Behaviour {
        desktop_icons_available: program_in_path(DESKTOP_ICONS_PROGRAM),
        desktop_icons_on: autostart::is_enabled(DESKTOP_ICONS_ENTRY),
        cpu: false,
        vram: false,
    })
}

fn gaps_row(ui: &Ui) -> View<Shown> {
    const GAPS: &str = "window-gaps";
    let on = config::get::<groups::Windows>().window_gaps;
    let expanded = ui.is_expanded(GAPS);
    let enable = if on {
        config::changing::<groups::Windows>(|windows| windows.window_gaps = false)
    } else {
        Shown::Both(Rc::from([
            config::changing::<groups::Windows>(|windows| windows.window_gaps = true),
            Shown::Expand(GAPS.to_owned(), true),
        ]))
    };
    let (least, most) = groups::Windows::GAPS.into_inner();
    let steps = Steps::new(f64::from(least), f64::from(most), 1.0);
    let room =
        |field, key, title: String| config::spin::<groups::Windows>(field, key, title, "", steps);
    expander_row(
        tr!("window-gaps"),
        [
            room(
                |windows| &mut windows.tile_gap_inner,
                "tile-gap-inner",
                tr!("room-between-windows"),
            ),
            room(
                |windows| &mut windows.tile_gap_outer,
                "tile-gap-outer",
                tr!("room-around-windows"),
            ),
        ],
    )
    .expanded(expanded, Shown::Expand(GAPS.to_owned(), !expanded))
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
    fn showing(&mut self, shown: bool) {
        if shown {
            self.desktop_icons_available = program_in_path(DESKTOP_ICONS_PROGRAM);
            self.desktop_icons_on = autostart::is_enabled(DESKTOP_ICONS_ENTRY);
        }
    }

    fn update(&mut self, _: &Ui, message: &Shown) {
        let Shown::Behaviour(message) = message else {
            return;
        };
        match *message {
            Message::Choose(folder) => choose_folder(folder),
            Message::DesktopIcons(on) => {
                autostart::set_entry_enabled(DESKTOP_ICONS_ENTRY, on, DESKTOP_ICONS_FALLBACK);
                self.desktop_icons_on = autostart::is_enabled(DESKTOP_ICONS_ENTRY);
                apply_desktop_icons(on);
            }
            Message::Supported { cpu, vram } => {
                self.cpu = cpu;
                self.vram = vram;
            }
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, ui: &Ui) -> View<Shown> {
        let windows = |field, key, title: &str, subtitle: &str| {
            config::switch::<groups::Windows>(field, key, tr!(title), tr!(subtitle))
        };
        let device = |field, key, title: &str, subtitle: &str| {
            config::switch::<groups::DeviceSettings>(field, key, tr!(title), tr!(subtitle))
        };
        let mut groups = vec![
            group(
                tr!("windows"),
                "",
                [
                    windows(
                        |windows| &mut windows.cascade_windows,
                        "cascade-windows",
                        "Cascade New Windows",
                        "Each opens a step down and across from the last, rather than in the middle",
                    ),
                    windows(
                        |windows| &mut windows.resize_with_right_button,
                        "resize-with-right-button",
                        "Resize with Right Button",
                        "Super and the right button resize a window; otherwise the middle button does",
                    ),
                    windows(
                        |windows| &mut windows.edge_tiling,
                        "edge-tiling",
                        "Tile at Screen Edges",
                        "A window dropped at a side covers half the screen, at a corner a quarter, at the top all of it",
                    ),
                    gaps_row(ui),
                    windows(
                        |windows| &mut windows.snap_layouts,
                        "snap-layouts",
                        "Snap Layouts",
                        "Resting on a maximize button offers halves, thirds and quarters",
                    ),
                    windows(
                        |windows| &mut windows.swallow_terminals,
                        "swallow-terminals",
                        "Open in the Terminal's Place",
                        "A window opened from a terminal hides it and takes its place until it closes",
                    ),
                ],
            )
            .key("windows"),
            group(
                tr!("overview"),
                "",
                [
                    windows(
                        |windows| &mut windows.hot_corner,
                        "hot-corner",
                        "Hot Corner",
                        "Pushing the pointer into the top left corner opens the overview",
                    ),
                    windows(
                        |windows| &mut windows.overview_hides_top_bar,
                        "overview-hides-top-bar",
                        "Hide the Top Bar",
                        "While the overview is open",
                    ),
                    windows(
                        |windows| &mut windows.overview_hides_dock,
                        "overview-hides-dock",
                        "Hide the Dock",
                        "While the overview is open",
                    ),
                    device(
                        |device| &mut device.bottom_edge_gestures,
                        "bottom-edge-gestures",
                        "One Finger from the Bottom",
                        "On a touchscreen, up and held opens the overview and along the edge goes between workspaces, as three fingers do",
                    ),
                ],
            )
            .key("overview"),
            group(
                tr!("screenshots"),
                "",
                [
                    folder_row(Folder::Screenshots, &tr!("save-to-the-pictures-folder")),
                    config::choices::<groups::Screenshots, _>(
                        |screenshots| &mut screenshots.compression,
                        "screenshot-compression",
                        tr!("compression"),
                        tr!("fast-saves-at-once-in-larger"),
                        vec![
                            (groups::Compression::Fast, tr!("fast")),
                            (groups::Compression::Small, tr!("small-files")),
                        ],
                    ),
                ],
            )
            .key("screenshots"),
            group(
                tr!("screen-recordings"),
                "",
                [
                    folder_row(Folder::Recordings, &tr!("save-to-the-videos-folder")),
                    config::choices::<groups::Screenshots, _>(
                        |screenshots| &mut screenshots.recording_quality,
                        "recording-quality",
                        tr!("quality"),
                        tr!("high-keeps-fine-detail-in-larger"),
                        vec![
                            (groups::RecordingQuality::Standard, tr!("standard")),
                            (groups::RecordingQuality::High, tr!("high")),
                        ],
                    ),
                ],
            )
            .key("recordings"),
        ];
        let speed = |field, key, title: &str, subtitle: &str| {
            config::switch::<groups::Performance>(field, key, tr!(title), tr!(subtitle))
        };
        let mut performance = vec![speed(
            |performance| &mut performance.overlay,
            "performance-overlay",
            "Frame Rate and Delays",
            "Frames a second, drawing time and input delay in a corner of every display",
        )];
        if self.cpu {
            performance.push(speed(
                |performance| &mut performance.cpu_for_focused_app,
                "cpu-for-focused-app",
                "Prioritize CPU for the Focused App",
                "When the CPU is fully busy, background apps wait longer",
            ));
        }
        if self.vram {
            performance.push(speed(
                |performance| &mut performance.vram_for_focused_app,
                "vram-for-focused-app",
                "Prioritize VRAM for the Focused App",
                "When VRAM runs out, background apps are moved to system memory first",
            ));
        }
        groups.push(group(tr!("performance"), "", performance).key("performance"));
        if self.desktop_icons_available {
            let icons = self.desktop_icons_on;
            let overview_icons = config::switch::<groups::Windows>(
                |windows| &mut windows.overview_shows_desktop_icons,
                "overview-shows-desktop-icons",
                tr!("icons-in-the-overview"),
                tr!("the-desktops-icons-stay-on-the-workspaces"),
            );
            let overview_icons = if icons {
                overview_icons
            } else {
                overview_icons.enabled(false).opacity(DISABLED)
            };
            groups.push(
                group(
                    tr!("desktop"),
                    "",
                    [
                        switch_row(
                            tr!("icons-on-the-desktop"),
                            icons,
                            Shown::Behaviour(Message::DesktopIcons(!icons)),
                        )
                        .subtitle(tr!("the-files-of-the-desktop-folder-and"))
                        .key("desktop-icons")
                        .into(),
                        overview_icons,
                    ],
                )
                .key("desktop"),
            );
        }
        groups.push(
            group(
                tr!("keyboard"),
                "",
                [device(
                    |device| &mut device.num_lock_at_start,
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

fn program_in_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|directory| {
            directory
                .join(program)
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    })
}

fn apply_desktop_icons(on: bool) {
    meridian_loop::spawn(async move {
        if on {
            if let Err(error) =
                meridian_control::ask_json::<serde_json::Value>(&["spawn", "spiral-desktop"]).await
            {
                tracing::warn!("cannot start {DESKTOP_ICONS_PROGRAM}: {error}");
            }
            return;
        }
        let Ok(bus) = meridian_loop::bus::session().await else {
            return;
        };
        let path = meridian_desktop::launch::object_path(DESKTOP_ICONS_APP_ID);
        let Ok(proxy) = zbus::proxy::Builder::<zbus::Proxy<'_>>::new(&bus)
            .destination(DESKTOP_ICONS_APP_ID)
            .and_then(|builder| builder.path(path))
            .and_then(|builder| builder.interface("org.freedesktop.Application"))
            .map(|builder| builder.cache_properties(zbus::proxy::CacheProperties::No))
        else {
            return;
        };
        let Ok(proxy) = proxy.build().await else {
            return;
        };
        let arguments = (
            "quit",
            Vec::<OwnedValue>::new(),
            HashMap::<String, OwnedValue>::new(),
        );
        let _ = proxy
            .call_with_flags::<_, _, ()>(
                "ActivateAction",
                MethodFlags::NoAutoStart.into(),
                &arguments,
            )
            .await;
    });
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
    list_row(tr!("save-folder"))
        .subtitle(shown_folder(&chosen, folder))
        .suffixes(reset)
        .on_press(Shown::Behaviour(Message::Choose(folder)))
        .key(folder.key())
        .into()
}

fn choose_folder(folder: Folder) {
    meridian_loop::spawn(async move {
        let chosen = files::open(Asked {
            title: &tr!("choose-a-folder"),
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
                    config::change::<groups::Screenshots>(move |screenshots| {
                        *field(screenshots) = path;
                    });
                }
            }
            Err(error) => tracing::warn!("no folder was chosen: {error}"),
        }
    });
}

fn shown_folder(chosen: &str, folder: Folder) -> String {
    let path = if chosen.is_empty() {
        let (within, named) = folder.within();
        user::folder(within)
            .unwrap_or_else(meridian_dirs::home)
            .join(named)
    } else {
        chosen.into()
    };
    match path.strip_prefix(meridian_dirs::home()) {
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_in_home_is_shown_from_it() {
        let chosen = meridian_dirs::home().join("Clips");
        assert_eq!(
            shown_folder(&chosen.display().to_string(), Folder::Recordings),
            "~/Clips"
        );
        assert_eq!(shown_folder("/srv/clips", Folder::Recordings), "/srv/clips");
    }
}
