//! What the lock screen and the login screen show alike on each monitor:
//! the time and the date at the top; at the bottom the person, the password
//! with the keyboard layout beside it and the line under it; and in the
//! corner the battery, the desktop to start where there is a choice, the
//! on-screen keys and the power. All of it rises above the on-screen keys
//! while they are docked on its monitor. Lock surfaces have nothing a
//! popover could be put on, so the menus open on the screen itself.

mod battery;
mod keyboard;
pub mod look;

use adw::prelude::*;
use meridian_i18n::gettext;
use meridian_motion::{Fade, Spring};

use crate::look::{Feedback, column, label};
pub use crate::{
    battery::Battery,
    keyboard::{Keyboard, Keys, switch_layout, tell_meridian},
};

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";
const MENU_GAP: f32 = 8.0;
/// How far the corner keeps from the monitor's edges.
const CORNER_MARGIN: i32 = 24;

/// What the power button offers. The login screen offers it all, logind
/// asking for a password where it must. The lock offers only Suspend, and
/// never lets logind ask, since nothing could show above the lock.
#[derive(Clone, Copy)]
pub enum Power {
    All,
    Suspend,
}

pub struct Face {
    pub window: gtk::Window,
    /// The face over what shows behind it, its child.
    pub layers: gtk::Overlay,
    pub content: gtk::CenterBox,
    pub top: gtk::Box,
    pub clock: gtk::Label,
    pub date: gtk::Label,
    pub prompt: gtk::Box,
    pub avatar: adw::Avatar,
    pub name: gtk::Label,
    /// The name, which picks someone else on the login screen.
    pub person: gtk::Button,
    pub entry: gtk::PasswordEntry,
    pub feedback: Feedback,
    layout: LayoutSwitch,
    pub corner: Corner,
    connector: Option<String>,
}

impl Face {
    /// A window with the face for `monitor`, the password editing
    /// `password`.
    pub fn new(
        password: &gtk::PasswordEntryBuffer,
        power: Power,
        monitor: &gtk::gdk::Monitor,
    ) -> Self {
        let window = gtk::Window::new();
        window.add_css_class("lock-screen");
        let top = column("lock-top");
        let clock = label("", "lock-clock");
        let date = label("", "lock-date");
        top.append(&clock);
        top.append(&date);

        let prompt = column("lock-prompt");
        let avatar = adw::Avatar::new(108, None, true);
        prompt.append(&avatar);
        let name = label("", "title-3");
        let person = gtk::Button::builder()
            .child(&name)
            .css_classes(["flat"])
            .halign(gtk::Align::Center)
            .can_target(false)
            .focusable(false)
            .build();
        person.set_margin_bottom(4);
        prompt.append(&person);
        let entry = look::password_entry(password);
        let layers = gtk::Overlay::new();
        let layout = LayoutSwitch::new(&layers);
        // The password stays in the middle, the layout beside it.
        let typing = gtk::CenterBox::builder()
            .center_widget(&entry)
            .end_widget(&layout.button)
            .build();
        prompt.append(&typing);
        let feedback = Feedback::new();
        prompt.append(&feedback.stack);

        let content = gtk::CenterBox::builder()
            .orientation(gtk::Orientation::Vertical)
            .start_widget(&top)
            .build();
        layers.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
        layers.add_overlay(&content);
        layers.add_overlay(&layout.list);
        let corner = Corner::new(power, &feedback);
        layers.add_overlay(&corner.widget);
        window.set_child(Some(&layers));

        let face = Self {
            window,
            layers,
            content,
            top,
            clock,
            date,
            prompt,
            avatar,
            name,
            person,
            entry,
            feedback,
            layout,
            corner,
            connector: monitor.connector().map(Into::into),
        };
        face.open_one_menu_at_a_time();
        face.set_bottom(&face.prompt);
        face
    }

    fn open_one_menu_at_a_time(&self) {
        let toggles = [
            self.layout.button.clone(),
            self.corner.desktop.clone(),
            self.corner.power.clone(),
        ];
        for (index, button) in toggles.iter().enumerate() {
            let (toggles, entry) = (toggles.clone(), self.entry.clone());
            let layout_menu = self.layout.menu.clone();
            let (corner_menu, pages) = (self.corner.menu.clone(), self.corner.pages.clone());
            button.connect_toggled(move |button| {
                if button.is_active() {
                    for (other, toggle) in toggles.iter().enumerate() {
                        if other != index {
                            toggle.set_active(false);
                        }
                    }
                    match index {
                        0 => layout_menu.show(true),
                        1 => pages.set_visible_child_name("desktops"),
                        _ => pages.set_visible_child_name("power"),
                    }
                    if index > 0 {
                        corner_menu.show(true);
                    }
                } else {
                    if index == 0 {
                        layout_menu.show(false);
                    } else if !toggles[1].is_active() && !toggles[2].is_active() {
                        corner_menu.show(false);
                    }
                    if toggles.iter().all(|toggle| !toggle.is_active()) {
                        entry.grab_focus();
                    }
                }
            });
        }
    }

