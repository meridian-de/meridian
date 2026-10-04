//! A sidebar of pages beside the one that is open; on a narrow window the
//! sidebar and the page take turns.

use std::rc::Rc;

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_noop};

use crate::{
    appearance, autostart, behaviour, date_time, default_apps, displays, dock, keyboard, mouse,
    multitasking, network, notifications, passwords, power, privacy, rows::builder, rows::object,
    screen_time, search, shortcuts, sound, topbar, window_rules,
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

const PAGES: [Page; 21] = [
    page(
        "appearance",
        gettext_noop("Appearance"),
        "preferences-desktop-appearance-symbolic",
        appearance::page,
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

struct Header {
    content: adw::NavigationPage,
    bar: adw::HeaderBar,
    back: gtk::Button,
}

impl Header {
    fn show(&self, pages: &adw::ViewStack) {
        let subpage = subpage(pages);
        let title = match &subpage {
            Some((_, page)) => page.title(),
            None => pages
                .visible_child()
                .and_then(|child| pages.page(&child).title())
                .unwrap_or_default(),
        };
        self.content.set_title(&title);
        self.back.set_visible(subpage.is_some());
        // The split view's own way back, when it is narrow, would go past it.
        self.bar.set_show_back_button(subpage.is_none());
    }
}

fn subpage(pages: &adw::ViewStack) -> Option<(adw::NavigationView, adw::NavigationPage)> {
    let navigation = pages
        .visible_child()
        .and_downcast::<adw::Bin>()?
        .child()
        .and_downcast::<adw::NavigationView>()?;
    let page = navigation.visible_page()?;
    navigation.previous_page(&page)?;
    Some((navigation, page))
}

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
    let header = Rc::new(Header {
        content,
        bar: object(&builder, "content_header"),
        back: object(&builder, "back"),
    });
    let build_shown = {
        let header = Rc::clone(&header);
        Rc::new(move |pages: &adw::ViewStack| {
            let Some(holder) = pages
                .visible_child()
                .and_downcast::<adw::Bin>()
                .filter(|holder| holder.is_mapped() && holder.child().is_none())
            else {
                return;
            };
            let name = pages.page(&holder).name().unwrap_or_default();
            let Some(page) = PAGES.iter().find(|page| page.name == name) else {
                return;
            };
            let built = (page.build)();
            if let Some(navigation) = built.downcast_ref::<adw::NavigationView>() {
                let (header, pages) = (Rc::clone(&header), pages.downgrade());
                navigation.connect_visible_page_notify(move |_| {
                    if let Some(pages) = pages.upgrade() {
                        header.show(&pages);
                    }
                });
            }
            holder.set_child(Some(&built));
        })
    };
    let (shown, build) = (pages.clone(), Rc::clone(&build_shown));
    window.connect_map(move |_| build(&shown));
    pages.connect_visible_child_notify(move |pages| build_shown(pages));
    header.show(&pages);
    let showing = Rc::clone(&header);
    pages.connect_visible_child_notify(move |pages| showing.show(pages));
    let shown = pages.clone();
    header.back.connect_clicked(move |_| {
        if let Some((navigation, _)) = subpage(&shown) {
            navigation.pop();
        }
    });
    let shown = split_view.clone();
    object::<adw::ViewSwitcherSidebar>(&builder, "sidebar")
        .connect_activated(move |_| shown.set_show_content(true));
    let show_page = gio::SimpleAction::new("show-page", Some(glib::VariantTy::STRING));
    show_page.connect_activate(move |_, page| {
        let page = page.and_then(glib::Variant::str).unwrap_or_default();
        if pages.child_by_name(page).is_some() {
            pages.set_visible_child_name(page);
            // Asked for by name, a page shows itself rather than a subpage
            // left open in it.
            if let Some((navigation, _)) = subpage(&pages) {
                while navigation.pop() {}
            }
            split_view.set_show_content(true);
        }
    });
    window.add_action(&show_page);
    window
}
