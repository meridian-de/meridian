//! A sidebar of pages beside the one that is open; on a narrow window the
//! sidebar and the page take turns.

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_noop};

use crate::{
    appearance, autostart, behaviour, date_time, default_apps, displays, dock, fonts, keyboard,
    mouse, multitasking, network, notifications, passwords, power, privacy, rows::builder,
    rows::object, screen_time, search, shortcuts, sound, themes, topbar, window_rules,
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

const PAGES: [Page; 23] = [
    page(
        "appearance",
        gettext_noop("Appearance"),
        "preferences-desktop-appearance-symbolic",
        appearance::page,
    ),
    page(
        "themes",
        gettext_noop("Themes"),
        "applications-graphics-symbolic",
        themes::page,
    ),
    page(
        "fonts",
        gettext_noop("Fonts"),
        "preferences-desktop-font-symbolic",
        fonts::page,
    ),
    page(
        "network",
        gettext_noop("Network & Bluetooth"),
        "network-wireless-symbolic",
        network::page,
    ),
    page(
        "displays",
        gettext_noop("Displays"),
        "video-display-symbolic",
        displays::page,
    ),
    page(
        "sound",
        gettext_noop("Sound"),
        "audio-speakers-symbolic",
        sound::page,
    ),
    page(
        "notifications",
        gettext_noop("Notifications"),
        "preferences-system-notifications-symbolic",
        notifications::page,
    ),
    page(
        "panel",
        gettext_noop("Panel"),
        "go-top-symbolic",
        topbar::page,
    ),
    page(
        "dock",
        gettext_noop("Dock"),
        "user-bookmarks-symbolic",
        dock::page,
    ),
    page(
        "search",
        gettext_noop("Search"),
        "system-search-symbolic",
        search::page,
    ),
    page(
        "keyboard",
        gettext_noop("Keyboard"),
        "input-keyboard-symbolic",
        keyboard::page,
    ),
    page(
        "shortcuts",
        gettext_noop("Keyboard Shortcuts"),
        "preferences-desktop-keyboard-shortcuts-symbolic",
        shortcuts::page,
    ),
    page(
        "mouse",
        gettext_noop("Mouse & Touchpad"),
        "input-mouse-symbolic",
        mouse::page,
    ),
    page(
        "multitasking",
        gettext_noop("Multitasking"),
        "preferences-desktop-multitasking-symbolic",
        multitasking::page,
    ),
    page(
        "behaviour",
        gettext_noop("Behaviour"),
        "preferences-system-symbolic",
        behaviour::page,
    ),
    page(
        "window-rules",
        gettext_noop("Window Rules"),
        "focus-windows-symbolic",
        window_rules::page,
    ),
    page(
        "power",
        gettext_noop("Power"),
        "power-profile-balanced-symbolic",
        power::page,
    ),
    page(
        "screen-time",
        gettext_noop("Screen Time"),
        "screen-time-symbolic",
        screen_time::page,
    ),
    page(
        "default-apps",
        gettext_noop("Default Apps"),
        "application-x-addon-symbolic",
        default_apps::page,
    ),
    page(
        "date-time",
        gettext_noop("Date & Time"),
        "preferences-system-time-symbolic",
        date_time::page,
    ),
    page(
        "autostart",
        gettext_noop("Autostart"),
        "system-run-symbolic",
        autostart::page,
    ),
    page(
        "privacy",
        gettext_noop("Privacy"),
        "preferences-system-privacy-symbolic",
        privacy::page,
    ),
    page(
        "passwords",
        gettext_noop("Passwords"),
        "dialog-password-symbolic",
        passwords::page,
    ),
];

pub fn new(application: &adw::Application) -> adw::ApplicationWindow {
    let builder = builder("window");
    let window: adw::ApplicationWindow = object(&builder, "window");
    let split_view: adw::NavigationSplitView = object(&builder, "split_view");
    let content: adw::NavigationPage = object(&builder, "content_page");
    let pages: adw::ViewStack = object(&builder, "pages");
    window.set_application(Some(application));

    // Pages are built the first time they are shown, once the window is:
    // building all of them held its first frame back.
    for page in PAGES {
        pages.add_titled_with_icon(
            &adw::Bin::new(),
            Some(page.name),
            &gettext(page.title),
            page.icon,
        );
    }
    let build_shown = |pages: &adw::ViewStack| {
        let Some(holder) = pages
            .visible_child()
            .and_downcast::<adw::Bin>()
            .filter(|holder| holder.is_mapped() && holder.child().is_none())
        else {
            return;
        };
        let name = pages.page(&holder).name().unwrap_or_default();
        if let Some(page) = PAGES.iter().find(|page| page.name == name) {
            holder.set_child(Some(&(page.build)()));
        }
    };
    let shown = pages.clone();
    window.connect_map(move |_| build_shown(&shown));
    pages.connect_visible_child_notify(build_shown);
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
