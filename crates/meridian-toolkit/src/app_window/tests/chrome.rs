use std::{cell::RefCell, rc::Rc};

use super::{find_key, noop_run};
use crate::{
    WidgetInput, WidgetLayout,
    about::About,
    app_window::{
        AppWindow, AppWindowMessage, Body, INSET, Page, TOOLBAR_SPACING, panel_radius,
        toolbar_height,
    },
    button::{button, icon_button},
    draw::drawn,
    focus, navigation,
    preferences::ButtonLayout,
    surface::WindowOptions,
    view::{
        Align, Axis, Finger, Key, Keystroke, Keysym, Modifiers, View, Widget, empty, label, scroll,
    },
};

#[test]
fn body_pages_and_narrow_list_use_animated_page_carousels() {
    fn has_paged_carousel<M>(node: &crate::tree::Node<M>) -> bool {
        let own = matches!(
            &node.shown,
            crate::tree::Shown::Scroll(scrolled) if scrolled.paged.is_some()
        );
        own || node.children.iter().any(has_paged_carousel)
    }
    let _loop = meridian_loop::Loop::new().expect("loop");
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    win.update(AppWindowMessage::Sized(400.0, 600.0));

    let pages_body = Body::pages(
        [
            Page::new(label("Root")).title("Home"),
            Page::new(label("Detail")).title("Item"),
        ],
        |left| left,
    );
    let pages_surface = win.managed_window(
        "pages",
        WindowOptions::default(),
        pages_body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let mut pages_root = drawn(pages_surface.into_root(), 400.0, 600.0);
    assert!(
        has_paged_carousel(&pages_root),
        "Body::pages renders pages inside a horizontal carousel"
    );

    let mut told = Vec::new();
    let mut focus = focus::Focus::default();
    let mut typesetter = meridian_text::Typesetter::default();
    focus.key(
        &mut pages_root,
        &Keystroke {
            keysym: Keysym::Escape,
            plain: Keysym::Escape,
            text: String::new(),
            modifiers: Modifiers::default(),
            pressed: true,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        },
        &mut typesetter,
        &mut told,
    );
    assert_eq!(told, vec![1], "Escape pops top page to remaining count 1");

    let list_body = Body::list(
        label("Sidebar list"),
        Some(Page::new(label("Open item")).title("Item")),
        "back",
    );
    let list_surface = win.managed_window(
        "list",
        WindowOptions::default(),
        list_body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let list_root = drawn(list_surface.into_root(), 400.0, 600.0);
    assert!(
        has_paged_carousel(&list_root),
        "narrow Body::list renders list + detail inside a horizontal carousel"
    );
}

#[test]
fn toolbar_and_sidebar_align_across_corner_presets() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    for (scale, expected_inset) in [(0.0, 3.0), (0.5, 3.0), (1.0, 5.0), (1.5, 8.0), (2.0, 10.0)] {
        let style = meridian_style::Style::new(meridian_style::Choices {
            corner_scale: scale,
            ..meridian_style::Choices::default()
        });
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.update(AppWindowMessage::Sized(900.0, 600.0));
        let body = Body::sidebar(
            empty().expand(),
            Page::scrolled(empty::<()>().min_size(0.0, 1200.0))
                .title("Appearance")
                .leading(icon_button("go-previous-symbolic", "Back").on_press(())),
        );
        let surface = win.managed_window(
            "main",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            scale,
        );
        let root = drawn(surface.into_root().styled_in(&style), 900.0, 600.0);

        let (sidebar, sidebar_x, sidebar_y) = find_key(&root, Key::of("sidebar")).expect("sidebar");
        let (toolbar, _, toolbar_y) = find_key(&root, Key::of("toolbar")).expect("toolbar");
        let (_, title_x, title_y) = find_key(&root, Key::of("title")).expect("title");
        let (leading, leading_x, leading_y) =
            find_key(&root, Key::of("leading")).expect("leading pill");

        assert!(
            (sidebar_x - expected_inset).abs() < 0.5 && (sidebar_y - expected_inset).abs() < 0.5,
            "scale={scale}: sidebar at ({sidebar_x}, {sidebar_y}), expected inset {expected_inset}"
        );
        assert!(
            (toolbar.place.height - toolbar_height(scale)).abs() < 0.5,
            "scale={scale}: toolbar height {}, expected {}",
            toolbar.place.height,
            toolbar_height(scale)
        );
        assert!(
            (toolbar_y).abs() < 0.5 && (title_y - sidebar_y).abs() < 0.5,
            "scale={scale}: title_y={title_y} must align with sidebar_y={sidebar_y}"
        );
        assert!(
            (leading_y - sidebar_y).abs() < 0.5,
            "scale={scale}: leading pill y={leading_y} must align with sidebar_y={sidebar_y}"
        );
        let gap_after_sidebar = leading_x - (sidebar_x + sidebar.place.width);
        let expected_gap = expected_inset.max(TOOLBAR_SPACING);
        assert!(
            (gap_after_sidebar - expected_gap).abs() < 0.5,
            "scale={scale}: docked sidebar gap {gap_after_sidebar} vs {expected_gap}"
        );
        assert!(
            (leading.place.height - navigation::CAPSULE).abs() < 0.5,
            "scale={scale}: capsule height {}",
            leading.place.height
        );

        let scrolled = crate::draw::find_scroll(&root).expect("page scroll");
        let expected_bar_bottom = meridian_style::WINDOW_RADIUS * scale;
        assert!(
            (scrolled.bar_ends.1 - expected_bar_bottom).abs() < 0.01,
            "scale={scale}: scroll bar_ends {:?} expected bottom {expected_bar_bottom}",
            scrolled.bar_ends
        );
        let _ = title_x;

        let plain_surface = win.managed_window(
            "plain",
            WindowOptions::default(),
            Body::page(
                Page::new(empty::<()>().expand())
                    .title("Plain")
                    .leading(icon_button("go-previous-symbolic", "Back").on_press(())),
            ),
            noop_run(),
            Rc::new(|| {}),
            scale,
        );
        let plain_root = drawn(plain_surface.into_root().styled_in(&style), 900.0, 600.0);
        let (_, plain_leading_x, plain_leading_y) =
            find_key(&plain_root, Key::of("leading")).expect("plain leading");
        assert!(
            (plain_leading_x - expected_inset).abs() < 0.5
                && (plain_leading_y - expected_inset).abs() < 0.5,
            "scale={scale}: plain leading at ({plain_leading_x}, {plain_leading_y}) expected ({expected_inset}, {expected_inset})"
        );
    }
}

#[test]
fn left_buttons_panel_top_and_right_edge_align_across_corner_presets() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    for (scale, expected_inset) in [(0.0, 3.0), (0.5, 3.0), (1.0, 5.0), (1.5, 8.0), (2.0, 10.0)] {
        let style = meridian_style::Style::new(meridian_style::Choices {
            corner_scale: scale,
            ..meridian_style::Choices::default()
        });
        let mut left_win = AppWindow::on_run(None, About::default(), &noop_run());
        left_win.update(AppWindowMessage::Sized(900.0, 600.0));
        left_win.update(AppWindowMessage::Layout(ButtonLayout::parse(
            "close,minimize,maximize:",
        )));
        let panel_action_surface = left_win.managed_window(
            "left",
            WindowOptions::default(),
            Body::sidebar(
                empty().expand(),
                Page::new(empty::<()>().expand()).title("Left"),
            )
            .action(icon_button("list-add-symbolic", "Add").on_press(())),
            noop_run(),
            Rc::new(|| {}),
            scale,
        );
        let left_root = drawn(
            panel_action_surface.into_root().styled_in(&style),
            900.0,
            600.0,
        );
        let (left_sidebar, _, left_sidebar_y) =
            find_key(&left_root, Key::of("sidebar")).expect("left sidebar");
        let panel_top = &left_sidebar.children[0];
        assert!(
            (panel_top.place.height - navigation::CAPSULE).abs() < 0.5,
            "scale={scale}: panel_top height {} must stay CAPSULE ({})",
            panel_top.place.height,
            navigation::CAPSULE
        );
        let (left_toolbar, _, _) = find_key(&left_root, Key::of("toolbar")).expect("left toolbar");
        let panel_center = left_sidebar_y + panel_top.place.y + panel_top.place.height / 2.0;
        let toolbar_center = left_toolbar.place.height / 2.0;
        assert!(
            (panel_center - toolbar_center).abs() < 0.5,
            "scale={scale}: panel_center={panel_center} toolbar_center={toolbar_center}"
        );
        let (trailing_pill, trailing_x, _) =
            find_key(&left_root, Key::of("trailing")).expect("trailing menu pill");
        let right_edge_gap = 900.0 - (trailing_x + trailing_pill.place.width);
        assert!(
            (right_edge_gap - expected_inset).abs() < 0.5,
            "scale={scale}: right edge gap {right_edge_gap} expected {expected_inset}"
        );
    }
}

