//! Tiles the user makes, which run commands: a button runs one, a toggle
//! one to switch on and another to switch off, and a third tells whether
//! it is on. That one runs as the card opens and after each switch; it is
//! on while it exits with 0, and the first line it prints shows under the
//! title. A toggle with none stays as it was last switched.

use std::{
    cell::{Cell, RefCell},
    ffi::OsStr,
    rc::{Rc, Weak},
    time::Duration,
};

use adw::prelude::*;

use super::{ControlCenter, grid::Item, layout::Size, parts::plain_tile};
use crate::{apps, motion, symbol};

const SCHEMA: &str = "org.meridian.control-center";
const KEY: &str = "custom-tiles";
/// How the ids of custom tiles start in the layout.
pub const PREFIX: &str = "custom:";
const DEFAULT_ICON: &str = "utilities-terminal-symbolic";
/// How long a check has to tell, before it is stopped.
const CHECK_TIME: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Kept {
    id: String,
    title: String,
    icon: String,
    toggle: bool,
    command: String,
    off_command: String,
    check: String,
}

type KeptTuple = (String, String, String, String, String, String, String);

impl Kept {
    fn from_tuple((id, title, icon, kind, command, off_command, check): KeptTuple) -> Self {
        Self {
            id,
            title,
            icon,
            toggle: kind == "toggle",
            command,
            off_command,
            check,
        }
    }

    fn item_id(&self) -> String {
        format!("{PREFIX}{}", self.id)
    }

    fn icon(&self) -> &str {
        if self.icon.is_empty() {
            DEFAULT_ICON
        } else {
            &self.icon
        }
    }
}

struct Tile {
    kept: Kept,
    button: gtk::Button,
    subtitle: gtk::Label,
    following: Cell<bool>,
    checking: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Tile {
    fn toggle(&self) -> Option<&gtk::ToggleButton> {
        self.button.downcast_ref()
    }

    fn show_on(&self, on: bool) {
        if let Some(toggle) = self.toggle() {
            self.following.set(true);
            toggle.set_active(on);
            self.following.set(false);
        }
    }

    fn check(self: &Rc<Self>) {
        if self.kept.check.is_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        let command = self.kept.check.clone();
        let checking = glib::spawn_future_local(async move {
            let told = check(&command).await;
            if let (Some(tile), Some((on, line))) = (weak.upgrade(), told) {
                tile.show_on(on);
                tile.subtitle.set_text(&line);
            }
        });
        if let Some(before) = self.checking.replace(Some(checking)) {
            before.abort();
        }
    }
}

impl Drop for Tile {
    fn drop(&mut self) {
        if let Some(checking) = self.checking.take() {
            checking.abort();
        }
    }
}

async fn check(command: &str) -> Option<(bool, String)> {
    let process = gio::Subprocess::newv(
        &[OsStr::new("sh"), OsStr::new("-c"), OsStr::new(command)],
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    )
    .inspect_err(|error| tracing::warn!("cannot run {command:?}: {error}"))
    .ok()?;
    let finished = glib::future_with_timeout(CHECK_TIME, async {
        let (output, _) = process.communicate_utf8_future(None).await?;
        process.wait_future().await?;
        Ok::<_, glib::Error>(output)
    })
    .await;
    match finished {
        Ok(Ok(output)) => {
            let line = output
                .as_deref()
                .and_then(|output| output.lines().next())
                .unwrap_or_default()
                .trim()
                .to_owned();
            Some((process.is_successful(), line))
        }
        Ok(Err(error)) => {
            tracing::warn!("cannot hear from {command:?}: {error}");
            None
        }
        Err(_) => {
            tracing::warn!("{command:?} took too long to tell, stopped");
            process.force_exit();
            None
        }
    }
}

fn run(command: &str, ended: impl FnOnce() + 'static) {
    let started = gio::Subprocess::newv(
        &[OsStr::new("sh"), OsStr::new("-c"), OsStr::new(command)],
        gio::SubprocessFlags::NONE,
    );
    let process = match started {
        Ok(process) => process,
        Err(error) => {
            tracing::warn!("cannot run {command:?}: {error}");
            return;
        }
    };
    if let Some(pid) = process
        .identifier()
        .and_then(|pid| pid.as_str().parse::<u32>().ok())
    {
        glib::spawn_future_local(apps::put_in_scope("control-center-tile".to_owned(), pid));
    }
    glib::spawn_future_local(async move {
        let _ = process.wait_future().await;
        ended();
    });
}

pub struct Custom {
    center: Weak<ControlCenter>,
    settings: Option<gio::Settings>,
    tiles: RefCell<Vec<Rc<Tile>>>,
}

impl Custom {
    pub fn new(center: &Rc<ControlCenter>) -> Rc<Self> {
        let custom = Rc::new(Self {
            center: Rc::downgrade(center),
            settings: motion::settings_if_installed(SCHEMA),
            tiles: RefCell::default(),
        });
        if let Some(settings) = &custom.settings {
            let weak = Rc::downgrade(&custom);
            settings.connect_changed(Some(KEY), move |_, _| {
                if let Some(custom) = weak.upgrade() {
                    custom.show();
                }
            });
        }
        custom.show();
        custom
    }

