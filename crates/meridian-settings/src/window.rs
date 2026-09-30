//! A sidebar of pages beside the one that is open; on a narrow window the
//! sidebar and the page take turns.

use adw::prelude::*;

use crate::{
    appearance, autostart, behaviour, date_time, default_apps, displays, dock, keyboard, mouse,
    multitasking, network, notifications, power, rows::builder, rows::object, screen_time, search,
    shortcuts, sound, topbar, window_rules,
};

struct Page {
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    build: fn() -> gtk::Widget,
}

const fn page(
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    build: fn() -> gtk::Widget,
) -> Page {
    Page {
        name,
        title,
        icon,
        build,
    }
}

const PAGES: [Page; 19] = [
    page(
        "appearance",
        "Appearance",
        "preferences-desktop-appearance-symbolic",
        appearance::page,
    ),
    page(
        "network",
        "Network & Bluetooth",
        "network-wireless-symbolic",
        network::page,
    ),
    page(
        "displays",
        "Displays",
        "video-display-symbolic",
        displays::page,
    ),
    page("sound", "Sound", "audio-speakers-symbolic", sound::page),
    page(
        "notifications",
        "Notifications",
        "preferences-system-notifications-symbolic",
        notifications::page,
    ),
    page("panel", "Panel", "go-top-symbolic", topbar::page),
    page("dock", "Dock", "user-bookmarks-symbolic", dock::page),
    page("search", "Search", "system-search-symbolic", search::page),
    page(
        "keyboard",
        "Keyboard",
        "input-keyboard-symbolic",
        keyboard::page,
    ),
    page(
        "shortcuts",
        "Keyboard Shortcuts",
        "preferences-desktop-keyboard-shortcuts-symbolic",
        shortcuts::page,
    ),
    page(
        "mouse",
        "Mouse & Touchpad",
        "input-mouse-symbolic",
        mouse::page,
    ),
    page(
        "multitasking",
        "Multitasking",
        "preferences-desktop-multitasking-symbolic",
        multitasking::page,
    ),
    page(
        "behaviour",
        "Behaviour",
        "preferences-system-symbolic",
        behaviour::page,
    ),
    page(
        "window-rules",
        "Window Rules",
        "focus-windows-symbolic",
        window_rules::page,
    ),
    page(
        "power",
        "Power",
        "power-profile-balanced-symbolic",
        power::page,
    ),
    page(
        "screen-time",
        "Screen Time",
        "screen-time-symbolic",
        screen_time::page,
    ),
    page(
        "default-apps",
        "Default Apps",
        "application-x-addon-symbolic",
        default_apps::page,
    ),
    page(
        "date-time",
        "Date & Time",
        "preferences-system-time-symbolic",
        date_time::page,
    ),
    page(
        "autostart",
        "Autostart",
        "system-run-symbolic",
        autostart::page,
    ),
];

pub fn new(application: &adw::Application) -> adw::ApplicationWindow {
    let builder = builder("window");
    let window: adw::ApplicationWindow = object(&builder, "window");
    let split_view: adw::NavigationSplitView = object(&builder, "split_view");
    let content: adw::NavigationPage = object(&builder, "content_page");
    let pages: adw::ViewStack = object(&builder, "pages");
    window.set_application(Some(application));

    for page in PAGES {
        pages.add_titled_with_icon(&(page.build)(), Some(page.name), page.title, page.icon);
    }
    let show_title = move |pages: &adw::ViewStack| {
        if let Some(child) = pages.visible_child() {
            content.set_title(&pages.page(&child).title().unwrap_or_default());
        }
    };
    show_title(&pages);
    pages.connect_visible_child_notify(show_title);
    let shown = split_view.clone();
    object::<adw::ViewSwitcherSidebar>(&builder, "sidebar")
        .connect_activated(move |_| shown.set_show_content(true));
    let show_page = gio::SimpleAction::new("show-page", Some(glib::VariantTy::STRING));
    show_page.connect_activate(move |_, page| {
        let page = page.and_then(glib::Variant::str).unwrap_or_default();
        if pages.child_by_name(page).is_some() {
            pages.set_visible_child_name(page);
            split_view.set_show_content(true);
        }
    });
    window.add_action(&show_page);
    window
}