#[test]
fn floating_info_sidebar_blocks_scrim_clicks_traps_modal_and_has_close_button() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let messages = Rc::new(RefCell::new(Vec::new()));
    let sink_msgs = Rc::clone(&messages);
    let run: Rc<dyn Fn(AppWindowMessage)> = Rc::new(move |msg| sink_msgs.borrow_mut().push(msg));
    let mut win = AppWindow::on_run(None, About::default(), &run);
    win.update(AppWindowMessage::Sized(360.0, 600.0));
    win.update(AppWindowMessage::Info);

    let body = Body::page(
        Page::new(empty().expand())
            .title("Chat")
            .action(icon_button("edit-find-symbolic", "Find").on_press("find")),
    )
    .shortcut("<Control>f", "ctrl-f")
    .on_key(|k| k.pressed.then_some("bg-key"))
    .info(
        crate::column![
            crate::entry("search")
                .min_size(120.0, 34.0)
                .key("info-entry")
        ]
        .expand(),
    );
    let surface = win.managed_window(
        "main",
        WindowOptions::default(),
        body,
        run,
        Rc::new(|| {}),
        1.0,
    );
    let mut root = drawn(surface.into_root(), 360.0, 600.0);

    let (info_panel, _, _) = find_key(&root, Key::of("info")).expect("floating info panel");
    assert!(
        info_panel.handlers.modal(),
        "floating info sidebar must be modal"
    );

    let click = |fingers: &mut crate::input::Fingers, root: &mut crate::tree::Node<&str>, x, y| {
        let now = std::time::Instant::now();
        let mut out = Vec::new();
        for input in [
            crate::seat::Input::Down {
                by: Finger::Pointer,
                x,
                y,
                keys: Modifiers::default(),
            },
            crate::seat::Input::Up {
                by: Finger::Pointer,
            },
        ] {
            fingers.take(root, &input, now, now, &mut out, &mut Vec::new());
        }
    };

    // Clicking an Entry inside the floating info sidebar must not fall through to the scrim.
    let (entry_node, entry_x, entry_y) =
        find_key(&root, Key::of("info-entry")).expect("info entry");
    let (click_x, click_y) = (
        entry_x + entry_node.place.width / 2.0,
        entry_y + entry_node.place.height / 2.0,
    );
    let mut fingers = crate::input::Fingers::default();
    click(&mut fingers, &mut root, click_x, click_y);
    assert!(
        messages.borrow().is_empty(),
        "clicking entry inside floating info must not fire InfoAway: {:?}",
        messages.borrow()
    );

    // Background shortcuts and Body::keys must not fire while floating info is modal.
    let mut focus = focus::Focus::default();
    let mut typesetter = meridian_text::Typesetter::default();
    focus.keyboard(true);
    let key_a = Keystroke {
        keysym: crate::view::Keysym::a,
        plain: crate::view::Keysym::a,
        text: "a".to_owned(),
        modifiers: Modifiers::default(),
        pressed: true,
        repeat: false,
        keycode: 0,
        latin_keysym: None,
    };
    let mut told = Vec::new();
    focus.key(&mut root, &key_a, &mut typesetter, &mut told);
    assert!(
        told.is_empty(),
        "background Body::keys must not fire under modal info sidebar: {told:?}"
    );

    // Floating info sidebar has a close button that dismisses it.
    let (close_btn, close_x, close_y) =
        find_key(&root, Key::of("info-close")).expect("floating info close button");
    let (bx, by) = (
        close_x + close_btn.place.width / 2.0,
        close_y + close_btn.place.height / 2.0,
    );
    click(&mut fingers, &mut root, bx, by);
    assert!(
        matches!(messages.borrow().as_slice(), [AppWindowMessage::InfoAway]),
        "close button should dismiss floating info: {:?}",
        messages.borrow()
    );
}

