//! The applets that come with the bar, each made for a place in a lane as
//! the layout has it.

use std::rc::Rc;

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use super::{
    calendar::Calendar, layout::KeyboardLayout, privacy::Privacy, tray::Tray, workspaces::Dots,
};
use crate::{
    Shell,
    control_center::ControlCenter,
    menu::{self, Opens},
    now_playing::{Look, NowPlaying, Size},
    program::PanelButton,
    search_card,
    system_monitor::PanelMonitor,
    wayland::Window,
};

pub enum Applet {
    Search(gtk::Button),
    Workspaces(Rc<Dots>),
    Window(FocusedWindow),
    Clock(Clock),
    Privacy(Rc<Privacy>),
    KeyboardLayout(Rc<KeyboardLayout>),
    Tray(Rc<Tray>),
    ControlCenter(Rc<ControlCenter>),
    SystemMonitor(Rc<PanelMonitor>),
    NowPlaying(Rc<PanelNowPlaying>),
    /// One of the applets that are programs.
    Program(Rc<PanelButton>),
}

impl Applet {
    pub fn widget(&self) -> gtk::Widget {
        match self {
            Self::Search(button) => button.clone().upcast(),
            Self::Workspaces(dots) => dots.widget.clone().upcast(),
            Self::Window(window) => window.button.clone().upcast(),
            Self::Clock(clock) => clock.button.clone().upcast(),
            Self::Privacy(privacy) => privacy.widget.clone().upcast(),
            Self::KeyboardLayout(layout) => layout.widget.clone().upcast(),
            Self::Tray(tray) => tray.widget.clone().upcast(),
            Self::ControlCenter(center) => center.button.clone().upcast(),
            Self::SystemMonitor(monitor) => monitor.button.clone().upcast(),
            Self::NowPlaying(playing) => playing.button.clone().upcast(),
            Self::Program(program) => program.button.clone().upcast(),
        }
    }

    /// As wide as the applet, to go before it at the start of the middle
    /// lane and keep what is in the middle there.
    pub fn balance(&self) -> Option<gtk::Widget> {
        match self {
            Self::Privacy(privacy) => Some(privacy.balance.clone().upcast()),
            _ => None,
        }
    }
}

/// The magnifier that opens Search and closes it.
pub fn search() -> gtk::Button {
    gtk::Button::builder()
        .icon_name("system-search-symbolic")
        .tooltip_text(gettext("Search"))
        .action_name(format!("app.{}", search_card::ACTION))
        .css_classes(["panel-search"])
        .build()
}

/// The focused window's app, whose menu it opens.
pub struct FocusedWindow {
    button: gtk::MenuButton,
    icon: gtk::Image,
    name: gtk::Label,
}

impl FocusedWindow {
    pub fn new() -> Self {
        let icon = gtk::Image::new();
        let name = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(48)
            .build();
        // A child rather than a label, which would come with an arrow.
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&icon);
        content.append(&name);
        let button = gtk::MenuButton::builder()
            .has_frame(false)
            .child(&content)
            .css_classes(["panel-app"])
            .visible(false)
            .build();
        Self { button, icon, name }
    }

    /// Shows `focused`, named as `label` says ("title", "app-name" or
    /// "none"), its icon shown or not; hidden while no window has the focus.
    pub fn show(&self, shell: &Rc<Shell>, focused: Option<&Window>, label: &str, with_icon: bool) {
        let Some(window) = focused else {
            self.button.set_visible(false);
            return;
        };
        let app = shell.apps.for_app_id(&window.app_id);
        let name = app.as_ref().map_or_else(
            || {
                if window.app_id.is_empty() {
                    window.title.clone()
                } else {
                    window.app_id.clone()
                }
            },
            |app| gio::prelude::AppInfoExt::name(app).to_string(),
        );
        self.name.set_text(if label == "title" {
            &window.title
        } else {
            &name
        });
        self.name.set_visible(label != "none");
        // The installed app's icon first, as the dock shows it.
        if let Some(icon) = app.as_ref().and_then(gio::prelude::AppInfoExt::icon) {
            self.icon.set_from_gicon(&icon);
        } else if let Some(image) = &window.icon_image {
            self.icon.set_paintable(Some(image));
        } else {
            self.icon.set_icon_name(Some(
                window
                    .icon_name
                    .as_deref()
                    .unwrap_or("application-x-executable"),
            ));
        }
        self.icon.set_visible(with_icon);
        let menu = gio::Menu::new();
        if app.is_some() {
            menu.append(Some(&gettext("New Window")), Some("app.new-window"));
        }
        menu.append(
            Some(&gettext_f("Quit {app}", &[("app", &name)])),
            Some("app.quit-app"),
        );
        self.button.set_menu_model(Some(&menu));
        if let Some(popover) = self.button.popover() {
            menu::dress(shell, &popover, Opens::Downward);
        }
        self.button.set_visible(true);
    }
}

/// Now Playing on the panel: its pill, opening its card; a middle click
/// plays or pauses.
pub struct PanelNowPlaying {
    pub button: gtk::MenuButton,
    pub now_playing: Rc<NowPlaying>,
}

impl PanelNowPlaying {
    pub fn new(shell: &Rc<Shell>, look: Look) -> Rc<Self> {
        let now_playing = NowPlaying::new(shell, Size::Bar, look, Opens::Downward);
        now_playing.pill.set_height(24);
        let button = gtk::MenuButton::builder()
            .has_frame(false)
            .child(&now_playing.pill.widget)
            .popover(&now_playing.popover)
            .css_classes(["panel-now-playing"])
            .build();
        // Hidden with its pill.
        now_playing
            .pill
            .widget
            .bind_property("visible", &button, "visible")
            .sync_create()
            .build();
        let middle = gtk::GestureClick::builder()
            .button(gtk::gdk::BUTTON_MIDDLE)
            .build();
        let weak = Rc::downgrade(&now_playing);
        middle.connect_pressed(move |gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let Some(now_playing) = weak.upgrade() {
                now_playing.play_pause();
            }
        });
        button.add_controller(middle);
        Rc::new(Self {
            button,
            now_playing,
        })
    }
}

/// The time, and the calendar under it.
pub struct Clock {
    button: gtk::MenuButton,
    time: gtk::Label,
    calendar: Rc<Calendar>,
}

impl Clock {
    pub fn new(shell: &Rc<Shell>, settings: Option<&gio::Settings>) -> Self {
        let time = gtk::Label::new(None);
        let calendar = Calendar::new(shell, settings);
        let button = gtk::MenuButton::builder()
            .has_frame(false)
            .child(&time)
            .popover(&calendar.popover)
            .build();
        Self {
            button,
            time,
            calendar,
        }
    }

    /// Shows `text` as the time it is at `now`.
    pub fn tick(&self, text: &str, now: &glib::DateTime) {
        self.time.set_text(text);
        self.calendar.tick(now);
    }
}
