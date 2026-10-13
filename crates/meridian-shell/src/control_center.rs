//! The status icons at the end of the top bar and the card they open: the
//! battery and the power menu, then the controls, put as the user lays them
//! out: tiles for the connections, what is playing, the dark style, keeping
//! the screen on, the power mode and Do Not Disturb, night light and the
//! displays' brightness, one slider for all or one each, and the volume;
//! the notifications last. The
//! brightness and the volume come from meridian-daemon, the power mode from
//! power-profiles-daemon and the battery from `UPower`, all over D-Bus; each
//! part is left out while its service is missing. A tile or a button can
//! open a page of its own in place of the card: what is shown fades out,
//! the card takes the page's size, and the page fades in.

pub(crate) mod alerts;
mod bluetooth;
pub(crate) mod bus;
mod custom;
mod edit_buttons;
mod grid;
mod hdr;
mod layout;
pub mod media;
mod network;
mod notifications;
mod osd;
pub mod parts;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gdk_wayland::prelude::*;
use wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1;

use self::{
    bluetooth::Bluetooth,
    custom::Custom,
    edit_buttons::EditButtons,
    grid::{Grid, Item},
    layout::Size,
    media::{Media, Song},
    network::Network,
    notifications::Notifications,
    osd::Osd,
    parts::{
        Page, STEP, Tile, circle_button, connect_held, plain_tile, set_class, slider,
        slider_button, slider_card, with_louder_part,
    },
};
use crate::{
    Shell, apps, menu,
    motion::{self, Spring},
    reveal::Reveal,
    slide::{Pose, Slide},
    symbol,
    uncovering::Uncovering,
};
use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::{gettext, gettext_f, gettext_noop};

const STYLE: &str = include_str!("control_center/control_center.css");
const KEY_ACTIONS: &[&str] = &[
    "volume-up",
    "volume-down",
    "volume-mute",
    "mic-mute",
    "brightness-up",
    "brightness-down",
    "play-pause",
    "next-track",
    "previous-track",
];
const BRIGHTNESS_OSD: &str = "brightness-osd";
const KEY_HOLD_USEC: i64 = 1_000_000;
const MENU_FADE: Spring = Spring::SWIFT;
const PAGE_FOLDED: f64 = 0.9;

const PROFILES: &[(&str, &str, &str)] = &[
    (
        "power-saver",
        gettext_noop("Power Saver"),
        "power-profile-power-saver-symbolic",
    ),
    (
        "balanced",
        gettext_noop("Balanced"),
        "power-profile-balanced-symbolic",
    ),
    (
        "performance",
        gettext_noop("Performance"),
        "power-profile-performance-symbolic",
    ),
];

const POWER_MODE_ICON: &str = "power-profile-balanced-symbolic";
const BUTTON_SIZES: &[Size] = &[Size::Small, Size::Medium];

const LOUDER: f64 = 1.5;

fn volume_icon(level: f64, silent: bool) -> &'static str {
    if silent {
        "audio-volume-muted-symbolic"
    } else if level < 0.34 {
        "audio-volume-low-symbolic"
    } else if level < 0.67 {
        "audio-volume-medium-symbolic"
    } else if level <= 1.0 {
        "audio-volume-high-symbolic"
    } else {
        "audio-volume-overamplified-symbolic"
    }
}

#[derive(Default)]
struct Services {
    audio: Option<gio::DBusProxy>,
    privacy: Option<gio::DBusProxy>,
    backlight: Option<gio::DBusProxy>,
    power: Option<gio::DBusProxy>,
    profiles: Option<gio::DBusProxy>,
}

#[derive(Default)]
struct KeyStep {
    level: f64,
    at: i64,
    known: Vec<f64>,
}

pub struct ControlCenter {
    shell: Rc<Shell>,
    application: adw::Application,
    pub button: gtk::MenuButton,
    popover: gtk::Popover,
    frame: gtk::Box,
    card: gtk::Box,
    uncovering: Uncovering,
    pages: gtk::Stack,
    page_from: Cell<(f64, f64)>,
    indicators: gtk::Box,
    last_indicator: RefCell<Option<gtk::Widget>>,
    battery_indicator: gtk::Box,
    battery_icon: symbol::Symbol,
    battery_level: gtk::Label,
    battery_pill: gtk::Label,
    volume_indicator: symbol::Symbol,
    grid: Rc<Grid>,
    edit: gtk::ToggleButton,
    edit_buttons: Rc<EditButtons>,
    gallery: Page,
    dark_style: gtk::ToggleButton,
    keep_awake: gtk::ToggleButton,
    power_mode: gtk::Button,
    power_mode_icon: symbol::Symbol,
    do_not_disturb: gtk::ToggleButton,
    microphone: gtk::ToggleButton,
    display: gtk::Box,
    brightness: gtk::Scale,
    brightness_row: gtk::Box,
    each_display: gtk::Box,
    display_sliders: RefCell<Vec<(String, gtk::Scale)>>,
    sound: gtk::Box,
    mute: gtk::Button,
    volume: gtk::Scale,
    outputs_button: gtk::Button,
    input_row: Reveal,
    input_mute: gtk::Button,
    input_volume: gtk::Scale,
    inputs_button: gtk::Button,
    power_page: Page,
    outputs: Page,
    inputs: Page,
    notification_section: Reveal,
    media_tile: gtk::Box,
    services: RefCell<Services>,
    interface: Option<gio::Settings>,
    notification_settings: Option<gio::Settings>,
    sound_settings: Option<gio::Settings>,
    display_settings: Option<gio::Settings>,
    inhibitor: RefCell<Option<ZwpIdleInhibitorV1>>,
    /// Set while a slider is moved to follow what it sets, so that it does
    /// not set it again.
    following: Cell<bool>,
    key_volume: RefCell<KeyStep>,
    key_brightness: RefCell<KeyStep>,
    unfold: motion::Unfold,
    after_close: RefCell<Option<Box<dyn FnOnce()>>>,
    starting: RefCell<Vec<glib::JoinHandle<()>>>,
    media: RefCell<Option<Rc<Media>>>,
    osd: RefCell<Option<Rc<Osd>>>,
    notifications: RefCell<Option<Rc<Notifications>>>,
    network: RefCell<Option<Rc<Network>>>,
    bluetooth: RefCell<Option<Rc<Bluetooth>>>,
    custom: RefCell<Option<Rc<Custom>>>,
    hdr: Option<Rc<hdr::Hdr>>,
}

