//! The applets that come with the bar, each made for a place in a lane as
//! the layout has it.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use super::{
    calendar::Calendar, layout::KeyboardLayout, on_screen_keyboard::OnScreenKeyboard,
    privacy::Privacy, tray::Tray, workspaces::Dots,
};
use crate::{
    Shell,
    control_center::{ControlCenter, parts::set_class},
    menu::{self, Opens},
    now_playing::{self, Look, NowPlaying, Size},
    program::PanelButton,
    screenshot::{Following, Screenshots},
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
    OnScreenKeyboard(Rc<OnScreenKeyboard>),
    Tray(Rc<Tray>),
    ControlCenter(Rc<ControlCenter>),
    SystemMonitor(Rc<PanelMonitor>),
    NowPlaying(Rc<PanelNowPlaying>),
    Record(Rc<Record>),
    Clipboard(gtk::Button),
    /// Keep Awake and Do Not Disturb.
    Toggle(gtk::ToggleButton),
    /// One of the applets that are programs.
    Program(Rc<PanelButton>),
}

impl Applet {
    pub fn widget(&self) -> gtk::Widget {
        match self {
            Self::Search(button) | Self::Clipboard(button) => button.clone().upcast(),
            Self::Workspaces(dots) => dots.widget.clone().upcast(),
            Self::Window(window) => window.button.clone().upcast(),
            Self::Clock(clock) => clock.button.clone().upcast(),
            Self::Privacy(privacy) => privacy.widget.clone().upcast(),
            Self::KeyboardLayout(layout) => layout.widget.clone().upcast(),
            Self::OnScreenKeyboard(keyboard) => keyboard.button.clone().upcast(),
            Self::Tray(tray) => tray.widget.clone().upcast(),
            Self::ControlCenter(center) => center.button.clone().upcast(),
            Self::SystemMonitor(monitor) => monitor.button.clone().upcast(),
            Self::NowPlaying(playing) => playing.button.clone().upcast(),
            Self::Record(record) => record.button.clone().upcast(),
            Self::Toggle(toggle) => toggle.clone().upcast(),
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
        } else if let Some(pixels) = &window.icon_pixels {
            self.icon.set_paintable(texture_of(pixels).as_ref());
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

/// Records the screen: opens the screenshot tool set to record, and while
/// a recording is made shows how long it has run, and stops it.
pub struct Record {
    pub button: gtk::Button,
    time: gtk::Label,
    timer: RefCell<Option<glib::SourceId>>,
    following: RefCell<Option<Following>>,
}

impl Record {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let time = gtk::Label::builder()
            .visible(false)
            .css_classes(["record-time"])
            .build();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&gtk::Image::from_icon_name("media-record-symbolic"));
        content.append(&time);
        let button = gtk::Button::builder()
            .child(&content)
            .css_classes(["panel-program", "panel-record"])
            .build();
        let record = Rc::new(Self {
            button,
            time,
            timer: RefCell::default(),
            following: RefCell::default(),
        });
        let screenshots = Rc::downgrade(&shell.screenshots);
        record.button.connect_clicked(move |_| {
            if let Some(screenshots) = screenshots.upgrade() {
                if screenshots.recording() {
                    screenshots.stop_recording();
                } else {
                    screenshots.open_to_record();
                }
            }
        });
        let (weak, screenshots) = (Rc::downgrade(&record), Rc::downgrade(&shell.screenshots));
        let following = shell.screenshots.follow_recording(move |_| {
            if let (Some(record), Some(screenshots)) = (weak.upgrade(), screenshots.upgrade()) {
                record.show(&screenshots);
            }
        });
        record.following.replace(Some(following));
        record.show(&shell.screenshots);
        record
    }

    fn show(self: &Rc<Self>, screenshots: &Rc<Screenshots>) {
        let recording = screenshots.recording();
        set_class(&self.button, "recording", recording);
        self.time.set_visible(recording);
        self.button.set_tooltip_text(Some(&if recording {
            gettext("Stop Recording")
        } else {
            gettext("Record the Screen")
        }));
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        if !recording {
            return;
        }
        let (weak, screenshots) = (Rc::downgrade(self), Rc::downgrade(screenshots));
        let tick = move || {
            let (Some(record), Some(screenshots)) = (weak.upgrade(), screenshots.upgrade()) else {
                return glib::ControlFlow::Break;
            };
            record
                .time
                .set_text(&now_playing::time(screenshots.recorded_for().unwrap_or(0)));
            glib::ControlFlow::Continue
        };
        tick();
        self.timer
            .replace(Some(glib::timeout_add_seconds_local(1, tick)));
    }
}

/// Opens what was copied, to paste again.
pub fn clipboard() -> gtk::Button {
    gtk::Button::builder()
        .icon_name("edit-paste-symbolic")
        .tooltip_text(gettext("Clipboard"))
        .action_name("app.clipboard-history")
        .css_classes(["panel-program"])
        .build()
}

/// On the bar, a toggle of the Control Center's: on and off with it, and
/// shown while it is; `on_icon` shows while it is on.
pub fn toggle(
    shared: &gtk::ToggleButton,
    icon: &str,
    on_icon: &str,
    tooltip: &str,
) -> gtk::ToggleButton {
    let toggle = gtk::ToggleButton::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .css_classes(["panel-program", "panel-toggle"])
        .build();
    shared
        .bind_property("active", &toggle, "active")
        .bidirectional()
        .sync_create()
        .build();
    shared
        .bind_property("visible", &toggle, "visible")
        .sync_create()
        .build();
    let (icon, on_icon) = (icon.to_owned(), on_icon.to_owned());
    let show = move |toggle: &gtk::ToggleButton| {
        toggle.set_icon_name(if toggle.is_active() { &on_icon } else { &icon });
    };
    show(&toggle);
    toggle.connect_toggled(show);
    toggle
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

fn texture_of(pixels: &crate::wayland::Pixels) -> Option<gtk::gdk::Texture> {
    let texture = gtk::gdk::MemoryTexture::new(
        i32::try_from(pixels.width).ok()?,
        i32::try_from(pixels.height).ok()?,
        gtk::gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &glib::Bytes::from(&pixels.bytes),
        pixels.stride as usize,
    );
    Some(texture.upcast())
}