#[test]
fn body_list_supports_leading_title_tight_narrow_top_and_animated_slide() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    win.update(AppWindowMessage::Layout(ButtonLayout::parse(
        "appmenu:minimize,maximize,close",
    )));

    let build = |win: &AppWindow, width: f32, height: f32| {
        let body = Body::list(
            label("Rows").key("list-body"),
            Some(Page::new(label("Open")).title("Detail")),
            "back",
        )
        .list_leading(
            icon_button("avatar-default-symbolic", "Account")
                .on_press("account")
                .key("list-lead"),
        )
        .list_title("Threads")
        .action(
            icon_button("list-add-symbolic", "New")
                .on_press("new")
                .key("list-add"),
        );
        let surface = win.managed_window(
            "list",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        drawn(surface.into_root(), width, height)
    };

    // Wide layout: panel-top has leading item, title, and action; F9 / Sidebar slides it off.
    win.update(AppWindowMessage::Sized(960.0, 600.0));
    let wide = build(&win, 960.0, 600.0);
    assert!(find_key(&wide, Key::of("list-lead")).is_some());
    assert!(find_key(&wide, Key::of("panel-title")).is_some());
    assert!(find_key(&wide, Key::of("list-add")).is_some());
    let (panel, _, _) = find_key(&wide, Key::of("list-panel")).expect("wide list panel");
    assert!(panel.look.offset.x.abs() < 0.01 && panel.look.opacity > 0.99);

    win.update(AppWindowMessage::Sidebar);
    let hidden = build(&win, 960.0, 600.0);
    let (panel, _, _) = find_key(&hidden, Key::of("list-panel")).expect("hidden list panel");
    assert!(
        panel.look.offset.x < -200.0 && panel.look.opacity == 0.0,
        "hidden list panel must slide off left edge: offset={:?} opacity={}",
        panel.look.offset,
        panel.look.opacity
    );

    // Narrow layout: narrow-list-top aligns capsules at top inset with no extra bottom gap.
    win.update(AppWindowMessage::Sized(400.0, 600.0));
    let narrow = build(&win, 400.0, 600.0);
    assert!(find_key(&narrow, Key::of("list-lead")).is_some());
    assert!(find_key(&narrow, Key::of("list-title")).is_some());
    assert!(find_key(&narrow, Key::of("list-add")).is_some());
    let (top, _, top_y) = find_key(&narrow, Key::of("narrow-list-top")).expect("narrow list top");
    let (_, _, body_y) = find_key(&narrow, Key::of("list-body")).expect("list body");
    assert!(
        (top_y - INSET).abs() < 0.5 && (top.place.height - navigation::CAPSULE).abs() < 0.5,
        "narrow list top should sit at inset with capsule height: y={top_y} h={}",
        top.place.height
    );
    assert!(
        body_y <= INSET + navigation::CAPSULE + 1.0,
        "list body should start directly under narrow top bar without extra gap: body_y={body_y}"
    );
}