    fn kept(&self) -> Vec<Kept> {
        self.settings.as_ref().map_or_else(Vec::new, |settings| {
            settings
                .get::<Vec<KeptTuple>>(KEY)
                .into_iter()
                .map(Kept::from_tuple)
                .collect()
        })
    }

    fn show(&self) {
        let Some(center) = self.center.upgrade() else {
            return;
        };
        let kept = self.kept();
        let mut tiles = self.tiles.borrow_mut();
        tiles.retain(|tile| {
            let same = kept.contains(&tile.kept);
            if !same {
                center.grid.forget(&tile.kept.item_id());
            }
            same
        });
        for wanted in kept {
            if tiles.iter().any(|tile| tile.kept == wanted) {
                continue;
            }
            let tile = make(&center, wanted);
            tile.check();
            tiles.push(tile);
        }
    }

    /// Runs every tile's check.
    pub fn check_all(&self) {
        for tile in self.tiles.borrow().iter() {
            tile.check();
        }
    }
}

fn make(center: &Rc<ControlCenter>, kept: Kept) -> Rc<Tile> {
    let button: gtk::Button = if kept.toggle {
        gtk::ToggleButton::new().upcast()
    } else {
        gtk::Button::new()
    };
    let (sized, subtitle) = plain_tile(&button, &symbol::new(Some(kept.icon())), &kept.title);
    let tile = Rc::new(Tile {
        kept,
        button: button.clone(),
        subtitle,
        following: Cell::new(false),
        checking: RefCell::default(),
    });
    if let Some(toggle) = tile.toggle() {
        let weak = Rc::downgrade(&tile);
        toggle.connect_toggled(move |toggle| {
            let Some(tile) = weak.upgrade() else {
                return;
            };
            if tile.following.get() {
                return;
            }
            let kept = &tile.kept;
            let command = if toggle.is_active() || kept.off_command.is_empty() {
                &kept.command
            } else {
                &kept.off_command
            };
            let weak = Rc::downgrade(&tile);
            run(command, move || {
                if let Some(tile) = weak.upgrade() {
                    tile.check();
                }
            });
        });
    } else {
        let weak = Rc::downgrade(&tile);
        let close = Rc::downgrade(center);
        button.connect_clicked(move |_| {
            if let Some(tile) = weak.upgrade() {
                run(&tile.kept.command, || ());
            }
            if let Some(center) = close.upgrade() {
                center.close();
            }
        });
    }
    center.add_item(
        Item::new(
            &tile.kept.item_id(),
            (&tile.kept.title, tile.kept.icon()),
            &[Size::Small, Size::Medium],
            &button,
            sized,
        ),
        Some("control-center"),
    );
    tile
}
