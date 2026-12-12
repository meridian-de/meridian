mod chrome;
mod shortcuts;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use super::*;
use crate::{
    button::button,
    draw::drawn,
    i18n::tr,
    navigation::PillAction,
    rows::toggle_group,
    tree::Node,
    view::{Key, label},
};

fn noop_run() -> Rc<dyn Fn(AppWindowMessage)> {
    Rc::new(|_| {})
}

fn find_key<M>(node: &Node<M>, target: Key) -> Option<(&Node<M>, f32, f32)> {
    if node.key == Some(target) {
        return Some((node, node.place.x, node.place.y));
    }
    for child in &node.children {
        if let Some((found, x, y)) = find_key(child, target) {
            return Some((found, node.place.x + x, node.place.y + y));
        }
    }
    None
}

fn find_all_with_press<'a, M>(node: &'a Node<M>, out: &mut Vec<&'a Node<M>>) {
    if node.handlers.pressable() && node.layout.gives_way.is_some() {
        out.push(node);
    }
    for child in &node.children {
        find_all_with_press(child, out);
    }
}

#[test]
fn page_new_clears_toolbar_pinned_and_action_pill() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let win = AppWindow::on_run(None, About::default(), &noop_run());
    let body = Body::page(
        Page::new(empty().expand().key("content"))
            .title("Processes")
            .subtitle("142 running")
            .pinned(empty().min_size(0.0, 40.0).key("pinned"))
            .action_pill([PillAction::new("user-trash-symbolic", "End", Some(()))]),
    );
    let surface = win.managed_window(
        "main",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let root = drawn(surface.into_root(), 800.0, 600.0);

    let (toolbar, _, _) = find_key(&root, Key::of("toolbar")).expect("toolbar node");
    let (pinned, _, pinned_y) = find_key(&root, Key::of("pinned")).expect("pinned node");
    let (content, _, content_y) = find_key(&root, Key::of("content")).expect("content node");

    assert!(
        (pinned_y - toolbar.place.height).abs() < 0.5,
        "pinned starts right below toolbar: {pinned_y} vs {}",
        toolbar.place.height
    );
    assert!(
        (content_y - (toolbar.place.height + pinned.place.height)).abs() < 0.5,
        "content starts below pinned without overlap: {content_y} vs {}",
        toolbar.place.height + pinned.place.height
    );
    let expected_bottom = 600.0 - (navigation::PILL + navigation::PILL_BOTTOM);
    assert!(
        (content_y + content.place.height - expected_bottom).abs() < 0.5,
        "content reserves bottom clearance for action pill: end={} vs {expected_bottom}",
        content_y + content.place.height
    );
}

#[test]
fn page_scrolled_offsets_content_below_pinned_header() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let win = AppWindow::on_run(None, About::default(), &noop_run());
    let body = Body::page(
        Page::scrolled(empty::<()>().min_size(0.0, 1200.0).key("content"))
            .title("Library")
            .pinned(empty().min_size(0.0, 44.0).key("pinned")),
    );
    let surface = win.managed_window(
        "main",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let root = drawn(surface.into_root(), 800.0, 600.0);

    let (pinned, _, pinned_y) = find_key(&root, Key::of("pinned")).expect("pinned node");
    let (_, _, content_y) = find_key(&root, Key::of("content")).expect("content node");

    assert!(
        (pinned_y - TOOLBAR).abs() < 0.5,
        "pinned starts right below toolbar: {pinned_y}"
    );
    assert!(
        (content_y - (TOOLBAR + pinned.place.height)).abs() < 0.5,
        "scrolled content starts below pinned without overlap: {content_y} vs {}",
        TOOLBAR + pinned.place.height
    );
}