#[test]
fn body_list_animates_sidebar_slide_across_narrow_resize() {
    use crate::draw::{Ids, drawn_with};
    use crate::tree::{Node, Place};
    use meridian_canvas::{Channel, Edit};
    use meridian_style::{Choices, Style};
    use meridian_text::Typesetter;

    let _loop = meridian_loop::Loop::new().expect("loop");
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    let style = Style::new(Choices::default());
    let mut typesetter = Typesetter::default();
    let mut ids = Ids::default();

    let make_view = |win: &AppWindow| {
        let body = Body::list(
            label("Rows").key("list-body"),
            Some(Page::new(label("Open")).title("Detail")),
            "back",
        );
        win.managed_window(
            "list",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        )
        .into_root()
        .styled_in(&style)
    };

    let paint_at = |root: &mut Node<&'static str>,
                    width: f32,
                    height: f32,
                    typesetter: &mut Typesetter,
                    ids: &mut Ids| {
        root.allocate(
            Place {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            typesetter,
        );
        let mut edits = Vec::new();
        drawn_with(root, typesetter, ids, &mut edits);
        edits
    };

    win.update(AppWindowMessage::Sized(960.0, 600.0));
    let mut root = Node::new(make_view(&win));
    let _ = paint_at(&mut root, 960.0, 600.0, &mut typesetter, &mut ids);
    let panel_id = find_key(&root, Key::of("list-panel"))
        .and_then(|(node, _, _)| node.sent.group.as_ref().map(|(id, _)| *id))
        .expect("wide list-panel node id");
    let page_id = find_key(&root, Key::of("page"))
        .and_then(|(node, _, _)| node.sent.group.as_ref().map(|(id, _)| *id))
        .expect("wide page node id");

    // Resize across SPLIT_WIDTH to narrow: list-panel slides out and page glides left.
    win.update(AppWindowMessage::Sized(400.0, 600.0));
    let mut gone = Vec::new();
    root.update(make_view(&win), &mut gone);
    let edits = paint_at(&mut root, 400.0, 600.0, &mut typesetter, &mut ids);
    assert!(
        edits.iter().any(|edit| matches!(
            edit,
            Edit::Animate(anim) if anim.node == panel_id && anim.channel == Channel::Translation
        )),
        "narrowing across split width must animate list-panel translation"
    );
    assert!(
        edits.iter().any(|edit| matches!(
            edit,
            Edit::Animate(anim) if anim.node == panel_id && anim.channel == Channel::Opacity
        )),
        "narrowing across split width must animate list-panel opacity"
    );
    assert!(
        edits.iter().any(|edit| matches!(
            edit,
            Edit::Animate(anim) if anim.node == page_id && anim.channel == Channel::Translation
        )),
        "narrowing across split width must animate page translation"
    );

    // Resize back across SPLIT_WIDTH to wide: list-panel slides back in and page glides right.
    win.update(AppWindowMessage::Sized(960.0, 600.0));
    root.update(make_view(&win), &mut gone);
    let edits = paint_at(&mut root, 960.0, 600.0, &mut typesetter, &mut ids);
    assert!(
        edits.iter().any(|edit| matches!(
            edit,
            Edit::Animate(anim) if anim.node == panel_id && anim.channel == Channel::Translation
        )),
        "widening across split width must animate list-panel back in"
    );
    assert!(
        edits.iter().any(|edit| matches!(
            edit,
            Edit::Animate(anim) if anim.node == page_id && anim.channel == Channel::Translation
        )),
        "widening across split width must animate page back right"
    );
}

#[test]
fn panel_of_sets_scrollbar_corner_clearance_on_list_and_info_scrolls() {
    use crate::tree::Shown;
    use meridian_style::{Choices, Style};

    let _loop = meridian_loop::Loop::new().expect("loop");
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    win.update(AppWindowMessage::Sized(1100.0, 600.0));

    for scale in [0.0_f32, 1.0, 2.0] {
        let style = Style::new(Choices {
            corner_scale: scale,
            ..Choices::default()
        });
        let list_content = crate::overlay![
            crate::column![
                crate::rows::search_bar(false, empty()),
                scroll(Axis::Down, empty().min_size(0.0, 1200.0))
                    .expand()
                    .key("list-scroll"),
            ]
            .expand(),
            empty().min_size(40.0, 40.0).align(Align::End, Align::End),
        ]
        .expand();
        let info_content = scroll(Axis::Down, empty().min_size(0.0, 1200.0))
            .expand()
            .key("info-scroll");
        let body = Body::list(
            list_content,
            Some(Page::new(label("Open")).title("Detail")),
            "back",
        )
        .info(info_content);
        let surface = win.managed_window(
            "panel-scrolls",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            scale,
        );
        let root = drawn(surface.into_root().styled_in(&style), 1100.0, 600.0);
        let expected = panel_radius(&style);

        let (list_node, _, _) = find_key(&root, Key::of("list-scroll")).expect("list scroll node");
        let Shown::Scroll(list_scrolled) = &list_node.shown else {
            panic!("expected scroll node for list-scroll");
        };
        assert!(
            (list_scrolled.bar_ends.1 - expected).abs() < 1e-4,
            "scale={scale}: list scroll bottom clearance {:?}, expected {expected}",
            list_scrolled.bar_ends
        );

        let (info_node, _, _) = find_key(&root, Key::of("info-scroll")).expect("info scroll node");
        let Shown::Scroll(info_scrolled) = &info_node.shown else {
            panic!("expected scroll node for info-scroll");
        };
        // Docked right info sits below window buttons at its top, so top is 0 and bottom clears the panel corner.
        assert!(
            info_scrolled.bar_ends.0.abs() < 1e-4
                && (info_scrolled.bar_ends.1 - expected).abs() < 1e-4,
            "scale={scale}: info scroll clearance {:?}, expected (0.0, {expected})",
            info_scrolled.bar_ends
        );
    }
}

#[test]
fn body_list_crossfades_keyed_detail_page_and_slides_out_info_sidebar_when_cleared() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let style = meridian_style::Style::new(meridian_style::Choices::default());
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    win.update(AppWindowMessage::Sized(1100.0, 600.0));

    let build = |win: &mut AppWindow, detail_key: &'static str, with_info: bool| {
        let mut body = Body::list(
            empty().min_size(100.0, 200.0),
            Some(Page::new(label(detail_key)).key(detail_key)),
            "back",
        );
        if with_info {
            body = body.info(empty().min_size(180.0, 200.0));
        }
        win.managed_window(
            "main",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        )
        .into_root()
        .styled_in(&style)
    };

    let mut node = crate::tree::Node::new(build(&mut win, "one", true));
    let mut typesetter = meridian_text::Typesetter::default();
    let mut ids = crate::draw::Ids::default();
    let mut draw_next = |node: &mut crate::tree::Node<&'static str>,
                         next: Option<View<&'static str>>| {
        let mut gone = Vec::new();
        if let Some(view) = next {
            node.update(view, &mut gone);
        }
        node.allocate_root(
            crate::tree::Place {
                x: 0.0,
                y: 0.0,
                width: 1100.0,
                height: 600.0,
            },
            &mut typesetter,
        );
        let mut edits = Vec::new();
        crate::draw::drawn_with(node, &mut typesetter, &mut ids, &mut edits);
        edits
    };

    let _ = draw_next(&mut node, None);
    let switched = draw_next(&mut node, Some(build(&mut win, "two", true)));
    assert!(
        switched.iter().any(|edit| matches!(
            edit,
            meridian_canvas::Edit::Animate(meridian_canvas::Animation {
                channel: meridian_canvas::Channel::Opacity,
                ..
            })
        )),
        "changing Page::key crossfades wide detail pane"
    );

    let cleared = draw_next(&mut node, Some(build(&mut win, "two", false)));
    assert!(
        cleared.iter().any(|edit| matches!(
            edit,
            meridian_canvas::Edit::Animate(meridian_canvas::Animation {
                channel: meridian_canvas::Channel::Translation,
                target,
                ..
            }) if target[0] > 50.0
        )),
        "clearing Body::info while open slides sidebar out horizontally"
    );
}

#[test]
fn body_sidebar_crossfades_keyed_detail_page_in_wide_and_narrow_modes() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let style = meridian_style::Style::new(meridian_style::Choices::default());

    for (width, with_info, mode) in [(1100.0, true, "wide"), (480.0, false, "narrow")] {
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.update(AppWindowMessage::Sized(width, 600.0));

        let build = |win: &mut AppWindow, page_key: &'static str| {
            let mut body = Body::sidebar(
                empty().min_size(100.0, 200.0),
                Page::new(label(page_key)).key(page_key),
            );
            if with_info {
                body = body.info(empty().min_size(180.0, 200.0));
            }
            win.managed_window(
                "main",
                WindowOptions::default(),
                body,
                noop_run(),
                Rc::new(|| {}),
                1.0,
            )
            .into_root()
            .styled_in(&style)
        };

        let mut node = crate::tree::Node::new(build(&mut win, "one"));
        let mut typesetter = meridian_text::Typesetter::default();
        let mut ids = crate::draw::Ids::default();
        let mut draw_next = |node: &mut crate::tree::Node<&'static str>,
                             next: Option<View<&'static str>>| {
            let mut gone = Vec::new();
            if let Some(view) = next {
                node.update(view, &mut gone);
            }
            node.allocate_root(
                crate::tree::Place {
                    x: 0.0,
                    y: 0.0,
                    width,
                    height: 600.0,
                },
                &mut typesetter,
            );
            let mut edits = Vec::new();
            crate::draw::drawn_with(node, &mut typesetter, &mut ids, &mut edits);
            edits
        };

        let _ = draw_next(&mut node, None);
        let switched = draw_next(&mut node, Some(build(&mut win, "two")));
        assert!(
            switched.iter().any(|edit| matches!(
                edit,
                meridian_canvas::Edit::Animate(meridian_canvas::Animation {
                    channel: meridian_canvas::Channel::Opacity,
                    ..
                })
            )),
            "changing Page::key must crossfade Body::sidebar detail page in {mode} mode"
        );
    }
}