    /// Puts `bottom` at the foot of the face, in place of the prompt.
    pub fn set_bottom(&self, bottom: &impl IsA<gtk::Widget>) {
        if let Some(earlier) = self.content.end_widget() {
            earlier.remove_css_class("lock-bottom");
        }
        bottom.add_css_class("lock-bottom");
        bottom.set_valign(gtk::Align::End);
        self.content.set_end_widget(Some(bottom));
    }

    /// Closes the menu open, if one is.
    pub fn close_menu(&self) -> bool {
        let toggles = [
            &self.layout.button,
            &self.corner.desktop,
            &self.corner.power,
        ];
        let open = toggles.iter().any(|toggle| toggle.is_active());
        for toggle in toggles {
            toggle.set_active(false);
        }
        open
    }

    pub fn show_time(&self, (time, date): &(String, String)) {
        self.clock.set_text(time);
        self.date.set_text(date);
    }

    /// The layout in use beside the password, the others in its menu, and
    /// whether Caps Lock is on under it.
    pub fn show_keyboard(&self, keyboard: &Keyboard) {
        self.feedback.set_caps_lock(keyboard.caps_lock());
        self.show_keys(&keyboard.keys());
        let layouts = keyboard.layouts();
        let LayoutSwitch {
            button, name, list, ..
        } = &self.layout;
        button.set_visible(layouts.names.len() > 1);
        let shown = layouts.active.saturating_sub(1);
        name.set_text(layouts.short.get(shown).map_or("", String::as_str));
        button.set_tooltip_text(layouts.names.get(shown).map(String::as_str));
        while let Some(row) = list.first_child() {
            list.remove(&row);
        }
        let mut group: Option<gtk::CheckButton> = None;
        for (index, name) in layouts.names.iter().enumerate() {
            let check = gtk::CheckButton::builder()
                .label(name)
                .active(index == shown)
                .build();
            check.set_group(group.as_ref());
            group.get_or_insert_with(|| check.clone());
            let opened = button.clone();
            check.connect_toggled(move |check| {
                if check.is_active() {
                    keyboard::switch_layout(index + 1);
                    opened.set_active(false);
                }
            });
            list.append(&check);
        }
    }

    fn show_keys(&self, keys: &Keys) {
        self.corner.keys.set_visible(keys.available);
        let height = if keys.output.is_some() && keys.output == self.connector {
            keys.height.max(0)
        } else {
            0
        };
        self.content.set_margin_bottom(height);
        self.corner.widget.set_margin_bottom(CORNER_MARGIN + height);
    }

    pub fn show_battery(&self, battery: &Battery) {
        let Corner {
            battery: shown,
            battery_icon,
            battery_level,
            ..
        } = &self.corner;
        let level = battery.level();
        shown.set_visible(level.is_some());
        if let Some(level) = level {
            battery_icon.set_icon_name(Some(&level.icon));
            battery_level.set_text(&format!("{} %", level.percentage.round()));
        }
    }
}

struct LayoutSwitch {
    button: gtk::ToggleButton,
    name: gtk::Label,
    list: gtk::Box,
    menu: Menu,
}

impl LayoutSwitch {
    fn new(layers: &gtk::Overlay) -> Self {
        let name = gtk::Label::builder().width_chars(2).xalign(0.5).build();
        let button = gtk::ToggleButton::builder()
            .child(&name)
            .valign(gtk::Align::Center)
            .visible(false)
            .css_classes(["lock-layout"])
            .build();
        button.set_margin_start(8);
        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["lock-menu"])
            .build();
        let menu = Menu::new(&list);
        let (above, under) = (list.clone(), button.clone());
        layers.connect_get_child_position(move |layers, child| {
            if child != above.upcast_ref::<gtk::Widget>() {
                return None;
            }
            let bounds = under.compute_bounds(layers)?;
            let (_, natural) = child.preferred_size();
            let (width, height) = (natural.width(), natural.height());
            let x = bounds.x() + (bounds.width() - width as f32) / 2.0;
            let y = bounds.y() - height as f32 - MENU_GAP;
            Some(gtk::gdk::Rectangle::new(
                x.max(0.0) as i32,
                y.max(0.0) as i32,
                width,
                height,
            ))
        });
        Self {
            button,
            name,
            list,
            menu,
        }
    }
}

/// The corner: the battery, the desktop to start and the power, and the
/// menu the last two open above them.
pub struct Corner {
    widget: gtk::Box,
    menu: Menu,
    pages: gtk::Stack,
    battery: gtk::Box,
    battery_icon: gtk::Image,
    battery_level: gtk::Label,
    pub desktops: gtk::Box,
    pub desktop: gtk::ToggleButton,
    pub desktop_name: gtk::Label,
    keys: gtk::Button,
    power: gtk::ToggleButton,
}