#[test]
fn page_scrolled_with_below_width_pinned_keeps_content_on_screen() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let win = AppWindow::on_run(None, About::default(), &noop_run());
    let pinned = empty()
        .min_size(0.0, 44.0)
        .margin(Insets::x(24.0))
        .below_width(600.0, empty().min_size(0.0, 44.0).margin(Insets::x(16.0)))
        .key("pinned");
    let body = Body::page(
        Page::scrolled(empty::<()>().min_size(0.0, 1200.0).key("content"))
            .title("Library")
            .pinned(pinned),
    );
    let surface = win.managed_window(
        "main",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let mut root = Node::new(surface.into_root());
    let mut typesetter = meridian_text::Typesetter::default();
    root.allocate_root(
        crate::tree::Place {
            x: 0.0,
            y: 0.0,
            width: 360.0,
            height: 600.0,
        },
        &mut typesetter,
    );

    let (pinned_node, _, pinned_y) = find_key(&root, Key::of("pinned")).expect("pinned node");
    let (_, _, content_y) = find_key(&root, Key::of("content")).expect("content node");

    assert!(
        (pinned_node.layout.margin.left - 16.0).abs() < 0.5,
        "below_width alternate must activate at 360 px: margin.left={}",
        pinned_node.layout.margin.left
    );
    assert!(
        (pinned_node.place.height - 44.0).abs() < 0.5,
        "below_width pinned header must keep natural height 44 px, got {}",
        pinned_node.place.height
    );
    assert!(
        (pinned_y - TOOLBAR).abs() < 0.5,
        "pinned starts right below toolbar: {pinned_y}"
    );
    assert!(
        (content_y - (TOOLBAR + 44.0)).abs() < 0.5,
        "scrolled content must stay on screen right below pinned header: {content_y}"
    );
}