#[test]
fn body_page_crossfades_when_page_key_changes() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let style = meridian_style::Style::new(meridian_style::Choices::default());
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    win.update(AppWindowMessage::Sized(800.0, 600.0));

    let build = |win: &mut AppWindow, page: Page<&'static str>| {
        win.managed_window(
            "main",
            WindowOptions::default(),
            Body::page(page),
            noop_run(),
            Rc::new(|| {}),
            1.0,
        )
        .into_root()
        .styled_in(&style)
    };

    let mut node = crate::tree::Node::new(build(
        &mut win,
        Page::new(label("unlocking")).key("unlocking"),
    ));
    let mut typesetter = meridian_text::Typesetter::default();
    let mut ids = crate::draw::Ids::default();
    let mut draw_next = |node: &mut crate::tree::Node<&'static str>,
                         next: Option<View<&'static str>>| {
        let mut gone = Vec::new();
        if let Some(view) = next {
            node.update(view, &mut gone);
        }
        node.allocate_root(
            crate::tree::Place {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
            },
            &mut typesetter,
        );
        let mut edits = Vec::new();
        crate::draw::drawn_with(node, &mut typesetter, &mut ids, &mut edits);
        edits
    };

    let _ = draw_next(&mut node, None);
    let switched = draw_next(
        &mut node,
        Some(build(
            &mut win,
            Page::scrolled(label("locked")).key("locked"),
        )),
    );
    assert!(
        switched.iter().any(|edit| matches!(
            edit,
            meridian_canvas::Edit::Animate(meridian_canvas::Animation {
                channel: meridian_canvas::Channel::Opacity,
                ..
            })
        )),
        "changing Page::key on Body::page crossfades across Page::new and Page::scrolled"
    );
}

