use std::{cell::Cell, rc::Rc};

use super::noop_run;
use crate::{
    WidgetLayout,
    about::About,
    app_window::{AppWindow, AppWindowMessage, Body, INFO_KEY, Page},
    draw::drawn,
    focus,
    i18n::tr,
    menu::MenuItem,
    shortcuts::ShortcutSection,
    surface::WindowOptions,
    view::{Keystroke, Keysym, Modifiers, empty, label},
};

#[test]
fn body_shortcut_in_registers_key_and_merges_duplicate_sections() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let win =
        AppWindow::on_run(None, About::default(), &noop_run()).shortcuts(vec![ShortcutSection {
            title: tr!("general"),
            shortcuts: vec![("New Tab".to_owned(), vec!["<Control>t".to_owned()])],
        }]);
    let body = Body::page(Page::new(empty().expand()))
        .shortcut_in(tr!("general"), "Save", "<Control>s", "save")
        .shortcut_in("View", "Refresh", "<Control>r", "refresh");
    let surface = win.managed_window(
        "main",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let mut root = drawn(surface.into_root(), 800.0, 600.0);
    let ctrl = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    let mut told = Vec::new();
    let mut focus = focus::Focus::default();
    let mut typesetter = meridian_text::Typesetter::default();
    focus.key(
        &mut root,
        &Keystroke {
            keysym: Keysym::s,
            plain: Keysym::s,
            text: "s".to_owned(),
            modifiers: ctrl,
            pressed: true,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        },
        &mut typesetter,
        &mut told,
    );
    focus.key(
        &mut root,
        &Keystroke {
            keysym: Keysym::r,
            plain: Keysym::r,
            text: "r".to_owned(),
            modifiers: ctrl,
            pressed: true,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        },
        &mut typesetter,
        &mut told,
    );
    assert_eq!(told, vec!["save", "refresh"]);

    let all = win.all_shortcuts();
    let general_count = all.iter().filter(|s| s.title == tr!("general")).count();
    assert_eq!(general_count, 1, "General sections must be merged: {all:?}");
    let general = all.iter().find(|s| s.title == tr!("general")).unwrap();
    assert!(general.shortcuts.iter().any(|(l, _)| l == "New Tab"));
    assert!(general.shortcuts.iter().any(|(l, _)| l == "Save"));
    assert!(all.iter().any(|s| s.title == "View"));
}

#[test]
fn body_shortcuts_overrides_startup_sections_live_while_dialog_is_open() {
    fn collect_labels<M>(node: &crate::tree::Node<M>, out: &mut Vec<String>) {
        if let crate::tree::Shown::Label(lbl) = &node.shown {
            out.push(lbl.label.text.clone());
        }
        for child in &node.children {
            collect_labels(child, out);
        }
    }

    let _loop = meridian_loop::Loop::new().expect("loop");
    let style = meridian_style::Style::new(meridian_style::Choices::default());
    let mut win =
        AppWindow::on_run(None, About::default(), &noop_run()).shortcuts(vec![ShortcutSection {
            title: "Startup".to_owned(),
            shortcuts: vec![
                ("Old Action".to_owned(), vec!["<Control>o".to_owned()]),
                ("Custom Close".to_owned(), vec!["<Control>w".to_owned()]),
            ],
        }]);
    win.update(AppWindowMessage::Shortcuts);

    let render_labels = |win: &AppWindow, body: Body<&'static str>| {
        let root = drawn(
            win.managed_window(
                "main",
                WindowOptions::default(),
                body,
                noop_run(),
                Rc::new(|| {}),
                1.0,
            )
            .into_root()
            .styled_in(&style),
            800.0,
            600.0,
        );
        let mut labels = Vec::new();
        collect_labels(&root, &mut labels);
        labels
    };

    let close_label = tr!("close-window");

    let initial = render_labels(&win, Body::page(Page::new(empty().expand())));
    assert!(initial.iter().any(|l| l == "Old Action"));
    assert!(initial.iter().any(|l| l == "Custom Close"));
    assert!(!initial.iter().any(|l| l == &close_label));

    let live_one = render_labels(
        &win,
        Body::page(Page::new(empty().expand())).shortcuts(vec![ShortcutSection {
            title: "Dynamic".to_owned(),
            shortcuts: vec![("Live Reload".to_owned(), vec!["<Control>r".to_owned()])],
        }]),
    );
    assert!(
        live_one.iter().any(|l| l == "Live Reload"),
        "open shortcuts dialog must display Body::shortcuts sections"
    );
    assert!(
        !live_one.iter().any(|l| l == "Old Action"),
        "Body::shortcuts must override startup sections"
    );
    assert!(
        live_one.iter().any(|l| l == &close_label),
        "replacing startup <Control>w restores built-in Close Window"
    );

    let live_two = render_labels(
        &win,
        Body::page(Page::new(empty().expand())).shortcuts(vec![ShortcutSection {
            title: "Dynamic".to_owned(),
            shortcuts: vec![("Second Action".to_owned(), vec!["<Control>b".to_owned()])],
        }]),
    );
    assert!(live_two.iter().any(|l| l == "Second Action"));
    assert!(!live_two.iter().any(|l| l == "Live Reload"));

    let cleared = render_labels(
        &win,
        Body::page(Page::new(empty().expand()))
            .shortcuts(Vec::new())
            .shortcut_in("Editing", "Save", "<Control>s", "save"),
    );
    assert!(cleared.iter().any(|l| l == "Save"));
    assert!(!cleared.iter().any(|l| l == "Old Action"));
    assert!(!cleared.iter().any(|l| l == "Second Action"));
    assert!(cleared.iter().any(|l| l == &close_label));

    let restored = render_labels(&win, Body::page(Page::new(empty().expand())));
    assert!(restored.iter().any(|l| l == "Old Action"));
    assert!(!restored.iter().any(|l| l == "Save"));
}