#[test]
fn page_pinned_preserves_caller_horizontal_alignment() {
    use crate::Align;
    let _loop = meridian_loop::Loop::new().expect("loop");
    for (mode, page) in [
        (
            "stacked",
            Page::new(empty::<()>().expand()).title("Stacked").pinned(
                empty()
                    .min_size(120.0, 40.0)
                    .align(Align::Center, Align::Start)
                    .key("pinned"),
            ),
        ),
        (
            "scrolled",
            Page::scrolled(empty::<()>().min_size(0.0, 1200.0))
                .title("Scrolled")
                .pinned(
                    empty()
                        .min_size(120.0, 40.0)
                        .align(Align::Center, Align::Start)
                        .key("pinned"),
                ),
        ),
        (
            "under_toolbar",
            Page::new(empty::<()>().expand())
                .title("Under")
                .under_toolbar()
                .pinned(
                    empty()
                        .min_size(120.0, 40.0)
                        .align(Align::Center, Align::Start)
                        .key("pinned"),
                ),
        ),
    ] {
        let win = AppWindow::on_run(None, About::default(), &noop_run());
        let surface = win.managed_window(
            "main",
            WindowOptions::default(),
            Body::page(page),
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let root = drawn(surface.into_root(), 800.0, 600.0);
        let (pinned, pinned_x, _) = find_key(&root, Key::of("pinned")).expect(mode);
        assert!(
            (pinned.place.width - 120.0).abs() < 0.5 && (pinned_x - 340.0).abs() < 0.5,
            "{mode}: centered pinned header must keep 120 px centered at x=340, got x={pinned_x} w={}",
            pinned.place.width
        );
    }
}

#[test]
fn toolbar_text_buttons_overflow_before_shrinking_across_widths() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let layout_at = |width: f32| {
        let win = AppWindow::on_run(None, About::default(), &noop_run());
        let body = Body::page(
            Page::new(empty().expand())
                .title("Workspace Settings")
                .leading(toggle_group(
                    [
                        crate::rows::Toggle::text("Apps", ()),
                        crate::rows::Toggle::text("Tree", ()),
                    ],
                    Some(0),
                ))
                .action(
                    button("Sync Repository")
                        .icon("emblem-synchronizing-symbolic")
                        .on_press(()),
                )
                .action(button("Export Report").on_press(())),
        );
        let surface = win.managed_window(
            "main",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let root = drawn(surface.into_root(), width, 600.0);
        let mut actions = Vec::new();
        find_all_with_press(&root, &mut actions);
        actions
            .into_iter()
            .map(|node| (node.left_out, node.place.width))
            .collect::<Vec<_>>()
    };

    let narrow = layout_at(380.0);
    assert_eq!(narrow.len(), 2);
    assert!(
        narrow.iter().any(|&(left_out, _)| left_out),
        "at 380 px at least one text action overflows into the window menu: {narrow:?}"
    );
    for &(left_out, w) in &narrow {
        if !left_out {
            assert!(w >= 90.0, "kept text button must not clip to 'S...': {w}");
        }
    }

    let medium = layout_at(800.0);
    for &(left_out, w) in &medium {
        if !left_out {
            assert!(
                w >= 90.0,
                "at 800 px kept text button stays full width: {w}"
            );
        }
    }

    let wide = layout_at(1200.0);
    assert!(
        wide.iter().all(|&(left_out, w)| !left_out && w >= 90.0),
        "at 1200 px all text buttons stay visible at full width: {wide:?}"
    );
}

#[test]
fn page_background_and_toolbar_hidden_collapse_inset() {
    fn has_translucent_bg<M>(node: &crate::tree::Node<M>) -> bool {
        let own = node.look.fill.is_some_and(|f| {
            matches!(
                f,
                crate::view::Fill::Paint(crate::view::Paint::Color(c))
                    if (c[3] - 0.7).abs() < 1e-4
            )
        });
        own || node.children.iter().any(has_translucent_bg)
    }
    fn find_key_y<M>(node: &crate::tree::Node<M>, key: crate::view::Key, y: f32) -> Option<f32> {
        let y = y + node.place.y;
        if node.key == Some(key) {
            return Some(y);
        }
        node.children
            .iter()
            .find_map(|child| find_key_y(child, key, y))
    }
    let _loop = meridian_loop::Loop::new().expect("loop");
    let win = AppWindow::on_run(None, About::default(), &noop_run());
    let bg = [0.1, 0.2, 0.3, 0.7];
    let page = Page::new(empty::<&'static str>().expand().key("content"))
        .toolbar_hidden(true)
        .background(bg);
    let body = Body::page(page);
    let surface = win.managed_window(
        "translucent",
        WindowOptions::default(),
        body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let root = drawn(surface.into_root(), 400.0, 300.0);
    assert!(
        has_translucent_bg(&root),
        "page must apply flat translucent background color"
    );
    let content_y = find_key_y(&root, crate::view::Key::of("content"), 0.0).expect("content");
    assert!(
        content_y.abs() < 0.5,
        "toolbar_hidden(true) must collapse top inset to 0, got {content_y}"
    );
    let _program = crate::Program::<()>::new("org.example.Multi").multi_instance();
}

#[test]
fn resize_skips_rebuild_when_layout_facts_are_unchanged() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    let style = meridian_style::Style::new(meridian_style::Choices::default());
    let base_cx = crate::Context::of(&style);

    // Plain page without sidebars: initial size triggers rebuild, later resizes do not
    // until narrow threshold is crossed or size() is read.
    let _: crate::surface::Surface<()> = win.managed_window(
        "plain",
        WindowOptions::default(),
        Body::page(Page::new(label("Body"))),
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    assert!(win.update_changed(AppWindowMessage::Sized(900.0, 600.0)));
    assert!(!win.update_changed(AppWindowMessage::Sized(950.0, 620.0)));
    assert!(!win.update_changed(AppWindowMessage::Sized(1000.0, 700.0)));
    // Crossing narrow breakpoint triggers rebuild.
    assert!(win.update_changed(AppWindowMessage::Sized(500.0, 700.0)));
    assert!(!win.update_changed(AppWindowMessage::Sized(520.0, 700.0)));

    // Reading cx.size() opts back into rebuilds on every resize.
    win.reset_size_read();
    let cx = win.context(&base_cx);
    let _ = cx.size();
    win.note_size_read(cx.size_read.get());
    assert!(win.update_changed(AppWindowMessage::Sized(525.0, 700.0)));

    // Sidebar window rebuilds only when rounded sidebar width changes (or breakpoint crosses).
    win.reset_size_read();
    let _: crate::surface::Surface<()> = win.managed_window(
        "sidebar",
        WindowOptions::default(),
        Body::sidebar(label("Nav"), Page::new(label("Main"))),
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    assert!(win.update_changed(AppWindowMessage::Sized(1200.0, 700.0)));
    // Past 1120px, sidebar clamps at SIDEBAR_MOST (280px), so resize skips rebuild.
    assert!(!win.update_changed(AppWindowMessage::Sized(1250.0, 720.0)));
    // Between 880..1120px, 1px resize keeps rounded width equal; 4px resize changes it.
    assert!(win.update_changed(AppWindowMessage::Sized(1000.0, 720.0)));
    assert!(!win.update_changed(AppWindowMessage::Sized(1001.0, 720.0)));
    assert!(win.update_changed(AppWindowMessage::Sized(1004.0, 720.0)));
}

#[test]
fn page_leading_controls_are_preserved_after_back_button() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let mut win = AppWindow::on_run(None, About::default(), &noop_run());
    win.update(AppWindowMessage::Sized(480.0, 600.0));
    let labels_of = |root: &crate::tree::Node<i32>| -> Vec<String> {
        crate::access::tree(root, (crate::access::Role::Window, ""), None, &[])
            .nodes
            .into_iter()
            .filter_map(|(_, n)| n.label().map(str::to_owned))
            .collect()
    };
    let back_label = tr!("back");

    let page = Page::new(label("Body"))
        .title("Item")
        .back(1)
        .leading(button("Filter").on_press(2))
        .leading(button("Refresh").on_press(3));
    let surface = win.managed_window(
        "detail",
        WindowOptions::default(),
        Body::page(page),
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let root = drawn(surface.into_root(), 480.0, 600.0);
    let (leading, _, _) = find_key(&root, Key::of("leading")).expect("leading capsule");
    let row = &leading.children[0];
    assert_eq!(row.children.len(), 3, "back button plus both leading items");
    assert_eq!(row.children[0].key, Some(Key::of("back")));
    assert!(row.children[0].place.x < row.children[1].place.x);
    assert!(row.children[1].place.x < row.children[2].place.x);
    let labels = labels_of(&root);
    assert!(labels.contains(&back_label));
    assert!(labels.iter().any(|l| l == "Filter"));
    assert!(labels.iter().any(|l| l == "Refresh"));

    let list_body = Body::list(
        label("List"),
        Some(
            Page::new(label("Detail"))
                .title("Detail")
                .leading(button("Pin").on_press(2)),
        ),
        1,
    );
    let list_surface = win.managed_window(
        "narrow-list",
        WindowOptions::default(),
        list_body,
        noop_run(),
        Rc::new(|| {}),
        1.0,
    );
    let list_labels = labels_of(&drawn(list_surface.into_root(), 480.0, 600.0));
    assert!(list_labels.contains(&back_label));
    assert!(list_labels.iter().any(|l| l == "Pin"));
}

#[test]
fn component_update_changed_skips_view_rebuild_on_same_breakpoint_resize() {
    #[derive(Clone)]
    enum Msg {
        Window(AppWindowMessage),
        Close,
    }

    struct Host {
        window: AppWindow,
        views: Cell<usize>,
    }

    impl crate::surface::Component for Host {
        type Message = Msg;

        fn update(&mut self, message: Msg) {
            let _ = self.update_changed(message);
        }

        fn update_changed(&mut self, message: Msg) -> bool {
            match message {
                Msg::Window(msg) => self.window.update_changed(msg),
                Msg::Close => true,
            }
        }

        fn view(&self, cx: &crate::Context) -> Vec<crate::surface::Surface<Msg>> {
            self.views.set(self.views.get() + 1);
            vec![self.window.window(
                "main",
                WindowOptions::default(),
                Body::page(Page::new(label("Hello")).title("Main")),
                Msg::Window,
                Msg::Close,
                cx.style.corner_scale,
            )]
        }
    }

    let mut driver = crate::testing::Driver::new(|sender| Host {
        window: AppWindow::new(None, About::default(), &sender, Msg::Window),
        views: Cell::new(0),
    });
    let settled_views = driver.with(|c| c.views.get());

    driver
        .sender()
        .send(Msg::Window(AppWindowMessage::Sized(900.0, 620.0)));
    driver
        .sender()
        .send(Msg::Window(AppWindowMessage::Sized(960.0, 640.0)));
    driver
        .sender()
        .send(Msg::Window(AppWindowMessage::ToolbarSized(
            "Main".to_owned(),
            TOOLBAR,
        )));
    driver.settle();
    assert_eq!(
        driver.with(|c| c.views.get()),
        settled_views,
        "same-breakpoint resizes and no-op toolbar sizes must not rebuild view()"
    );

    driver
        .sender()
        .send(Msg::Window(AppWindowMessage::Sized(500.0, 640.0)));
    driver.settle();
    assert_eq!(
        driver.with(|c| c.views.get()),
        settled_views + 1,
        "crossing SPLIT_WIDTH must trigger a view() rebuild"
    );
}

fn lay_out_at_text_scale<M: 'static>(
    view: View<M>,
    width: f32,
    height: f32,
    scale: f64,
) -> crate::tree::Node<M> {
    let mut typesetter = meridian_text::Typesetter::default();
    typesetter.follow_session("", scale);
    let mut root = crate::tree::Node::new(view);
    root.allocate_root(
        crate::tree::Place {
            x: 0.0,
            y: 0.0,
            width,
            height,
        },
        &mut typesetter,
    );
    root
}

fn assert_subtitle_clearance<M>(root: &crate::tree::Node<M>, scale: f64, scrolled: bool) {
    let (bar, _, _) = find_key(root, Key::of("toolbar")).expect("toolbar");
    let (title, _, title_y) = find_key(root, Key::of("title")).expect("title pill");
    let (pinned, _, pinned_y) = find_key(root, Key::of("pinned")).expect("pinned");
    let (_, _, content_y) = find_key(root, Key::of("content")).expect("content");
    let title_text = &title.children[0];

    assert!(
        title_text.place.y >= navigation::CAPSULE_ROOM - 0.5
            && title.place.height >= title_text.place.height + 2.0 * navigation::CAPSULE_ROOM - 0.5,
        "scale={scale} scrolled={scrolled}: subtitle pill lacks vertical inset: pill_h={} text_h={} text_y={}",
        title.place.height,
        title_text.place.height,
        title_text.place.y
    );
    assert!(
        title_y >= INSET - 0.5 && bar.place.height >= title_y + title.place.height + INSET - 0.5,
        "scale={scale} scrolled={scrolled}: subtitle pill overflows toolbar inset: bar_h={} title_y={} title_h={}",
        bar.place.height,
        title_y,
        title.place.height
    );
    assert!(
        pinned_y >= bar.place.height - 0.5,
        "scale={scale} scrolled={scrolled}: pinned header ({pinned_y}) overlaps toolbar ({})",
        bar.place.height
    );
    assert!(
        content_y >= pinned_y + pinned.place.height - 0.5,
        "scale={scale} scrolled={scrolled}: content ({content_y}) overlaps pinned ({} + {})",
        pinned_y,
        pinned.place.height
    );
}

#[test]
fn page_subtitle_pill_and_toolbar_clear_pinned_and_content_across_text_scales() {
    let _loop = meridian_loop::Loop::new().expect("loop");
    let pending = Rc::new(RefCell::new(Vec::<AppWindowMessage>::new()));
    let push = Rc::clone(&pending);
    let run: Rc<dyn Fn(AppWindowMessage)> = Rc::new(move |msg| push.borrow_mut().push(msg));
    let mut win = AppWindow::on_run(None, About::default(), &run);

    let plain = win.managed_window(
        "plain",
        WindowOptions::default(),
        Body::page(
            Page::new(empty::<()>().expand().key("content"))
                .title("Processes")
                .pinned(empty().min_size(0.0, 40.0).key("pinned")),
        ),
        Rc::clone(&run),
        Rc::new(|| {}),
        1.0,
    );
    let plain_root = lay_out_at_text_scale(plain.into_root(), 800.0, 600.0, 1.0);
    let (plain_bar, _, _) = find_key(&plain_root, Key::of("toolbar")).expect("toolbar");
    let (_, _, plain_pinned_y) = find_key(&plain_root, Key::of("pinned")).expect("pinned");
    assert!((plain_bar.place.height - TOOLBAR).abs() < 0.5);
    assert!((plain_pinned_y - TOOLBAR).abs() < 0.5);

    for scale in [1.0_f64, 1.5_f64] {
        for scrolled in [false, true] {
            let build = |win: &AppWindow| {
                let page = if scrolled {
                    Page::scrolled(empty::<()>().min_size(0.0, 1200.0).key("content"))
                } else {
                    Page::new(empty::<()>().expand().key("content"))
                }
                .title("Processes")
                .subtitle("142 running")
                .pinned(empty().min_size(0.0, 40.0).key("pinned"));
                win.managed_window(
                    "sub",
                    WindowOptions::default(),
                    Body::page(page),
                    Rc::clone(&run),
                    Rc::new(|| {}),
                    1.0,
                )
            };
            let mut root = lay_out_at_text_scale(build(&win).into_root(), 800.0, 600.0, scale);
            root.tell_laid_out(&mut Vec::new());
            let msgs: Vec<_> = pending.borrow_mut().drain(..).collect();
            if msgs.into_iter().any(|msg| win.update_changed(msg)) {
                root = lay_out_at_text_scale(build(&win).into_root(), 800.0, 600.0, scale);
            }
            assert_subtitle_clearance(&root, scale, scrolled);
        }
    }
}