impl ControlCenter {
    /// The card of the button placed on a bar. The app actions
    /// app.settings, app.lock, app.suspend, app.restart, app.power-off and
    /// app.log-out run what its buttons say.
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let (display, brightness_row) = slider_card(&gettext("Display"));
        let (sound, sound_row) = slider_card(&gettext("Sound"));
        let (card, uncovering, pages, unfold) = card_parts();
        let center = Rc::new(Self {
            shell: Rc::clone(shell),
            application: application.clone(),
            button: gtk::MenuButton::builder()
                .has_frame(false)
                .tooltip_text(gettext("Control Center"))
                .build(),
            popover: gtk::Popover::builder()
                .css_classes(["shell-menu"])
                .has_arrow(false)
                .build(),
            frame: gtk::Box::new(gtk::Orientation::Vertical, 0),
            card,
            uncovering,
            pages,
            page_from: Cell::default(),
            indicators: gtk::Box::new(gtk::Orientation::Horizontal, 8),
            last_indicator: RefCell::default(),
            battery_indicator: gtk::Box::builder().spacing(4).visible(false).build(),
            battery_icon: symbol::new(None),
            battery_level: gtk::Label::new(None),
            battery_pill: gtk::Label::builder()
                .css_classes(["battery"])
                .valign(gtk::Align::Center)
                .visible(false)
                .build(),
            volume_indicator: symbol::new(None),
            grid: controls(&shell.glass),
            edit: gtk::ToggleButton::builder()
                .icon_name("document-edit-symbolic")
                .css_classes(["circle", "sinks"])
                .tooltip_text(gettext("Edit Controls"))
                .valign(gtk::Align::Center)
                .build(),
            edit_buttons: EditButtons::new(),
            gallery: Page::new(&gettext("Add Controls"), false),
            dark_style: gtk::ToggleButton::new(),
            keep_awake: gtk::ToggleButton::new(),
            power_mode: gtk::Button::builder().visible(false).build(),
            power_mode_icon: symbol::new(Some(POWER_MODE_ICON)),
            do_not_disturb: gtk::ToggleButton::new(),
            microphone: gtk::ToggleButton::new(),
            display,
            brightness: slider(&gettext("Brightness")),
            brightness_row: brightness_row.clone(),
            each_display: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(2)
                .visible(false)
                .build(),
            display_sliders: RefCell::default(),
            sound,
            mute: slider_button("audio-volume-high-symbolic", &gettext("Mute")),
            volume: slider(&gettext("Volume")),
            outputs_button: slider_button("audio-speakers-symbolic", &gettext("Sound Output")),
            input_row: Reveal::new(gtk::Orientation::Vertical),
            input_mute: slider_button("audio-input-microphone-symbolic", &gettext("Mute")),
            input_volume: slider(&gettext("Microphone")),
            inputs_button: slider_button(
                "audio-input-microphone-symbolic",
                &gettext("Sound Input"),
            ),
            power_page: Page::new(&gettext("Power"), false),
            outputs: Page::new(&gettext("Sound Output"), false),
            inputs: Page::new(&gettext("Sound Input"), false),
            notification_section: Reveal::new(gtk::Orientation::Vertical),
            media_tile: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .css_classes(["media"])
                // As tall as the tiles beside it, whatever its content
                // would like.
                .vexpand(false)
                .build(),
            services: RefCell::default(),
            interface: motion::settings_if_installed("org.gnome.desktop.interface"),
            notification_settings: motion::settings_if_installed("org.gnome.desktop.notifications"),
            sound_settings: motion::settings_if_installed("org.meridian.sound"),
            display_settings: motion::settings_if_installed("org.meridian.displays"),
            inhibitor: RefCell::default(),
            following: Cell::new(false),
            key_volume: RefCell::default(),
            key_brightness: RefCell::default(),
            unfold,
            after_close: RefCell::default(),
            starting: RefCell::default(),
            media: RefCell::default(),
            osd: RefCell::default(),
            notifications: RefCell::default(),
            network: RefCell::default(),
            bluetooth: RefCell::default(),
            custom: RefCell::default(),
            hdr: hdr::Hdr::new(),
        });
        center.build(&brightness_row, &sound_row);
        center.start();
        center
    }

    fn start(self: &Rc<Self>) {
        self.follow_popover();
        self.follow_settings();
        self.add_key_actions();
        let weak = Rc::downgrade(self);
        self.media.replace(Some(Media::new(
            &self.shell.media,
            &self.media_tile,
            self.closer(),
            move |playing, song| {
                let Some(center) = weak.upgrade() else {
                    return;
                };
                match song {
                    Song::Plays => center.show_song(playing),
                    Song::Covered => {
                        if let Some(osd) = center.osd.borrow().as_ref() {
                            osd.show_cover_of(playing);
                        }
                    }
                }
            },
        )));
        let weak = Rc::downgrade(self);
        self.add_item(
            Item::new(
                "media",
                (&gettext("Media"), "audio-x-generic-symbolic"),
                &[Size::Large, Size::Wide],
                &self.media_tile,
                move |size| {
                    if let Some(center) = weak.upgrade()
                        && let Some(media) = center.media.borrow().as_ref()
                    {
                        media.set_wide(size == Size::Wide);
                    }
                },
            ),
            None,
        );
        self.osd
            .replace(Some(Osd::new(&self.application, &self.shell.glass)));
        self.notifications.replace(Some(Notifications::new(
            &self.application,
            &self.shell.glass,
            &self.shell.wayland,
            &self.notification_section,
            self.closer(),
        )));
        self.network.replace(Some(Network::new(self)));
        self.bluetooth.replace(Some(Bluetooth::new(self)));
        self.custom.replace(Some(Custom::new(self)));
        self.connect_services();
        menu::glass_tooltips(&self.shell.glass, self.frame.upcast_ref());
    }

    fn build(self: &Rc<Self>, brightness_row: &gtk::Box, sound_row: &gtk::Box) {
        self.build_menu();
        // Each part but the first 12 pixels under the one before, in its own
        // margin rather than the box's spacing, for the notifications' gap
        // to close up with them.
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.pages.add_named(&Slide::new(&content), Some("card"));
        let spaced = |part: &gtk::Widget| {
            part.set_margin_top(12);
            content.append(part);
        };
        content.append(&self.build_top());
        spaced(self.grid.widget.upcast_ref());
        content.append(&self.edit_buttons.widget);
        self.build_editing();
        self.build_toggles();
        self.build_brightness(brightness_row);
        self.build_hdr();
        self.add_item(
            Item::new(
                "display",
                (&gettext("Display"), "display-brightness-symbolic"),
                &[Size::Wide],
                &self.display,
                |_| (),
            ),
            Some("displays"),
        );
        self.build_sound(sound_row);
        self.add_item(
            Item::new(
                "sound",
                (&gettext("Sound"), "audio-volume-high-symbolic"),
                &[Size::Wide],
                &self.sound,
                |_| (),
            ),
            Some("sound"),
        );
        content.append(&self.notification_section);
        self.shell
            .glass
            .make(&self.card, Corners::Radius(36), Tier::Card);
        inset_tiles(&self.shell.glass, content.upcast_ref());
    }

    fn closer(self: &Rc<Self>) -> impl Fn() + 'static {
        let weak = Rc::downgrade(self);
        move || {
            if let Some(center) = weak.upgrade() {
                center.close();
            }
        }
    }

    fn build_menu(self: &Rc<Self>) {
        self.battery_indicator.append(&self.battery_icon);
        self.battery_indicator.append(&self.battery_level);
        self.volume_indicator.set_visible(false);
        self.indicators.append(&self.volume_indicator);
        self.indicators.append(&self.battery_indicator);
        self.indicators
            .append(&gtk::Image::from_icon_name("system-shutdown-symbolic"));
        self.button.set_child(Some(&self.indicators));
        self.card.append(&self.uncovering);
        self.frame.append(&self.card);
        // The menu reaches down to the bottom of the display, so a page in
        // it changes its height inside it rather than growing it a frame at
        // a time. A click under the card closes it, as a click anywhere
        // else does.
        let below = gtk::Box::builder().vexpand(true).build();
        let click = gtk::GestureClick::new();
        let close = self.closer();
        click.connect_released(move |_, _, _, _| close());
        below.add_controller(click);
        self.frame.append(&below);
        self.popover.set_child(Some(&self.frame));
        self.button.set_popover(Some(&self.popover));
    }

    fn build_top(self: &Rc<Self>) -> gtk::Box {
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let screenshot = circle_button("camera-photo-symbolic", &gettext("Take a Screenshot"));
        let weak = Rc::downgrade(self);
        screenshot.connect_clicked(move |_| {
            if let Some(center) = weak.upgrade() {
                center.take_screenshot();
            }
        });
        top.append(&screenshot);
        top.append(&self.battery_pill);
        top.append(&gtk::Box::builder().hexpand(true).build());
        if self.grid.editable() {
            top.append(&self.edit);
        }
        for (icon, tooltip, action) in [
            (
                "emblem-system-symbolic",
                gettext("Settings"),
                "app.settings",
            ),
            (
                "system-lock-screen-symbolic",
                gettext("Lock Screen"),
                "app.lock",
            ),
        ] {
            let button = circle_button(icon, &tooltip);
            button.set_action_name(Some(action));
            self.close_on_click(&button);
            top.append(&button);
        }
        let power = circle_button("system-shutdown-symbolic", &gettext("Power Off or Log Out"));
        let weak = Rc::downgrade(self);
        power.connect_clicked(move |power| {
            if let Some(center) = weak.upgrade() {
                center.open_page(&center.power_page, power);
            }
        });
        top.append(&power);

        self.add_page(&self.power_page);
        for (label, action) in [
            (gettext("Suspend"), "app.suspend"),
            (gettext("Restart…"), "app.restart"),
            (gettext("Power Off…"), "app.power-off"),
            (gettext("Log Out…"), "app.log-out"),
        ] {
            let choice = self.power_page.add_choice(None, &label, false);
            choice.set_action_name(Some(action));
            self.close_on_click(&choice);
        }
        top
    }

    fn build_editing(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.edit.connect_toggled(move |edit| {
            let Some(center) = weak.upgrade() else {
                return;
            };
            let editing = edit.is_active();
            center.grid.set_editing(editing);
            center.edit_buttons.show(editing);
            symbol::replace_on(
                edit.upcast_ref(),
                if editing {
                    "object-select-symbolic"
                } else {
                    "document-edit-symbolic"
                },
            );
            edit.set_tooltip_text(Some(&if editing {
                gettext("Done")
            } else {
                gettext("Edit Controls")
            }));
        });
        self.add_page(&self.gallery);
        let (reset, add) = (Rc::downgrade(self), Rc::downgrade(self));
        self.edit_buttons.connect(
            &self.card,
            move || {
                if let Some(center) = reset.upgrade() {
                    center.grid.reset();
                }
            },
            move |button| {
                if let Some(center) = add.upgrade() {
                    center.show_left_out();
                    center.open_page(&center.gallery, button);
                }
            },
        );
    }

    fn show_left_out(self: &Rc<Self>) {
        let page = &self.gallery;
        page.clear_choices();
        for (id, title, icon) in self.grid.left_out() {
            let choice = page.add_choice(Some(&icon), &title, false);
            let weak = Rc::downgrade(self);
            choice.connect_clicked(move |_| {
                if let Some(center) = weak.upgrade() {
                    center.grid.put_back(&id);
                    center.show_card(true);
                }
            });
        }
    }

    fn build_switches(self: &Rc<Self>) {
        let interface = motion::settings_if_installed("org.gnome.desktop.interface");
        for (id, settings, key, icon, title, settings_page) in [
            (
                "night-light",
                self.display_settings.clone(),
                "night-light",
                "night-light-symbolic",
                gettext("Night Light"),
                "displays",
            ),
            (
                "glass",
                motion::appearance(),
                "glass",
                "weather-fog-symbolic",
                gettext("Glass"),
                "appearance",
            ),
            (
                "animations",
                interface,
                "enable-animations",
                "view-reveal-symbolic",
                gettext("Animations"),
                "appearance",
            ),
            (
                "performance-overlay",
                motion::settings_if_installed("org.meridian.behaviour"),
                "performance-overlay",
                "system-run-symbolic",
                gettext("Performance Overlay"),
                "behaviour",
            ),
            (
                "rotation-lock",
                motion::settings_if_installed("org.meridian.behaviour"),
                "rotation-locked",
                "rotation-locked-symbolic",
                gettext("Rotation Lock"),
                "behaviour",
            ),
        ] {
            let Some(settings) = settings.filter(|settings| motion::has_key(settings, key)) else {
                continue;
            };
            let toggle = gtk::ToggleButton::new();
            settings.bind(key, &toggle, "active").build();
            let (sized, _) = plain_tile(&toggle, &symbol::new(Some(icon)), &title);
            self.add_item(
                Item::new(id, (&title, icon), BUTTON_SIZES, &toggle, sized),
                Some(settings_page),
            );
        }
        self.build_tablet_mode();
        let microphone = &self.microphone;
        // Shown once the sound service tells of an input.
        microphone.set_visible(false);
        let (sized, _) = plain_tile(
            microphone,
            &symbol::new(Some("microphone-disabled-symbolic")),
            &gettext("Mute Microphone"),
        );
        self.add_item(
            Item::new(
                "microphone",
                (&gettext("Mute Microphone"), "microphone-disabled-symbolic"),
                BUTTON_SIZES,
                microphone,
                sized,
            ),
            Some("sound"),
        );
        let weak = Rc::downgrade(self);
        microphone.connect_toggled(move |toggle| {
            if let Some(center) = weak.upgrade()
                && !center.following.get()
                && let Some(audio) = center.services.borrow().audio.as_ref()
            {
                bus::call(
                    audio,
                    "SetInputMuted",
                    Some((toggle.is_active(),).to_variant()),
                );
            }
        });
    }

    fn build_hdr(self: &Rc<Self>) {
        let Some(hdr) = &self.hdr else {
            return;
        };
        let (title, icon) = (gettext("HDR"), "video-display-symbolic");
        let (sized, _) = plain_tile(&hdr.button, &symbol::new(Some(icon)), &title);
        self.add_item(
            Item::new("hdr", (&title, icon), BUTTON_SIZES, &hdr.button, sized),
            Some("displays"),
        );
        self.add_page(&hdr.page);
        let weak = Rc::downgrade(self);
        hdr.button.connect_clicked(move |button| {
            let Some(center) = weak.upgrade() else {
                return;
            };
            let Some(hdr) = &center.hdr else {
                return;
            };
            if let [head] = hdr.capable().as_slice() {
                hdr.switch(&head.name, !head.hdr);
            } else {
                hdr.show_list(display_title);
                center.open_page(&hdr.page, button);
            }
        });
        self.display.append(&hdr.peaks);
        let weak = Rc::downgrade(self);
        hdr.peaks.connect_visible_notify(move |_| {
            if let Some(center) = weak.upgrade() {
                center.show_brightness();
            }
        });
        self.show_brightness();
    }

    fn build_tablet_mode(self: &Rc<Self>) {
        let title = gettext("Tablet Mode");
        let toggle = gtk::ToggleButton::new();
        let tablet = &self.shell.tablet;
        toggle.set_active(tablet.on());
        let weak = toggle.downgrade();
        tablet.follow(move |on| {
            if let Some(toggle) = weak.upgrade() {
                toggle.set_active(on);
            }
        });
        let weak = Rc::downgrade(tablet);
        toggle.connect_clicked(move |toggle| {
            if let Some(tablet) = weak.upgrade() {
                tablet.set(toggle.is_active());
            }
        });
        let icon = "tablet-symbolic";
        let (sized, _) = plain_tile(&toggle, &symbol::new(Some(icon)), &title);
        self.add_item(
            Item::new("tablet-mode", (&title, icon), BUTTON_SIZES, &toggle, sized),
            Some("behaviour"),
        );
    }

    fn build_toggles(self: &Rc<Self>) {
        for (id, button, icon, title, settings_page) in [
            (
                "dark-style",
                self.dark_style.upcast_ref::<gtk::Button>(),
                "weather-clear-night-symbolic",
                gettext("Dark Style"),
                "appearance",
            ),
            (
                "keep-awake",
                self.keep_awake.upcast_ref(),
                "preferences-desktop-screensaver-symbolic",
                gettext("Keep the Screen On"),
                "power",
            ),
            (
                "power-mode",
                &self.power_mode,
                POWER_MODE_ICON,
                gettext("Power Mode"),
                "power",
            ),
            (
                "do-not-disturb",
                self.do_not_disturb.upcast_ref(),
                "notifications-disabled-symbolic",
                gettext("Do Not Disturb"),
                "notifications",
            ),
        ] {
            let symbol = if button == self.power_mode.upcast_ref::<gtk::Button>() {
                self.power_mode_icon.clone()
            } else {
                symbol::new(Some(icon))
            };
            let (sized, _) = plain_tile(button, &symbol, &title);
            self.add_item(
                Item::new(id, (&title, icon), BUTTON_SIZES, button, sized),
                Some(settings_page),
            );
        }
        self.build_switches();
        let weak = Rc::downgrade(self);
        self.dark_style.connect_toggled(move |toggle| {
            if let Some(center) = weak.upgrade()
                && let Some(interface) = &center.interface
            {
                let scheme = if toggle.is_active() {
                    "prefer-dark"
                } else {
                    "default"
                };
                if interface.string("color-scheme") != scheme {
                    let _ = interface.set_string("color-scheme", scheme);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.keep_awake.connect_toggled(move |toggle| {
            if let Some(center) = weak.upgrade() {
                center.set_keep_awake(toggle.is_active());
            }
        });
        self.keep_awake
            .set_visible(self.shell.wayland.can_inhibit_idle());
        let weak = Rc::downgrade(self);
        self.power_mode.connect_clicked(move |_| {
            if let Some(center) = weak.upgrade() {
                center.next_power_mode();
            }
        });
        let weak = Rc::downgrade(self);
        self.do_not_disturb.connect_toggled(move |toggle| {
            if let Some(center) = weak.upgrade()
                && let Some(settings) = &center.notification_settings
                && settings.boolean("show-banners") == toggle.is_active()
            {
                let _ = settings.set_boolean("show-banners", !toggle.is_active());
            }
        });
    }

    fn build_brightness(self: &Rc<Self>, row: &gtk::Box) {
        row.append(
            &gtk::Image::builder()
                .icon_name("display-brightness-symbolic")
                .css_classes(["slider-icon", "dim-icon"])
                .build(),
        );
        let weak = Rc::downgrade(self);
        self.brightness.connect_value_changed(move |scale| {
            if let Some(center) = weak.upgrade()
                && !center.following.get()
                && let Some(backlight) = center.services.borrow().backlight.as_ref()
            {
                bus::call(
                    backlight,
                    "SetBrightness",
                    Some((scale.value(),).to_variant()),
                );
            }
        });
        row.append(&self.brightness);
        row.append(
            &gtk::Image::builder()
                .icon_name("display-brightness-symbolic")
                .css_classes(["slider-icon"])
                .build(),
        );
        self.display.append(&self.each_display);
        if let Some(settings) = &self.display_settings {
            let weak = Rc::downgrade(self);
            settings.connect_changed(Some("same-brightness"), move |_, _| {
                if let Some(center) = weak.upgrade() {
                    center.show_brightness();
                }
            });
        }
        self.show_brightness();
    }

    fn same_brightness(&self) -> bool {
        self.display_settings.as_ref().is_some_and(|settings| {
            motion::has_key(settings, "same-brightness") && settings.boolean("same-brightness")
        })
    }

    fn show_display_sliders(self: &Rc<Self>, displays: &[(String, f64, bool)]) {
        let same = {
            let sliders = self.display_sliders.borrow();
            sliders.len() == displays.len()
                && sliders
                    .iter()
                    .zip(displays)
                    .all(|((kept, _), (name, _, _))| kept == name)
        };
        if !same {
            while let Some(child) = self.each_display.first_child() {
                self.each_display.remove(&child);
            }
            let mut sliders = Vec::new();
            for (name, _, _) in displays {
                let scale = slider(&gettext("Brightness"));
                let weak = Rc::downgrade(self);
                let display = name.clone();
                scale.connect_value_changed(move |scale| {
                    if let Some(center) = weak.upgrade()
                        && !center.following.get()
                        && let Some(backlight) = center.services.borrow().backlight.as_ref()
                    {
                        bus::call(
                            backlight,
                            "SetDisplayBrightness",
                            Some((display.as_str(), scale.value()).to_variant()),
                        );
                    }
                });
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                row.append(
                    &gtk::Image::builder()
                        .icon_name("display-brightness-symbolic")
                        .css_classes(["slider-icon", "dim-icon"])
                        .build(),
                );
                row.append(&scale);
                row.append(
                    &gtk::Image::builder()
                        .icon_name("display-brightness-symbolic")
                        .css_classes(["slider-icon"])
                        .build(),
                );
                self.each_display.append(
                    &gtk::Label::builder()
                        .label(display_title(name))
                        .css_classes(["caption", "dim-label"])
                        .xalign(0.0)
                        .ellipsize(gtk::pango::EllipsizeMode::End)
                        .build(),
                );
                self.each_display.append(&row);
                sliders.push((name.clone(), scale));
            }
            self.display_sliders.replace(sliders);
        }
        self.following.set(true);
        for ((_, scale), (_, level, _)) in self.display_sliders.borrow().iter().zip(displays) {
            scale.set_value(*level);
        }
        self.following.set(false);
    }

    fn build_sound(self: &Rc<Self>, row: &gtk::Box) {
        let weak = Rc::downgrade(self);
        self.mute.connect_clicked(move |_| {
            if let Some(center) = weak.upgrade()
                && let Some(audio) = center.services.borrow().audio.as_ref()
            {
                let muted = bus::flag(Some(audio), "Muted");
                bus::call(audio, "SetMuted", Some((!muted,).to_variant()));
            }
        });
        row.append(&self.mute);
        let weak = Rc::downgrade(self);
        self.volume.connect_value_changed(move |scale| {
            if let Some(center) = weak.upgrade()
                && !center.following.get()
                && let Some(audio) = center.services.borrow().audio.as_ref()
            {
                bus::call(audio, "SetVolume", Some((scale.value(),).to_variant()));
            }
        });
        row.append(&with_louder_part(&self.volume));
        if let Some(settings) = &self.sound_settings {
            let weak = Rc::downgrade(self);
            settings.connect_changed(Some("louder"), move |_, _| {
                if let Some(center) = weak.upgrade() {
                    center.show_audio();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.outputs_button.connect_clicked(move |button| {
            if let Some(center) = weak.upgrade() {
                center.open_page(&center.outputs, button);
            }
        });
        row.append(&self.outputs_button);
        self.add_page(&self.outputs);
        self.build_input();
    }

    fn build_input(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.input_mute.connect_clicked(move |_| {
            if let Some(center) = weak.upgrade()
                && let Some(audio) = center.services.borrow().audio.as_ref()
            {
                let muted = bus::flag(Some(audio), "InputMuted");
                bus::call(audio, "SetInputMuted", Some((!muted,).to_variant()));
            }
        });
        let weak = Rc::downgrade(self);
        self.input_volume.connect_value_changed(move |scale| {
            if let Some(center) = weak.upgrade()
                && !center.following.get()
                && let Some(audio) = center.services.borrow().audio.as_ref()
            {
                bus::call(audio, "SetInputVolume", Some((scale.value(),).to_variant()));
            }
        });
        let weak = Rc::downgrade(self);
        self.inputs_button.connect_clicked(move |button| {
            if let Some(center) = weak.upgrade() {
                center.open_page(&center.inputs, button);
            }
        });
        let row = gtk::Box::builder().spacing(6).margin_top(2).build();
        row.append(&self.input_mute);
        row.append(&self.input_volume);
        row.append(&self.inputs_button);
        self.input_row.set_child(&row);
        self.sound.append(&self.input_row);
        self.add_page(&self.inputs);
    }

    fn close_on_click(self: &Rc<Self>, button: &gtk::Button) {
        let close = self.closer();
        button.connect_clicked(move |_| close());
    }

    fn add_page(self: &Rc<Self>, page: &Page) {
        self.pages.add_child(&Slide::new(&page.widget));
        inset_tiles(&self.shell.glass, page.back.upcast_ref());
        let weak = Rc::downgrade(self);
        page.back.connect_clicked(move |_| {
            if let Some(center) = weak.upgrade() {
                center.show_card(true);
            }
        });
    }

    fn add_item(self: &Rc<Self>, item: Item, settings_page: Option<&'static str>) {
        if let Some(page) = settings_page {
            self.open_settings_when_held(&item.widget, move || page);
        }
        self.grid.add(item);
    }

    fn open_settings_when_held(
        self: &Rc<Self>,
        widget: &gtk::Widget,
        settings_page: impl Fn() -> &'static str + 'static,
    ) {
        let weak = Rc::downgrade(self);
        connect_held(widget, move || {
            if let Some(center) = weak.upgrade() {
                let (display, page) = (WidgetExt::display(&center.button), settings_page());
                center.close_then(move || apps::open_settings_page(page, &display));
            }
        });
    }

    fn bar(&self) -> Option<gtk::Window> {
        self.button.root().and_downcast()
    }

    /// Closes the card, then opens `page` of Settings.
    pub fn open_settings(self: &Rc<Self>, page: &'static str) {
        let display = WidgetExt::display(&self.button);
        self.close_then(move || apps::open_settings_page(page, &display));
    }

    /// A tile among the controls, as `id` in their layout; a long press on
    /// it opens the page of Settings `settings_page` names then.
    pub fn add_tile(
        self: &Rc<Self>,
        id: &str,
        icon: &str,
        name: &str,
        settings_page: impl Fn() -> &'static str + 'static,
    ) -> Tile {
        let tile = Tile::new(icon, name);
        let sized = tile.clone();
        self.open_settings_when_held(tile.widget.upcast_ref(), settings_page);
        self.add_item(
            Item::new(
                id,
                (name, icon),
                &[Size::Medium, Size::Small],
                &tile.widget,
                move |size| {
                    sized.set_size(size);
                },
            ),
            None,
        );
        self.add_page(&tile.page);
        let (weak, page) = (Rc::downgrade(self), tile.page.clone());
        tile.opener.connect_clicked(move |opener| {
            if let Some(center) = weak.upgrade() {
                center.open_page(&page, opener);
            }
        });
        tile
    }

    /// An icon in the bar, after the ones added before it and before the
    /// volume.
    pub fn keep_awake(&self) -> &gtk::ToggleButton {
        &self.keep_awake
    }

    pub fn do_not_disturb(&self) -> &gtk::ToggleButton {
        &self.do_not_disturb
    }

    pub fn add_indicator(&self) -> symbol::Symbol {
        let image = symbol::new(None);
        image.set_visible(false);
        self.indicators
            .insert_child_after(&image, self.last_indicator.borrow().as_ref());
        self.last_indicator.replace(Some(image.clone().upcast()));
        image
    }

    fn open_page(&self, page: &Page, opener: &impl IsA<gtk::Widget>) {
        let middle =
            gtk::graphene::Point::new(opener.width() as f32 / 2.0, opener.height() as f32 / 2.0);
        if let Some(from) = opener.compute_point(&self.pages, &middle) {
            self.page_from
                .set((f64::from(from.x()), f64::from(from.y())));
        }
        if let Some(slide) = page.widget.parent().and_downcast::<Slide>() {
            self.switch_page(&slide, Turn::Out);
        }
    }

    fn show_card(&self, turning: bool) {
        if let Some(card) = self.pages.child_by_name("card").and_downcast::<Slide>() {
            self.switch_page(&card, if turning { Turn::Back } else { Turn::AtOnce });
        }
    }

    fn switch_page(&self, page: &Slide, turn: Turn) {
        let shown = self.pages.visible_child().and_downcast::<Slide>();
        let Some(shown) = shown.filter(|shown| turn != Turn::AtOnce && shown != page) else {
            // The one shown may be on its way out, to show another once
            // gone.
            if let Some(shown) = self.pages.visible_child().and_downcast::<Slide>() {
                shown.set_shown(true);
            }
            self.pages.set_visible_child(page);
            self.uncovering.follow();
            page.set_shown(true);
            return;
        };
        self.uncovering.hold_at(
            page.measure(gtk::Orientation::Vertical, self.pages.width())
                .1,
        );
        let from = self.page_from.get();
        let going = if turn == Turn::Back {
            folded(&shown, from)
        } else {
            Pose::default()
        };
        let (pages, page, uncovering) = (self.pages.clone(), page.clone(), self.uncovering.clone());
        shown.show(false, going, Spring::QUICK, move || {
            page.set_shown(false);
            pages.set_visible_child(&page);
            uncovering.follow();
            let coming = if turn == Turn::Out {
                folded(&page, from)
            } else {
                Pose::default()
            };
            page.show(true, coming, Spring::QUICK, || ());
        });
    }

    /// Fades the card out.
    pub fn close(self: &Rc<Self>) {
        if self.popover.is_visible() {
            self.fold();
        }
    }

    /// Fades the card out, then runs `then` once it is gone.
    pub fn close_then(self: &Rc<Self>, then: impl FnOnce() + 'static) {
        if self.popover.is_visible() {
            self.after_close.replace(Some(Box::new(then)));
            self.fold();
        } else {
            then();
        }
    }

    fn follow_popover(self: &Rc<Self>) {
        menu::follow(&self.popover);
        let weak = Rc::downgrade(self);
        self.popover.connect_show(move |_| {
            let Some(center) = weak.upgrade() else {
                return;
            };
            if let Some(bar) = center.bar()
                && let Some(monitor) = bar
                    .surface()
                    .and_then(|surface| WidgetExt::display(&bar).monitor_at_surface(&surface))
            {
                center
                    .frame
                    .set_size_request(-1, monitor.geometry().height() - bar.height());
            }
            if let Some(notifications) = center.notifications.borrow().as_ref() {
                notifications.refresh_times();
                notifications.hide_banners(true);
            }
            if let Some(custom) = center.custom.borrow().as_ref() {
                custom.check_all();
            }
            // As a menu of the bar's, there at once.
            center.unfold.set(true);
        });
        // Opened again, it starts on the card.
        let weak = Rc::downgrade(self);
        self.popover.connect_closed(move |_| {
            let Some(center) = weak.upgrade() else {
                return;
            };
            center.unfold.stop();
            center.show_card(false);
            center.edit.set_active(false);
            if let Some(notifications) = center.notifications.borrow().as_ref() {
                notifications.hide_banners(false);
            }
            let then = center.after_close.take();
            if let Some(then) = then {
                then();
            }
        });
    }

    fn fold(&self) {
        let popover = self.popover.clone();
        self.unfold.to(false, move || popover.popdown());
    }

    fn follow_settings(self: &Rc<Self>) {
        if let Some(interface) = &self.interface {
            let weak = Rc::downgrade(self);
            interface.connect_changed(Some("color-scheme"), move |_, _| {
                if let Some(center) = weak.upgrade() {
                    center.show_dark_style();
                }
            });
            let weak = Rc::downgrade(self);
            interface.connect_changed(Some("show-battery-percentage"), move |_, _| {
                if let Some(center) = weak.upgrade() {
                    center.show_battery();
                }
            });
        }
        if let Some(settings) = &self.notification_settings {
            let weak = Rc::downgrade(self);
            settings.connect_changed(Some("show-banners"), move |_, _| {
                if let Some(center) = weak.upgrade() {
                    center.show_do_not_disturb();
                }
            });
        }
        self.show_dark_style();
        self.show_do_not_disturb();
    }

    fn connect_services(self: &Rc<Self>) {
        type Show = fn(&Rc<ControlCenter>);
        type Keep = fn(&mut Services) -> &mut Option<gio::DBusProxy>;
        let wanted: [(gio::BusType, &str, &str, &str, bool, Keep, Show); 5] = [
            (
                gio::BusType::Session,
                "org.meridian.Daemon",
                "/org/meridian/Audio",
                "org.meridian.Audio",
                true,
                |services| &mut services.audio,
                |center| center.show_audio(),
            ),
            (
                gio::BusType::Session,
                "org.meridian.Daemon",
                "/org/meridian/Privacy",
                "org.meridian.Privacy",
                true,
                |services| &mut services.privacy,
                |center| center.show_audio(),
            ),
            (
                gio::BusType::Session,
                "org.meridian.Daemon",
                "/org/meridian/Brightness",
                "org.meridian.Brightness",
                true,
                |services| &mut services.backlight,
                Self::show_brightness,
            ),
            (
                gio::BusType::System,
                "org.freedesktop.UPower",
                "/org/freedesktop/UPower/devices/DisplayDevice",
                "org.freedesktop.UPower.Device",
                false,
                |services| &mut services.power,
                |center| center.show_battery(),
            ),
            (
                gio::BusType::System,
                "org.freedesktop.UPower.PowerProfiles",
                "/org/freedesktop/UPower/PowerProfiles",
                "org.freedesktop.UPower.PowerProfiles",
                true,
                |services| &mut services.profiles,
                |center| center.show_power_mode(),
            ),
        ];
        let tasks = wanted
            .into_iter()
            .map(|(bus_type, name, path, interface, start, keep, show)| {
                let weak = Rc::downgrade(self);
                glib::spawn_future_local(async move {
                    let Some(proxy) = bus::proxy(bus_type, name, path, interface, start).await
                    else {
                        return;
                    };
                    let Some(center) = weak.upgrade() else {
                        return;
                    };
                    let changed = Rc::downgrade(&center);
                    bus::follow(&proxy, move || {
                        if let Some(center) = changed.upgrade() {
                            show(&center);
                        }
                    });
                    *keep(&mut center.services.borrow_mut()) = Some(proxy);
                    show(&center);
                })
            })
            .collect();
        self.starting.replace(tasks);
    }

    fn show_battery(&self) {
        let services = self.services.borrow();
        let power = services.power.as_ref();
        let percentage: Option<f64> = bus::cached(power, "Percentage");
        let shown = bus::flag(power, "IsPresent") && percentage.is_some();
        if let (true, Some(percentage)) = (shown, percentage) {
            let level = format!("{} %", percentage.round());
            self.battery_level.set_text(&level);
            self.battery_pill.set_text(&level);
            let icon: Option<String> = bus::cached(power, "IconName");
            symbol::replace(
                &self.battery_icon,
                icon.as_deref().unwrap_or("battery-symbolic"),
            );
        }
        self.battery_level.set_visible(
            self.interface
                .as_ref()
                .is_none_or(|interface| interface.boolean("show-battery-percentage")),
        );
        self.battery_indicator.set_visible(shown);
        self.battery_pill.set_visible(shown);
    }

    fn show_brightness(self: &Rc<Self>) {
        let (shown, level, displays) = {
            let services = self.services.borrow();
            let backlight = services.backlight.as_ref();
            let level: Option<f64> = bus::cached(backlight, "Brightness");
            let displays: Vec<(String, f64, bool)> =
                bus::cached(backlight, "Displays").unwrap_or_default();
            let shown =
                bus::owned(backlight) && bus::flag(backlight, "Available") && level.is_some();
            (shown, level, displays)
        };
        // Its peak sliders keep it there for a display in HDR.
        let peaks = self.hdr.as_ref().is_some_and(|hdr| hdr.peaks.get_visible());
        self.display.set_visible(shown || peaks);
        let apart = shown && displays.len() > 1 && !self.same_brightness();
        self.brightness_row.set_visible(shown && !apart);
        self.each_display.set_visible(apart);
        if apart {
            self.show_display_sliders(&displays);
        } else if let (true, Some(level)) = (shown, level) {
            self.following.set(true);
            self.brightness.set_value(level);
            self.following.set(false);
        }
    }

    fn show_audio(&self) {
        let services = self.services.borrow();
        let audio = services.audio.as_ref();
        let volume: Option<f64> = bus::cached(audio, "Volume");
        let muted: Option<bool> = bus::cached(audio, "Muted");
        let shown = bus::owned(audio) && bus::flag(audio, "Available");
        let level = match (shown, volume, muted) {
            (true, Some(volume), Some(muted)) => Some((volume, muted || volume <= 0.0)),
            _ => None,
        };
        self.sound.set_visible(level.is_some());
        self.volume_indicator.set_visible(level.is_some());
        if let Some((volume, silent)) = level {
            let icon = volume_icon(volume, silent);
            symbol::replace(&self.volume_indicator, icon);
            symbol::replace_on(&self.mute, icon);
            self.mute.set_tooltip_text(Some(&if silent {
                gettext("Unmute")
            } else {
                gettext("Mute")
            }));
            self.following.set(true);
            // As far as it already is, should it be louder than allowed.
            self.volume
                .adjustment()
                .set_upper(self.top_volume().max(volume));
            self.volume.set_value(if silent { 0.0 } else { volume });
            self.following.set(false);
        }
        let input = shown && bus::flag(audio, "HasInput");
        self.microphone.set_visible(input);
        let input_muted = bus::flag(audio, "InputMuted");
        if input && self.microphone.is_active() != input_muted {
            self.following.set(true);
            self.microphone.set_active(input_muted);
            self.following.set(false);
        }
        let recording: Vec<String> =
            bus::cached(services.privacy.as_ref(), "Recording").unwrap_or_default();
        let input_shown = input && !recording.is_empty();
        if input_shown {
            let volume: f64 = bus::cached(audio, "InputVolume").unwrap_or_default();
            let silent = input_muted || volume <= 0.0;
            symbol::replace_on(
                &self.input_mute,
                if silent {
                    "microphone-disabled-symbolic"
                } else {
                    "audio-input-microphone-symbolic"
                },
            );
            self.input_mute.set_tooltip_text(Some(&if silent {
                gettext("Unmute")
            } else {
                gettext("Mute")
            }));
            self.following.set(true);
            self.input_volume
                .set_value(if silent { 0.0 } else { volume });
            self.following.set(false);
        }
        if self.input_row.opens() != input_shown {
            if self.sound.is_mapped() {
                self.input_row.open_to(input_shown, || {});
            } else {
                self.input_row.set_open(input_shown);
            }
        }
        drop(services);
        self.show_outputs();
        self.show_inputs();
    }

    fn show_inputs(&self) {
        self.inputs.clear_choices();
        let services = self.services.borrow();
        let audio = services.audio.as_ref();
        let inputs: Vec<(String, String)> = bus::cached(audio, "Inputs").unwrap_or_default();
        let chosen: String = bus::cached(audio, "DefaultInput").unwrap_or_default();
        for (name, description) in &inputs {
            let choice = self.inputs.add_choice(
                Some("audio-input-microphone-symbolic"),
                description,
                *name == chosen,
            );
            if let Some(audio) = audio {
                let (audio, name) = (audio.clone(), name.clone());
                choice.connect_clicked(move |_| {
                    bus::call(
                        &audio,
                        "SetDefaultInput",
                        Some((name.as_str(),).to_variant()),
                    );
                });
            }
        }
        self.inputs_button.set_visible(inputs.len() > 1);
    }

    fn show_outputs(&self) {
        self.outputs.clear_choices();
        let services = self.services.borrow();
        let audio = services.audio.as_ref();
        let outputs: Vec<(String, String)> = bus::cached(audio, "Outputs").unwrap_or_default();
        let chosen: String = bus::cached(audio, "DefaultOutput").unwrap_or_default();
        for (name, description) in &outputs {
            let choice = self.outputs.add_choice(
                Some("audio-speakers-symbolic"),
                description,
                *name == chosen,
            );
            if let Some(audio) = audio {
                let (audio, name) = (audio.clone(), name.clone());
                choice.connect_clicked(move |_| {
                    bus::call(
                        &audio,
                        "SetDefaultOutput",
                        Some((name.as_str(),).to_variant()),
                    );
                });
            }
        }
        self.outputs_button.set_visible(outputs.len() > 1);
    }

    fn power_modes(&self) -> (Vec<&'static str>, String) {
        let services = self.services.borrow();
        let profiles = services.profiles.as_ref();
        let offered: Vec<String> = bus::cached::<Vec<glib::VariantDict>>(profiles, "Profiles")
            .unwrap_or_default()
            .iter()
            .filter_map(|profile| profile.lookup::<String>("Profile").ok().flatten())
            .collect();
        let modes = PROFILES
            .iter()
            .map(|&(name, _, _)| name)
            .filter(|name| offered.iter().any(|offered| offered == name))
            .collect();
        let active =
            bus::cached(profiles, "ActiveProfile").unwrap_or_else(|| "balanced".to_owned());
        (modes, active)
    }

    fn show_power_mode(&self) {
        let shown = bus::owned(self.services.borrow().profiles.as_ref());
        self.power_mode.set_visible(shown);
        if !shown {
            return;
        }
        let (_, active) = self.power_modes();
        if let Some((_, label, icon)) = PROFILES.iter().find(|(name, _, _)| *name == active) {
            symbol::replace(&self.power_mode_icon, icon);
            self.power_mode.set_tooltip_text(Some(&gettext_f(
                "Power Mode: {mode}",
                &[("mode", &gettext(*label))],
            )));
        }
        // Lit while it is not the balanced mode, as other desktops do.
        set_class(&self.power_mode, "on", active != "balanced");
    }

    fn next_power_mode(&self) {
        let (modes, active) = self.power_modes();
        let Some(current) = modes.iter().position(|mode| *mode == active) else {
            return;
        };
        let next = modes[(current + 1) % modes.len()];
        if let Some(profiles) = self.services.borrow().profiles.as_ref() {
            bus::set_property(profiles, "ActiveProfile", next.to_variant());
        }
    }

    fn show_dark_style(&self) {
        let dark = self
            .interface
            .as_ref()
            .is_some_and(|interface| interface.string("color-scheme") == "prefer-dark");
        if self.dark_style.is_active() != dark {
            self.dark_style.set_active(dark);
        }
        self.dark_style.set_visible(self.interface.is_some());
    }

    fn show_do_not_disturb(&self) {
        let quiet = self
            .notification_settings
            .as_ref()
            .is_some_and(|settings| !settings.boolean("show-banners"));
        if self.do_not_disturb.is_active() != quiet {
            self.do_not_disturb.set_active(quiet);
        }
        set_class(&self.do_not_disturb, "on", quiet);
        self.do_not_disturb
            .set_visible(self.notification_settings.is_some());
    }

    fn set_keep_awake(&self, awake: bool) {
        if awake == self.inhibitor.borrow().is_some() {
            return;
        }
        if !awake {
            if let Some(inhibitor) = self.inhibitor.take() {
                inhibitor.destroy();
                self.shell.wayland.flush();
            }
            return;
        }
        let surface = self
            .bar()
            .and_then(|bar| bar.surface())
            .and_downcast::<gdk_wayland::WaylandSurface>()
            .and_then(|surface| surface.wl_surface());
        if let Some(surface) = surface {
            self.inhibitor
                .replace(self.shell.wayland.inhibit_idle(&surface));
        }
    }

    fn take_screenshot(self: &Rc<Self>) {
        // Taken of the display the bar is on once the card is gone, and the
        // picture of it the compositor fades out after it too.
        let weak = Rc::downgrade(self);
        self.close_then(move || {
            let Some(center) = weak.upgrade() else {
                return;
            };
            let connector = center
                .bar()
                .and_then(|bar| bar.surface())
                .and_then(|surface| WidgetExt::display(&center.button).monitor_at_surface(&surface))
                .and_then(|monitor| monitor.connector())
                .map(|connector| connector.to_string());
            let fade = if center.button.settings().is_gtk_enable_animations() {
                motion::lingers(MENU_FADE)
            } else {
                Duration::ZERO
            };
            let screenshots = Rc::clone(&center.shell.screenshots);
            glib::timeout_add_local_once(fade, move || {
                screenshots.open(connector);
            });
        });
    }

    fn add_key_actions(self: &Rc<Self>) {
        // As a finger down from the top of the touchscreen opens it.
        let open = gio::SimpleAction::new("control-center", None);
        let weak = Rc::downgrade(self);
        open.connect_activate(move |_, _| {
            if let Some(center) = weak.upgrade()
                && !center.popover.is_visible()
            {
                center.button.popup();
            }
        });
        self.application.add_action(&open);
        for &name in KEY_ACTIONS {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |action, _| {
                if let Some(center) = weak.upgrade() {
                    center.run_key(&action.name());
                }
            });
            self.application.add_action(&action);
        }
        let action = gio::SimpleAction::new(BRIGHTNESS_OSD, Some(glib::VariantTy::DOUBLE));
        let weak = Rc::downgrade(self);
        action.connect_activate(move |_, level| {
            if let (Some(center), Some(level)) =
                (weak.upgrade(), level.and_then(glib::Variant::get::<f64>))
            {
                center.show_level("display-brightness-symbolic", level.clamp(0.0, 1.0), 1.0);
            }
        });
        self.application.add_action(&action);
    }

    fn show_song(&self, playing: &meridian_media::Playing) {
        if self.popover.is_visible() {
            return;
        }
        let in_front = self
            .shell
            .wayland
            .windows()
            .into_iter()
            .find(|window| window.activated && !window.minimized);
        if in_front.is_some_and(|window| {
            window.fullscreen || same_app(&window.app_id, &playing.desktop_entry)
        }) {
            return;
        }
        if let Some(osd) = self.osd.borrow().as_ref() {
            osd.show_song(playing);
        }
    }

    fn show_osd(&self, icon: &str, level: Option<(f64, f64)>) {
        if let Some(osd) = self.osd.borrow().as_ref() {
            osd.show(icon, level);
        }
    }

    fn show_level(&self, icon: &str, level: f64, top: f64) {
        if !self.popover.is_visible() {
            self.show_osd(icon, Some((level, top)));
        }
    }

    fn run_key(&self, action: &str) {
        let media = self.media.borrow().clone();
        match action {
            "volume-up" => self.step_volume(self.key_volume_step()),
            "volume-down" => self.step_volume(-self.key_volume_step()),
            "volume-mute" => self.toggle_mute(),
            "mic-mute" => self.toggle_input_mute(),
            "brightness-up" => self.step_brightness(STEP),
            "brightness-down" => self.step_brightness(-STEP),
            "play-pause" => media.iter().for_each(|media| media.play_pause()),
            "next-track" => media.iter().for_each(|media| media.next()),
            "previous-track" => media.iter().for_each(|media| media.previous()),
            _ => {}
        }
    }

    fn toggle_mute(&self) {
        let services = self.services.borrow();
        let Some(audio) = services
            .audio
            .as_ref()
            .filter(|audio| bus::owned(Some(audio)))
        else {
            return;
        };
        let muted = !bus::flag(Some(audio), "Muted");
        bus::call(audio, "SetMuted", Some((muted,).to_variant()));
        let level = bus::level(Some(audio), "Volume");
        self.show_level(
            volume_icon(level, muted || level <= 0.0),
            if muted { 0.0 } else { level },
            self.top_volume().max(level),
        );
    }

    fn toggle_input_mute(&self) {
        let services = self.services.borrow();
        let Some(audio) = services
            .audio
            .as_ref()
            .filter(|audio| bus::owned(Some(audio)) && bus::flag(Some(audio), "HasInput"))
        else {
            return;
        };
        let muted = !bus::flag(Some(audio), "InputMuted");
        bus::call(audio, "SetInputMuted", Some((muted,).to_variant()));
        self.show_osd(
            if muted {
                "microphone-disabled-symbolic"
            } else {
                "audio-input-microphone-symbolic"
            },
            None,
        );
    }

    fn top_volume(&self) -> f64 {
        if self
            .sound_settings
            .as_ref()
            .is_some_and(|settings| settings.boolean("louder"))
        {
            LOUDER
        } else {
            1.0
        }
    }

    fn key_volume_step(&self) -> f64 {
        self.sound_settings.as_ref().map_or(STEP, |settings| {
            f64::from(settings.int("volume-step")) / 100.0
        })
    }

    fn stepped(last: &RefCell<KeyStep>, now: i64, current: f64, step: f64, most: f64) -> f64 {
        let mut last = last.borrow_mut();
        let catching_up = now - last.at < KEY_HOLD_USEC
            && last
                .known
                .iter()
                .any(|known| (known - current).abs() < 1e-3);
        let from = if catching_up {
            last.level
        } else {
            last.known = vec![current];
            current
        };
        let level = (from + step).clamp(0.0, most.max(from));
        last.level = level;
        last.at = now;
        last.known.push(level);
        level
    }

    fn step_volume(&self, step: f64) {
        let services = self.services.borrow();
        let Some(audio) = services
            .audio
            .as_ref()
            .filter(|audio| bus::owned(Some(audio)) && bus::flag(Some(audio), "Available"))
        else {
            return;
        };
        let level = Self::stepped(
            &self.key_volume,
            glib::monotonic_time(),
            bus::level(Some(audio), "Volume"),
            step,
            self.top_volume(),
        );
        bus::call(audio, "SetVolume", Some((level,).to_variant()));
        // After the volume set, so that it is heard at the new volume.
        bus::call(
            audio,
            "PlayIfQuiet",
            Some(("audio-volume-change",).to_variant()),
        );
        self.show_level(
            volume_icon(level, level <= 0.0),
            level,
            self.top_volume().max(level),
        );
    }

    fn step_brightness(&self, step: f64) {
        let services = self.services.borrow();
        let Some(backlight) = services.backlight.as_ref().filter(|backlight| {
            bus::owned(Some(backlight)) && bus::flag(Some(backlight), "Available")
        }) else {
            return;
        };
        let level = Self::stepped(
            &self.key_brightness,
            glib::monotonic_time(),
            bus::level(Some(backlight), "Brightness"),
            step,
            1.0,
        )
        .min(1.0);
        bus::call(backlight, "SetBrightness", Some((level,).to_variant()));
        self.show_level("display-brightness-symbolic", level, 1.0);
    }
}

fn same_app(app_id: &str, entry: &str) -> bool {
    let name = |id: &str| {
        id.trim_end_matches(".desktop")
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_lowercase()
    };
    !entry.is_empty() && name(app_id) == name(entry)
}

fn display_title(connector: &str) -> String {
    let monitors = gtk::gdk::Display::default().map(|display| display.monitors());
    monitors
        .iter()
        .flat_map(|monitors| monitors.iter::<gtk::gdk::Monitor>().flatten())
        .find(|monitor| monitor.connector().as_deref() == Some(connector))
        .and_then(|monitor| monitor.description().or_else(|| monitor.model()))
        .map_or_else(|| connector.to_owned(), |name| name.to_string())
}

impl Drop for ControlCenter {
    fn drop(&mut self) {
        for name in KEY_ACTIONS.iter().chain([&BRIGHTNESS_OSD]) {
            self.application.remove_action(name);
        }
        for task in self.starting.take() {
            task.abort();
        }
        if let Some(inhibitor) = self.inhibitor.take() {
            inhibitor.destroy();
        }
    }
}

fn inset_tiles(glass: &Rc<Glass>, widget: &gtk::Widget) {
    let corners = if [
        "tile",
        "wide-tile",
        "small-tile",
        "circle",
        "tile-icon",
        "badge",
        "edit-pill",
    ]
    .iter()
    .any(|class| widget.has_css_class(class))
    {
        Some(Corners::Pill)
    } else if widget.has_css_class("media") {
        Some(Corners::Radius(30))
    } else if widget.has_css_class("slider-card") {
        Some(Corners::Radius(24))
    } else if widget.has_css_class("cover") {
        Some(Corners::Radius(10))
    } else {
        None
    };
    if let Some(corners) = corners {
        glass.make(widget, corners, Tier::Inset);
    }
    let mut child = widget.first_child();
    while let Some(part) = child {
        inset_tiles(glass, &part);
        child = part.next_sibling();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    AtOnce,
    Out,
    Back,
}

/// A page as small as it is where it comes out of what opened it, `from`
/// there on the pages. Measured, as one just shown is laid out only with
/// the next frame.
fn folded(page: &Slide, from: (f64, f64)) -> Pose {
    let width = page
        .parent()
        .map_or_else(|| page.width(), |pages| pages.width());
    let height = page.measure(gtk::Orientation::Vertical, width).1;
    Pose::scaled_about(PAGE_FOLDED, from, (f64::from(width), f64::from(height)))
}

fn controls(glass: &Rc<Glass>) -> Rc<Grid> {
    let glass = Rc::clone(glass);
    Grid::new(move |grid| {
        if grid.native().is_some() {
            inset_tiles(&glass, grid);
        }
    })
}

fn card_parts() -> (gtk::Box, Uncovering, gtk::Stack, motion::Unfold) {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["control-center"])
        // As tall as what is on it, though that would take more: the room
        // under the card is not the card's.
        .vexpand(false)
        .build();
    let pages = gtk::Stack::builder()
        .hhomogeneous(true)
        .vhomogeneous(false)
        .build();
    let uncovering = Uncovering::new(&pages);
    let unfold = motion::Unfold::new(&card, &pages);
    (card, uncovering, pages, unfold)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::{ControlCenter, KeyStep, same_app};

    #[test]
    fn a_window_and_a_desktop_entry_name_one_app_by_their_last_part() {
        assert!(same_app("org.mozilla.firefox", "firefox"));
        assert!(same_app("Spotify", "spotify.desktop"));
        assert!(!same_app("firefox", ""));
        assert!(!same_app("org.gnome.Music", "org.gnome.Totem"));
    }

    #[test]
    fn a_held_key_steps_on_from_what_it_set() {
        let last = RefCell::new(KeyStep::default());
        assert!((ControlCenter::stepped(&last, 10_000_000, 0.5, 0.05, 1.0) - 0.55).abs() < 1e-9);
        // The service has not caught up yet.
        assert!((ControlCenter::stepped(&last, 10_100_000, 0.5, 0.05, 1.0) - 0.6).abs() < 1e-9);
        // Let go for long, it starts from what the service says.
        assert!((ControlCenter::stepped(&last, 20_000_000, 0.3, 0.05, 1.0) - 0.35).abs() < 1e-9);
    }

    #[test]
    fn a_key_steps_on_from_a_level_set_elsewhere_meanwhile() {
        let last = RefCell::new(KeyStep::default());
        assert!((ControlCenter::stepped(&last, 10_000_000, 0.1, -0.05, 1.0) - 0.05).abs() < 1e-9);
        // Caught up with the key, then turned up with the slider, all
        // within the moment a held key would take.
        assert!((ControlCenter::stepped(&last, 10_100_000, 0.8, -0.05, 1.0) - 0.75).abs() < 1e-9);
    }

    #[test]
    fn keys_go_no_louder_than_normal_unless_it_already_is() {
        let last = RefCell::new(KeyStep::default());
        assert!((ControlCenter::stepped(&last, 10_000_000, 0.98, 0.05, 1.0) - 1.0).abs() < 1e-9);
        let last = RefCell::new(KeyStep::default());
        assert!((ControlCenter::stepped(&last, 10_000_000, 1.2, 0.05, 1.0) - 1.2).abs() < 1e-9);
        assert!((ControlCenter::stepped(&last, 30_000_000, 0.02, -0.05, 1.0)).abs() < 1e-9);
    }
}