#[test]
fn touch_density_enlarges_panel_top_and_narrow_list_top_to_capsule_height() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let style = meridian_style::Style::new(meridian_style::Choices::default());
    crate::density::with_touch(true, || {
        let expected = navigation::capsule_height();
        assert!(expected > navigation::CAPSULE);

        let mut wide = AppWindow::on_run(None, About::default(), &noop_run());
        wide.update(AppWindowMessage::Sized(900.0, 600.0));
        let wide_surface = wide.managed_window(
            "wide",
            WindowOptions::default(),
            Body::sidebar(empty().expand(), Page::new(empty::<()>().expand())).list_title("Places"),
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let wide_node = drawn(wide_surface.into_root().styled_in(&style), 900.0, 600.0);
        let (panel_top, _, _) =
            find_key(&wide_node, Key::of("panel-top")).expect("panel-top present");
        assert!(
            (panel_top.place.height - expected).abs() < 0.5,
            "touch panel-top height {} must match capsule_height {expected}",
            panel_top.place.height
        );

        let mut narrow = AppWindow::on_run(None, About::default(), &noop_run());
        narrow.update(AppWindowMessage::Sized(420.0, 600.0));
        let narrow_surface = narrow.managed_window(
            "narrow",
            WindowOptions::default(),
            Body::list(empty().expand(), None, ()).list_title("Places"),
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let narrow_node = drawn(narrow_surface.into_root().styled_in(&style), 420.0, 600.0);
        let (narrow_top, _, _) =
            find_key(&narrow_node, Key::of("narrow-list-top")).expect("narrow-list-top present");
        assert!(
            (narrow_top.place.height - expected).abs() < 0.5,
            "touch narrow-list-top height {} must match capsule_height {expected}",
            narrow_top.place.height
        );
    });
}

#[test]
fn resizing_from_narrow_to_medium_keeps_floating_info_sidebar_open() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let build_sidebar = |win: &AppWindow| {
        let _ = win.managed_window(
            "main",
            WindowOptions::default(),
            Body::sidebar(empty().expand(), Page::new(empty::<()>().expand()))
                .info(empty().expand()),
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
    };

    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    win.update(AppWindowMessage::Sized(500.0, 600.0));
    build_sidebar(&win);
    win.update(AppWindowMessage::Info);
    assert!(win.info_out);
    build_sidebar(&win);
    assert!(win.facts().info_open && win.facts().info_floating);

    win.update(AppWindowMessage::Sized(650.0, 600.0));
    assert!(
        !win.info_docks(),
        "info sidebar cannot dock at 650 px when primary sidebar docks at 205 px"
    );
    assert!(
        win.info_out,
        "floating info sidebar must stay open after resizing from 500 px to 650 px"
    );
    build_sidebar(&win);
    assert!(win.facts().info_open && win.facts().info_floating);

    win.update(AppWindowMessage::Sized(850.0, 600.0));
    assert!(win.info_docks());
    assert!(!win.info_out);

    let build_list = |win: &AppWindow| {
        let _ = win.managed_window(
            "list",
            WindowOptions::default(),
            Body::list(
                empty().expand(),
                Some(Page::new(empty::<()>().expand())),
                (),
            )
            .info(empty().expand()),
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
    };
    let mut list_win = AppWindow::on_run(None, About::default(), &noop_run());
    list_win.update(AppWindowMessage::Sized(500.0, 600.0));
    build_list(&list_win);
    list_win.update(AppWindowMessage::Info);
    assert!(list_win.info_out);
    list_win.update(AppWindowMessage::Sized(650.0, 600.0));
    assert!(!list_win.info_docks());
    assert!(list_win.info_out);
}

#[test]
fn body_pages_hides_offscreen_lower_pages_from_focus_and_access() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    win.update(AppWindowMessage::Sized(400.0, 600.0));

    let body = Body::pages(
        [
            Page::new(button("Root Action").on_press(1)).title("Home"),
            Page::new(button("Detail Action").on_press(2)).title("Item"),
        ],
        |left| left + 100,
    );
    let surface = win.managed_window(
        "pages",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let mut root = drawn(surface.into_root(), 400.0, 600.0);
    let update = crate::access::tree(&root, (crate::access::Role::Window, ""), None, &[]);
    let labels: Vec<&str> = update.nodes.iter().filter_map(|(_, n)| n.label()).collect();
    assert!(labels.contains(&"Detail Action"));
    assert!(
        !labels.contains(&"Root Action"),
        "off-screen lower page must be hidden from AccessKit: {labels:?}"
    );

    let told = crate::navigation::tab_and_activate(&mut root, 8);
    assert!(told.contains(&2), "top page action must remain focusable");
    assert!(
        !told.contains(&1),
        "off-screen lower page must not be Tab-focusable: {told:?}"
    );
}

fn draw_window_buttons_root(
    page: Page<()>,
    style: &meridian_style::Style,
    state: crate::surface::WindowState,
    info: bool,
) -> crate::tree::Node<()> {
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    win.update(AppWindowMessage::Layout(ButtonLayout::parse(
        "appmenu:minimize,maximize,close",
    )));
    win.update(AppWindowMessage::Sized(900.0, 600.0));
    win.update(AppWindowMessage::State(state));
    let body = if info {
        Body::page(page).info(empty().expand())
    } else {
        Body::page(page)
    };
    let surface = win.managed_window(
        "main",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    crate::draw::drawn_in_style(surface.into_root(), style, 900.0, 600.0)
}

fn button_rect(node: &crate::tree::Node<()>) -> &meridian_canvas::Rectangle {
    match node.sent.background.as_ref().map(|(_, data)| data) {
        Some(meridian_canvas::NodeData::Rectangle(rect)) => rect,
        other => panic!("expected button rectangle, got {other:?}"),
    }
}

fn button_icon_color(node: &crate::tree::Node<()>) -> [f32; 4] {
    let icon_node = node.children.first().expect("button icon child");
    match icon_node.sent.content.first().map(|(_, data)| data) {
        Some(meridian_canvas::NodeData::Icon(icon)) => icon.palette[0],
        other => panic!("expected button icon node, got {other:?}"),
    }
}

fn close_button_ink(page: Page<()>, style: &meridian_style::Style, info: bool) -> [f32; 4] {
    let root = draw_window_buttons_root(page, style, crate::surface::WindowState::default(), info);
    let (close, _, _) =
        find_key(&root, Key::of("window-close-symbolic")).expect("close button node");
    button_rect(close).color
}

fn opaque(color: [f32; 4]) -> [f32; 4] {
    [color[0], color[1], color[2], 1.0]
}

fn color_close(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4)
}

fn mark_button_touched(node: &mut crate::tree::Node<()>, key: Key, hovered: bool, pressed: bool) {
    if node.key == Some(key) {
        node.touched.hovered = hovered;
        node.touched.pressed = pressed;
        node.sent.subtree_clean = false;
    }
    for child in &mut node.children {
        mark_button_touched(child, key, hovered, pressed);
    }
    if node.children.iter().any(|c| !c.sent.subtree_clean) {
        node.sent.subtree_clean = false;
    }
}

fn assert_floating_circle(
    node: &crate::tree::Node<()>,
    style: &meridian_style::Style,
    expected_ink: [f32; 4],
    label: &str,
) {
    use meridian_style::window_buttons::CIRCLE;

    assert!((node.place.width - CIRCLE).abs() < 1e-3);
    assert!((node.place.height - CIRCLE).abs() < 1e-3);
    let rect = button_rect(node);
    assert!(rect.radii.iter().all(|&r| (r - CIRCLE / 2.0).abs() < 1e-4));
    assert!(
        color_close(rect.color, style.floating.background),
        "{label}: expected opaque floating fill {:?}, got {:?}",
        style.floating.background,
        rect.color
    );
    assert!((rect.color[3] - 1.0).abs() < 1e-4);
    let border = rect.border.expect("floating button rim");
    assert!((border.width - 1.0).abs() < 1e-4);
    assert!(color_close(border.color, style.floating.rim));
    match node.sent.shadow.as_ref().map(|(_, data)| data) {
        Some(meridian_canvas::NodeData::Shadow(shadow)) => {
            assert!((shadow.blur - style.shadows.bar.blur).abs() < 1e-4);
            assert!((shadow.offset.y - style.shadows.bar.y).abs() < 1e-4);
        }
        other => panic!("{label}: expected floating shadow, got {other:?}"),
    }
    assert!(
        color_close(button_icon_color(node), expected_ink),
        "{label}: expected floating rest ink {expected_ink:?}, got {:?}",
        button_icon_color(node)
    );
}

#[test]
fn window_buttons_keep_contrast_over_custom_page_background() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let light = meridian_style::Style::new(meridian_style::Choices {
        scheme: meridian_style::Scheme::Light,
        ..Default::default()
    });
    let dark = meridian_style::Style::new(meridian_style::Choices {
        scheme: meridian_style::Scheme::Dark,
        ..Default::default()
    });

    let black = [0.0, 0.0, 0.0, 1.0];
    let white = [1.0, 1.0, 1.0, 1.0];
    let on_black = close_button_ink(Page::new(empty().expand()).background(black), &light, false);
    assert!(
        meridian_style::contrast_ratio(opaque(on_black), black) >= 4.5,
        "light-theme window buttons over dark Page::background must switch to light ink, got {on_black:?}"
    );
    assert!(
        on_black[3] < 0.99,
        "non-under_toolbar window buttons must keep translucent fill, got {on_black:?}"
    );

    let on_white = close_button_ink(Page::new(empty().expand()).background(white), &dark, false);
    assert!(
        meridian_style::contrast_ratio(opaque(on_white), white) >= 4.5,
        "dark-theme window buttons over light Page::background must switch to dark ink, got {on_white:?}"
    );

    let on_docked_info =
        close_button_ink(Page::new(empty().expand()).background(black), &light, true);
    assert!(
        meridian_style::contrast_ratio(opaque(on_docked_info), light.sidebar.background) >= 4.5,
        "docked info window buttons must keep contrast against the sidebar, got {on_docked_info:?}"
    );

    let default_light = close_button_ink(Page::new(empty().expand()), &light, false);
    assert!(
        meridian_style::contrast_ratio(opaque(default_light), light.dialog.background) >= 4.5,
        "default page window buttons must keep session ink, got {default_light:?}"
    );

    let on_translucent = close_button_ink(
        Page::new(empty().expand()).background([0.0, 0.0, 0.0, 0.85]),
        &light,
        false,
    );
    assert!(
        meridian_style::contrast_ratio(opaque(on_translucent), [0.15, 0.15, 0.15, 1.0]) >= 4.5,
        "translucent dark Page::background must switch window buttons to light ink, got {on_translucent:?}"
    );

    let on_transparent = close_button_ink(
        Page::new(empty().expand()).background([0.0, 0.0, 0.0, 0.0]),
        &light,
        false,
    );
    assert_eq!(
        on_transparent.map(f32::to_bits),
        default_light.map(f32::to_bits),
        "fully transparent Page::background must leave session ink unchanged"
    );
}

#[test]
fn window_buttons_over_under_toolbar_use_floating_circles() {
    use meridian_style::window_buttons::{AT_REST, CIRCLE, SPACING, UNFOCUSED};
    use meridian_style::{Choices, Scheme, Style};

    let _loop = meridian_loop::Loop::new().expect("loop");
    let active = crate::surface::WindowState::default().active(true);
    let unfocused = crate::surface::WindowState::default().active(false);
    let keys = [
        "window-minimize-symbolic",
        "window-maximize-symbolic",
        "window-close-symbolic",
    ];

    for scheme in [Scheme::Light, Scheme::Dark] {
        let style = Style::new(Choices {
            scheme,
            app: true,
            shadows: true,
            ..Default::default()
        });
        let plain = draw_window_buttons_root(Page::new(empty().expand()), &style, active, false);
        let under = draw_window_buttons_root(
            Page::new(empty().expand())
                .under_toolbar()
                .background([0.0, 0.0, 0.0, 1.0]),
            &style,
            active,
            false,
        );
        let expected_rest = meridian_style::alpha(style.floating.foreground, AT_REST);
        let mut xs = Vec::new();
        for name in keys {
            let (_, plain_x, plain_y) = find_key(&plain, Key::of(name)).expect("plain button");
            let (node, x, y) = find_key(&under, Key::of(name)).expect("under_toolbar button");
            assert!((x - plain_x).abs() < 1e-3 && (y - plain_y).abs() < 1e-3);
            assert_floating_circle(node, &style, expected_rest, &format!("{scheme:?} {name}"));
            xs.push(x);
        }
        assert!(((xs[1] - xs[0]) - (CIRCLE + SPACING)).abs() < 1e-3);
        assert!(((xs[2] - xs[1]) - (CIRCLE + SPACING)).abs() < 1e-3);

        let unfocused_root = draw_window_buttons_root(
            Page::new(empty().expand()).under_toolbar(),
            &style,
            unfocused,
            false,
        );
        let (close_dim, _, _) =
            find_key(&unfocused_root, Key::of("window-close-symbolic")).expect("unfocused close");
        assert_floating_circle(
            close_dim,
            &style,
            meridian_style::alpha(style.floating.foreground, UNFOCUSED),
            "unfocused close",
        );

        let no_shadow = Style::new(Choices {
            scheme,
            app: true,
            shadows: false,
            ..Default::default()
        });
        let no_shadow_root = draw_window_buttons_root(
            Page::new(empty().expand()).under_toolbar(),
            &no_shadow,
            active,
            false,
        );
        let (close_plain_shadow, _, _) =
            find_key(&no_shadow_root, Key::of("window-close-symbolic")).expect("no-shadow close");
        assert!(close_plain_shadow.sent.shadow.is_none());
        assert!(color_close(
            button_rect(close_plain_shadow).color,
            no_shadow.floating.background
        ));

        let docked = draw_window_buttons_root(
            Page::new(empty().expand()).under_toolbar(),
            &style,
            active,
            true,
        );
        let (docked_close, _, _) =
            find_key(&docked, Key::of("window-close-symbolic")).expect("docked close");
        assert!(docked_close.sent.shadow.is_none());
        assert!(button_rect(docked_close).color[3] < 0.99);
    }
}

#[test]
fn window_buttons_over_under_toolbar_preserve_hover_and_close_destructive() {
    use meridian_style::{Choices, Scheme, Style};

    let _loop = meridian_loop::Loop::new().expect("loop");
    let active = crate::surface::WindowState::default().active(true);

    for scheme in [Scheme::Light, Scheme::Dark] {
        let style = Style::new(Choices {
            scheme,
            app: true,
            shadows: true,
            ..Default::default()
        });
        let mut root = draw_window_buttons_root(
            Page::new(empty().expand()).under_toolbar(),
            &style,
            active,
            false,
        );
        let mut typesetter = meridian_text::Typesetter::default();
        let mut ids = crate::draw::Ids::default();

        mark_button_touched(&mut root, Key::of("window-minimize-symbolic"), true, false);
        crate::draw::unseen(&mut root, &mut typesetter, &mut ids);
        let (min_hovered, _, _) =
            find_key(&root, Key::of("window-minimize-symbolic")).expect("hovered minimize");
        assert!(color_close(
            button_icon_color(min_hovered),
            style.floating.foreground
        ));
        assert!(color_close(
            button_rect(min_hovered).color,
            style.floating.background
        ));

        mark_button_touched(&mut root, Key::of("window-close-symbolic"), true, false);
        crate::draw::unseen(&mut root, &mut typesetter, &mut ids);
        let (close_hovered, _, _) =
            find_key(&root, Key::of("window-close-symbolic")).expect("hovered close");
        assert!(color_close(
            button_rect(close_hovered).color,
            style.destructive.background
        ));
        assert!(color_close(
            button_icon_color(close_hovered),
            style.destructive.foreground
        ));

        mark_button_touched(&mut root, Key::of("window-close-symbolic"), false, true);
        crate::draw::unseen(&mut root, &mut typesetter, &mut ids);
        let (close_pressed, _, _) =
            find_key(&root, Key::of("window-close-symbolic")).expect("pressed close");
        assert!(color_close(
            button_rect(close_pressed).color,
            style.destructive.background
        ));
        assert!(color_close(
            button_icon_color(close_pressed),
            style.destructive.foreground
        ));
    }
}

#[derive(Clone)]
enum SwitcherMsg {
    Tab(usize),
    SwitcherPlaced(crate::view::Placed),
    PinnedPlaced(crate::view::Placed),
}

struct SwitcherApp {
    tabs: Vec<&'static str>,
    active: usize,
    with_pinned: bool,
    scrolled: bool,
    switcher: Option<crate::view::Placed>,
    pinned: Option<crate::view::Placed>,
}

impl crate::App for SwitcherApp {
    type Message = SwitcherMsg;

    fn update(&mut self, message: SwitcherMsg) {
        match message {
            SwitcherMsg::Tab(tab) => self.active = tab,
            SwitcherMsg::SwitcherPlaced(placed) => self.switcher = Some(placed),
            SwitcherMsg::PinnedPlaced(placed) => self.pinned = Some(placed),
        }
    }

    fn body(&self, _: &crate::Context) -> Body<SwitcherMsg> {
        let content = label(format!("Tab {}", self.active)).expand();
        let page = if self.scrolled {
            Page::scrolled(content)
        } else {
            Page::new(content)
        }
        .title("Overview")
        .middle(
            navigation::view_switcher(self.tabs.iter().copied(), self.active, SwitcherMsg::Tab)
                .on_placed(SwitcherMsg::SwitcherPlaced),
        )
        .when_some(
            self.with_pinned
                .then(|| label("Notice").on_placed(SwitcherMsg::PinnedPlaced)),
            Page::pinned,
        );
        Body::page(page)
    }
}

fn switcher_driver(
    tabs: &[&'static str],
    with_pinned: bool,
    scrolled: bool,
) -> crate::testing::AppDriver<SwitcherApp> {
    crate::testing::AppDriver::new(|_| SwitcherApp {
        tabs: tabs.to_vec(),
        active: 0,
        with_pinned,
        scrolled,
        switcher: None,
        pinned: None,
    })
}

#[test]
fn cramped_view_switcher_moves_to_pinned_below_toolbar_and_returns_when_wider() {
    let mut driver = switcher_driver(&["Settings", "Mascot", "Pages"], false, false);
    let wide = driver
        .with(|app| app.switcher)
        .expect("wide switcher placed");
    assert!(wide.y < crate::app_window::TOOLBAR);
    assert!(!driver.shows("Overview"));

    driver.resize(300.0, 600.0);
    let narrow = driver
        .with(|app| app.switcher)
        .expect("narrow switcher placed");
    assert!(
        narrow.y >= crate::app_window::TOOLBAR - 1.0,
        "cramped 3-tab switcher at 300 px must drop below the toolbar: {narrow:?}"
    );
    assert!(
        (narrow.width - wide.width).abs() < 1.0,
        "dropped switcher must keep its full natural width ({} vs wide {})",
        narrow.width,
        wide.width
    );
    assert!(driver.shows("Overview"));
    driver.press("Mascot");
    assert_eq!(driver.with(|app| app.active), 1);

    driver.resize(560.0, 600.0);
    let restored = driver
        .with(|app| app.switcher)
        .expect("restored switcher placed");
    assert!(restored.y < crate::app_window::TOOLBAR);
    assert!(!driver.shows("Overview"));

    let mut short = switcher_driver(&["Day", "Week"], false, false);
    short.resize(360.0, 600.0);
    let short_narrow = short
        .with(|app| app.switcher)
        .expect("short switcher placed");
    assert!(short_narrow.y < crate::app_window::TOOLBAR);

    let mut with_pinned = switcher_driver(&["Settings", "Mascot", "Pages"], true, true);
    with_pinned.resize(300.0, 600.0);
    let sw = with_pinned.with(|app| app.switcher).expect("switcher");
    let pn = with_pinned.with(|app| app.pinned).expect("existing pinned");
    assert!(
        sw.y >= crate::app_window::TOOLBAR - 1.0 && pn.y >= sw.y + sw.height,
        "dropped switcher ({sw:?}) must sit above existing pinned header ({pn:?})"
    );
}

#[test]
fn narrow_body_list_scroll_has_top_fade_and_header_clearance() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    win.update(AppWindowMessage::Sized(400.0, 600.0));
    let body = Body::list(
        crate::scroll(
            Axis::Down,
            crate::column![empty::<()>().min_size(0.0, 800.0).key("list-content")],
        ),
        None,
        (),
    )
    .list_title("Threads");
    let surface = win.managed_window(
        "list",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let root = drawn(surface.into_root(), 400.0, 600.0);
    let (list_pane, _, _) = find_key(&root, Key::of("list")).expect("narrow list pane");
    let scrolled = crate::draw::find_scroll(list_pane).expect("narrow list scroll");
    let (_, _, content_y) = find_key(&root, Key::of("list-content")).expect("list content");
    let expected = crate::app_window::TOOLBAR;
    assert!(
        scrolled.covered >= expected - 0.5,
        "narrow Body::list scroll must set top fade clearance >= {expected}, got {}",
        scrolled.covered
    );
    assert!(
        content_y >= expected - 0.5,
        "narrow Body::list scrolled content must start below header clearance >= {expected}, got {content_y}"
    );
}

#[test]
fn body_sidebar_hidden_by_default_and_sidebar_open_control_visibility() {
    use crate::{App, Context, testing::AppDriver};

    struct DefaultHiddenApp {
        last_open: std::cell::Cell<bool>,
    }

    impl App for DefaultHiddenApp {
        type Message = ();

        fn update(&mut self, (): ()) {}

        fn body(&self, cx: &Context) -> Body<()> {
            self.last_open.set(cx.sidebar_open());
            Body::sidebar(label("Nav"), Page::new(label("Main")).title("Home"))
                .sidebar_hidden_by_default()
        }
    }

    #[derive(Clone)]
    enum Msg {
        Toggle,
    }

    struct ControlledSidebarApp {
        open: bool,
        toggles: usize,
    }

    impl App for ControlledSidebarApp {
        type Message = Msg;

        fn update(&mut self, message: Msg) {
            match message {
                Msg::Toggle => {
                    self.toggles += 1;
                    self.open = !self.open;
                }
            }
        }

        fn body(&self, _: &Context) -> Body<Msg> {
            Body::sidebar(label("Nav"), Page::new(label("Main")).title("Home"))
                .sidebar_open(self.open, Msg::Toggle)
        }
    }

    let mut hidden_driver = AppDriver::with_size(960.0, 600.0, |_| DefaultHiddenApp {
        last_open: std::cell::Cell::new(true),
    });
    hidden_driver.press("Window Menu");
    assert!(
        hidden_driver.shows("Show Sidebar"),
        "sidebar_hidden_by_default must start hidden on wide windows"
    );
    hidden_driver.press("Show Sidebar");
    assert!(
        hidden_driver.with(|app| app.last_open.get()),
        "first toggle must open a default-hidden sidebar"
    );
    hidden_driver.shortcut("F9");
    assert!(
        !hidden_driver.with(|app| app.last_open.get()),
        "second toggle must hide the sidebar again"
    );
    hidden_driver.press("Window Menu");
    assert!(hidden_driver.shows("Show Sidebar"));

    let mut driver = AppDriver::with_size(960.0, 600.0, |_| ControlledSidebarApp {
        open: false,
        toggles: 0,
    });
    driver.press("Window Menu");
    assert!(driver.shows("Show Sidebar"));
    driver.press("Show Sidebar");
    assert_eq!(driver.with(|app| (app.open, app.toggles)), (true, 1));
    driver.press("Window Menu");
    assert!(driver.shows("Hide Sidebar"));
    driver.press("Hide Sidebar");
    assert_eq!(driver.with(|app| (app.open, app.toggles)), (false, 2));

    driver.shortcut("F9");
    assert_eq!(driver.with(|app| (app.open, app.toggles)), (true, 3));
    driver.shortcut("F9");
    assert_eq!(driver.with(|app| (app.open, app.toggles)), (false, 4));

    driver.resize(420.0, 600.0);
    driver.press("Show Sidebar");
    assert_eq!(driver.with(|app| (app.open, app.toggles)), (true, 5));

    driver.shortcut("Escape");
    assert_eq!(driver.with(|app| (app.open, app.toggles)), (false, 6));
}