#[test]
fn body_default_shortcuts_false_omits_builtin_window_shortcuts() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let win = AppWindow::on_run(None, About::default(), &noop_run());
    let body = Body::page(Page::new(empty::<&'static str>().expand())).default_shortcuts(false);
    let surface = win.managed_window(
        "no_defaults",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let _root = drawn(surface.into_root(), 800.0, 600.0);
    let all = win.all_shortcuts();
    assert!(
        all.is_empty(),
        "no default shortcuts or empty General section: {all:?}"
    );

    let localized =
        AppWindow::on_run(None, About::default(), &noop_run()).shortcuts(vec![ShortcutSection {
            title: "Общие".to_owned(),
            shortcuts: vec![("Новая вкладка".to_owned(), vec!["<Control>t".to_owned()])],
        }]);
    let body = Body::page(Page::new(empty::<&'static str>().expand())).default_shortcuts(false);
    let surface = localized.managed_window(
        "localized",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let _root = drawn(surface.into_root(), 800.0, 600.0);
    let all = localized.all_shortcuts();
    assert_eq!(
        all.len(),
        1,
        "must not prepend an empty General heading: {all:?}"
    );
    assert_eq!(all[0].title, "Общие");
}

#[test]
fn overriding_ctrl_w_omits_builtin_close_window_while_keeping_f10_and_details_label() {
    fn has_f10_menu<M>(node: &crate::tree::Node<M>) -> bool {
        node.handlers.get().and_then(|h| h.opened_by.as_deref()) == Some("F10")
            || node.children.iter().any(has_f10_menu)
    }

    let _loop = meridian_loop::Loop::new().expect("loop");
    let win = AppWindow::on_run(None, About::default(), &noop_run());
    let closed = Rc::new(Cell::new(false));
    let mark_closed = Rc::clone(&closed);
    let body = Body::page(Page::new(empty::<&'static str>().expand()))
        .info(empty::<&'static str>().expand())
        .shortcut_in("Tabs", "Close Tab", "<Control>w", "close-tab")
        .shortcut_in("General", "Close Window", "<Control><Shift>w", "close-win");
    let surface = win.managed_window(
        "tabs",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(move || mark_closed.set(true)),
        1.0,
    );
    let mut root = drawn(surface.into_root(), 900.0, 600.0);

    assert!(
        has_f10_menu(&root),
        "overriding Ctrl+W must not require disabling F10"
    );

    let mut focus = focus::Focus::default();
    let mut typesetter = meridian_text::Typesetter::default();
    focus.keyboard(true);
    let ctrl_w = Keystroke {
        keysym: crate::view::Keysym::w,
        plain: crate::view::Keysym::w,
        text: String::new(),
        modifiers: Modifiers {
            control: true,
            ..Modifiers::default()
        },
        pressed: true,
        repeat: false,
        keycode: 0,
        latin_keysym: None,
    };
    let mut told = Vec::new();
    focus.key(&mut root, &ctrl_w, &mut typesetter, &mut told);
    assert_eq!(
        told,
        ["close-tab"],
        "overridden Ctrl+W must deliver the app shortcut"
    );
    assert!(
        !closed.get(),
        "built-in Ctrl+W close handler must not run when overridden by app"
    );

    let all = win.all_shortcuts();
    let general = all
        .iter()
        .find(|s| s.title == tr!("general"))
        .expect("General section");
    let close_window = general
        .shortcuts
        .iter()
        .find(|(label, _)| label == &tr!("close-window"))
        .expect("Close Window entry");
    assert_eq!(
        close_window.1,
        vec!["<Control><Shift>w".to_owned()],
        "built-in Ctrl+W must be omitted when overridden by app"
    );
    let details = general
        .shortcuts
        .iter()
        .find(|(_, accels)| accels.iter().any(|a| a == INFO_KEY))
        .expect("F8 Details shortcut");
    assert_eq!(details.0, "Show or Hide Details");
}

#[test]
fn window_menu_false_still_shows_app_supplied_menu_items() {
    fn has_popover<M>(node: &crate::tree::Node<M>) -> bool {
        node.closed_popover.is_some() || node.children.iter().any(has_popover)
    }
    let _loop = meridian_loop::Loop::new().expect("loop");
    let win = AppWindow::on_run(None, About::default(), &noop_run());
    let body = Body::page(Page::new(label("Body")))
        .menu(vec![vec![MenuItem::new("Export", ())]])
        .window_menu(false);
    let surface: crate::surface::Surface<()> = win.managed_window(
        "custom-menu",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let node = drawn(surface.into_root(), 700.0, 500.0);
    assert!(
        has_popover(&node),
        "app-supplied .menu() items should remain accessible when window_menu(false) hides built-ins"
    );
}