impl Corner {
    fn new(power: Power, feedback: &Feedback) -> Self {
        let battery_icon = gtk::Image::new();
        let battery_level = gtk::Label::new(None);
        let battery = gtk::Box::builder()
            .spacing(4)
            .valign(gtk::Align::Center)
            .visible(false)
            .css_classes(["lock-battery"])
            .build();
        battery.append(&battery_icon);
        battery.append(&battery_level);
        battery.set_margin_end(4);
        let desktops = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let desktop_name = gtk::Label::new(None);
        let desktop_shown = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        desktop_shown.append(&desktop_name);
        desktop_shown.append(&gtk::Image::from_icon_name("pan-up-symbolic"));
        let desktop = gtk::ToggleButton::builder()
            .child(&desktop_shown)
            .tooltip_text(gettext("Desktop"))
            .visible(false)
            .css_classes(["flat", "lock-desktop"])
            .build();
        let keys = gtk::Button::builder()
            .icon_name("input-keyboard-symbolic")
            .tooltip_text(gettext("On-Screen Keyboard"))
            .visible(false)
            .focus_on_click(false)
            .css_classes(["circular", "flat"])
            .build();
        keys.connect_clicked(|_| tell_meridian("on-screen-keyboard toggle"));
        let power_button = gtk::ToggleButton::builder()
            .icon_name("system-shutdown-symbolic")
            .tooltip_text(match power {
                Power::All => gettext("Power Off, Restart or Suspend"),
                Power::Suspend => gettext("Suspend"),
            })
            .css_classes(["circular", "flat"])
            .build();
        let pages = gtk::Stack::builder()
            .vhomogeneous(false)
            .hhomogeneous(false)
            .halign(gtk::Align::End)
            .css_classes(["lock-menu"])
            .build();
        pages.add_named(&desktops, Some("desktops"));
        pages.add_named(&power_menu(power, feedback, &power_button), Some("power"));
        let menu = Menu::new(&pages);
        let buttons = gtk::Box::builder()
            .spacing(8)
            .halign(gtk::Align::End)
            .build();
        buttons.append(&battery);
        buttons.append(&desktop);
        buttons.append(&keys);
        buttons.append(&power_button);
        let widget = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .margin_end(CORNER_MARGIN)
            .margin_bottom(CORNER_MARGIN)
            .build();
        widget.append(&pages);
        widget.append(&buttons);
        Self {
            widget,
            menu,
            pages,
            battery,
            battery_icon,
            battery_level,
            desktops,
            desktop,
            desktop_name,
            keys,
            power: power_button,
        }
    }
}

#[derive(Clone)]
struct Menu {
    widget: gtk::Widget,
    fade: Fade,
}

impl Menu {
    fn new(widget: &impl IsA<gtk::Widget>) -> Self {
        widget.set_visible(false);
        Self {
            widget: widget.clone().upcast(),
            fade: Fade::new(widget),
        }
    }

    fn show(&self, shown: bool) {
        if shown {
            self.widget.set_visible(true);
            self.fade.set(true);
            return;
        }
        let widget = self.widget.downgrade();
        self.fade.to(false, Spring::SWIFT, move || {
            if let Some(widget) = widget.upgrade() {
                widget.set_visible(false);
            }
        });
    }
}

fn power_menu(power: Power, feedback: &Feedback, opened: &gtk::ToggleButton) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let mut actions = vec![(gettext("Suspend"), "Suspend")];
    if matches!(power, Power::All) {
        actions.push((gettext("Restart"), "Reboot"));
        actions.push((gettext("Power Off"), "PowerOff"));
    }
    for (label, method) in actions {
        let button = gtk::Button::builder()
            .label(label)
            .css_classes(["flat"])
            .build();
        let (stack, status) = (feedback.stack.clone(), feedback.status.clone());
        let opened = opened.clone();
        button.connect_clicked(move |_| {
            opened.set_active(false);
            let (stack, status) = (stack.clone(), status.clone());
            ask_logind(method, power, move |refused| {
                status.set_text(&refused);
                stack.set_visible_child(&status);
            });
        });
        list.append(&button);
    }
    list
}

fn ask_logind(method: &'static str, power: Power, refused: impl FnOnce(String) + 'static) {
    glib::spawn_future_local(async move {
        let bus = match gio::bus_get_future(gio::BusType::System).await {
            Ok(bus) => bus,
            Err(error) => {
                tracing::warn!("no system bus to {method} on: {error}");
                return;
            }
        };
        let interactive = matches!(power, Power::All);
        if let Err(error) = bus
            .call_future(
                Some(LOGIND),
                LOGIND_PATH,
                LOGIND_MANAGER,
                method,
                Some(&(interactive,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
        {
            tracing::warn!("logind refused to {method}: {error}");
            if !interactive {
                refused(gettext("Not allowed while locked"));
            }
        }
    });
}
