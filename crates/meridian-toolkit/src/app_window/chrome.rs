use std::{cell::RefCell, rc::Rc};

use meridian_motion::Spring;
use meridian_style::Tier;

use crate::{
    WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMotion, controls,
    dialog::scrim_sink,
    menu::MenuItem,
    navigation, paint,
    view::{Align, Axis, Drag, Finger, Insets, Sink, View, Widget, empty, scroll},
};

use super::{
    AppWindow, AppWindowMessage, Dispatch, INFO_KEY, PANEL_TOP, Page, SIDEBAR_KEY, SLIDE,
    SWIPE_EDGE,
};

pub(super) struct Chrome<'a, M> {
    pub(super) window: &'a AppWindow,
    pub(super) told: Dispatch<M>,
    pub(super) close: Sink<M>,
    pub(super) sidebar_toggle: Sink<M>,
    pub(super) sidebar_away: Sink<M>,
    pub(super) info_toggle: Sink<M>,
    pub(super) menu: RefCell<Vec<Vec<MenuItem<M>>>>,
    pub(super) menu_footer: RefCell<Vec<MenuItem<M>>>,
    pub(super) leading: RefCell<Vec<View<M>>>,
    pub(super) panel_title: RefCell<Option<String>>,
    pub(super) actions: RefCell<Vec<View<M>>>,
    pub(super) end_on_info: bool,
    pub(super) sidebars: (Option<bool>, Option<bool>),
    pub(super) show_window_menu: bool,
}

pub(super) fn crossfade_keyed_page<M>(
    view: View<M>,
    page_key: Option<crate::view::Key>,
    stack_key: &'static str,
) -> View<M> {
    match page_key {
        Some(key) => crate::stack(key, [view.key(key)])
            .crossfade(Spring::QUICK)
            .key(stack_key)
            .into(),
        None => view,
    }
}

#[derive(Clone, Copy)]
enum BackShortcuts {
    Bind,
    Skip,
}

impl<M: Clone + 'static> Chrome<'_, M> {
    #[track_caller]
    pub(super) fn page(
        &self,
        page: Page<M>,
        start: bool,
        back: Option<M>,
        menu: bool,
        shows_sidebar: bool,
    ) -> View<M> {
        self.page_with_shortcuts(page, start, back, BackShortcuts::Bind, menu, shows_sidebar)
    }

    #[track_caller]
    fn page_with_shortcuts(
        &self,
        mut page: Page<M>,
        start: bool,
        back: Option<M>,
        back_shortcuts: BackShortcuts,
        menu: bool,
        shows_sidebar: bool,
    ) -> View<M> {
        let back = page.back.take().or(back);
        let (bar, bar_clearance) =
            self.page_toolbar(&mut page, start, back.clone(), menu, shows_sidebar);
        let below = if page.pill.is_some() {
            navigation::PILL + navigation::PILL_BOTTOM
        } else {
            0.0
        };
        let background = page
            .background
            .map_or(paint::WINDOW, crate::view::Paint::Color);
        let shown = if !page.scrolled && !page.under_toolbar && page.toolbar_hidden.is_none() {
            let bar = bar.expect("static visible toolbar");
            Self::static_page_body(page, bar, below, background)
        } else {
            self.overlay_page_body(page, bar, bar_clearance, below, background)
        };
        match back.filter(|_| matches!(back_shortcuts, BackShortcuts::Bind)) {
            Some(back) => shown
                .shortcut("Escape", back.clone())
                .shortcut("<Alt>Left", back),
            None => shown,
        }
    }

    #[track_caller]
    fn static_page_body(
        page: Page<M>,
        bar: View<M>,
        below: f32,
        background: crate::view::Paint,
    ) -> View<M> {
        let content = match page.placed {
            Some(placed) => page.content.on_placed(move |at| placed(at)),
            None => page.content,
        };
        let stacked =
            add_vertical_margin(Self::stack_with_pinned(page.pinned, content), 0.0, below);
        let below_bar: View<M> = match page.sticky_overlay {
            Some(sticky) => {
                crate::overlay![stacked.expand(), sticky.align(Align::Fill, Align::Start)].into()
            }
            None => stacked,
        };
        crate::overlay![
            crate::column![bar, below_bar.expand()].expand(),
            ..page.pill
        ]
        .expand()
        .clip()
        .background(background)
        .into()
    }

    #[track_caller]
    fn overlay_page_body(
        &self,
        page: Page<M>,
        bar: Option<View<M>>,
        bar_clearance: f32,
        below: f32,
        background: crate::view::Paint,
    ) -> View<M> {
        let bottom_corner = if self.end_on_info {
            crate::view::CornerClearance::None
        } else {
            crate::view::CornerClearance::Scaled(meridian_style::WINDOW_RADIUS)
        };
        let placed = |view: View<M>| match page.placed {
            Some(placed) => view.on_placed(move |at| placed(at)),
            None => view,
        };
        let sticky_over = page.sticky_overlay.map(|sticky| {
            add_vertical_margin(sticky.align(Align::Fill, Align::Start), bar_clearance, 0.0)
        });
        let (body, pinned_over) = if page.scrolled {
            let content = placed(Self::scrolled(
                page.content,
                page.title,
                bar_clearance,
                below,
                bottom_corner,
                page.pinned,
            ));
            (content, sticky_over)
        } else if page.under_toolbar {
            let pinned_view = page
                .pinned
                .map(|pinned| add_vertical_margin(align_pinned(pinned), bar_clearance, 0.0));
            let pinned = match (pinned_view, sticky_over) {
                (Some(p), Some(s)) => Some(crate::overlay![p, s].into()),
                (p, s) => p.or(s),
            };
            (placed(page.content), pinned)
        } else {
            let stacked = Self::stack_with_pinned(page.pinned, placed(page.content));
            let top = if page.toolbar_hidden == Some(true) {
                0.0
            } else {
                bar_clearance
            };
            (add_vertical_margin(stacked, top, below), sticky_over)
        };
        crate::overlay![body.expand(), ..pinned_over, ..bar, ..page.pill]
            .expand()
            .clip()
            .background(background)
            .into()
    }

    #[track_caller]
    fn panel_of(
        top: Option<View<M>>,
        mut content: View<M>,
        width: f32,
        floating: bool,
        start: bool,
        inset: f32,
    ) -> View<M> {
        clear_panel_scroll_corners(&mut content, top.is_none(), true);
        let content = if top.is_some() {
            content
        } else {
            add_vertical_margin(content, PANEL_TOP, 0.0)
        };
        let panel: View<M> = crate::column![..top, content.expand()]
            .fixed_width(width)
            .expand_height()
            .radius_within(meridian_style::WINDOW_RADIUS, inset)
            .clip()
            .into();
        panel
            .styled(move |look, style| {
                controls::part(look, style, Tier::Card, style.sidebar);
                // Docked, it floats beside the page as the toolbar's pills
                // do and casts their shadow; over the page, the cards'.
                if !floating {
                    look.box_shadow = style
                        .shadows_enabled
                        .then(|| controls::cast(style.shadows.bar));
                    look.glass = None;
                }
            })
            .input_region()
            .margin(Insets {
                top: inset,
                right: if start { 0.0 } else { inset },
                bottom: inset,
                left: if start { inset } else { 0.0 },
            })
            .align(if start { Align::Start } else { Align::End }, Align::Fill)
    }

    fn swipe_message(drag: Drag) -> AppWindowMessage {
        let along = if drag.finger == Finger::Pointer {
            0.0
        } else {
            drag.dx
        };
        AppWindowMessage::SidebarSwiped(along)
    }

    #[track_caller]
    pub(super) fn with_sidebar(
        &self,
        sidebar: View<M>,
        page: Page<M>,
        width: f32,
        left_room: f32,
        narrow: bool,
        out: bool,
    ) -> View<M> {
        let docked = left_room > 0.0;
        let away = self.sidebar_away.clone();
        let top = self.panel_top();
        let rows = if narrow {
            away.clone().attach_picked(sidebar)
        } else {
            sidebar
        };
        let inset = self.window.inset();
        let panel = Self::panel_of(top, rows, width, narrow, true, inset);
        let panel = slid(panel, docked || out, -(width + inset));
        let panel = if out {
            let panel = away.clone().attach_shortcut(panel, "Escape");
            let panel = away.clone().attach_shortcut(panel, SIDEBAR_KEY);
            let panel = if self.sidebars.1.is_some() {
                self.info_toggle.clone().attach_shortcut(panel, INFO_KEY)
            } else {
                panel
            };
            self.told
                .attach_drag_across(panel, Self::swipe_message)
                .modal()
        } else {
            panel
        };
        let page_key = page.key;
        let page = self.page(page, !docked, None, true, narrow);
        let page = crossfade_keyed_page(page, page_key, "sidebar-page-stack");
        let page = if narrow && !out {
            self.told
                .attach_edge_swipe(page, SWIPE_EDGE, Self::swipe_message)
        } else {
            page
        };
        crate::overlay![
            crate::overlay![page]
                .margin(Insets {
                    left: left_room,
                    ..Insets::default()
                })
                .key("page"),
            faded_shade(out, away).key("shade"),
            panel.key("sidebar"),
        ]
        .into()
    }

    #[track_caller]
    pub(super) fn with_list(
        &self,
        list: View<M>,
        page: Option<Page<M>>,
        back: M,
        narrow: bool,
        width: f32,
        left_room: f32,
    ) -> View<M> {
        let docked = !narrow && left_room > 0.0;
        let inset = self.window.inset();
        let (base, panel_content, top) = if narrow {
            let has_detail = page.is_some();
            // Build the visible detail page before the off-screen list header
            // so the visible page receives `menu` and `menu_footer`.
            let detail = page.map(|page| {
                self.page(page, true, Some(back.clone()), true, false)
                    .key("detail")
            });
            let mut list = list;
            let top_bar = self.narrow_list_top();
            let first: View<M> =
                if apply_narrow_list_scroll(&mut list, self.window.toolbar_height()) {
                    crate::overlay![list.expand(), top_bar]
                        .background(paint::WINDOW)
                        .key("list")
                        .into()
                } else {
                    crate::column![top_bar, list.expand()]
                        .background(paint::WINDOW)
                        .key("list")
                        .into()
                };
            let first = if has_detail {
                first.enabled(false).hidden_from_access()
            } else {
                first
            };
            let mut pages = vec![first];
            if let Some(detail) = detail {
                pages.push(detail);
            }
            let shown = usize::from(has_detail);
            let turned = back;
            let carousel: View<M> = crate::carousel(Axis::Across, pages)
                .page(shown)
                .on_page_changed(move |_| turned.clone())
                .into();
            (carousel, empty(), None)
        } else {
            let top = self.panel_top();
            let detail = page.unwrap_or_else(|| Page::new(empty()));
            let page_key = detail.key;
            let detail = self.page(detail, !docked, None, true, false);
            let detail = crossfade_keyed_page(detail, page_key, "detail-stack");
            (detail, list, top)
        };
        let panel = Self::panel_of(top, panel_content, width, false, true, inset);
        let panel = slid(panel, docked, -(width + inset));
        crate::overlay![
            crate::overlay![base]
                .margin(Insets {
                    left: left_room,
                    ..Insets::default()
                })
                .key("page"),
            panel.key("list-panel"),
        ]
        .into()
    }

    #[track_caller]
    pub(super) fn with_pages(&self, pages: Vec<Page<M>>, back: &Rc<dyn Fn(usize) -> M>) -> View<M> {
        if pages.is_empty() {
            return self.page(Page::new(empty()), true, None, true, false);
        }
        let top = pages.len().saturating_sub(1);
        // Build from top down so the visible page claims `menu` and `menu_footer`.
        let mut views: Vec<View<M>> = pages
            .into_iter()
            .enumerate()
            .rev()
            .map(|(at, page)| {
                let view = self
                    .page_with_shortcuts(
                        page,
                        true,
                        (at > 0).then(|| back(at)),
                        BackShortcuts::Skip,
                        true,
                        false,
                    )
                    .key(("page", at));
                if at < top {
                    view.enabled(false).hidden_from_access()
                } else {
                    view
                }
            })
            .collect();
        views.reverse();
        let turned = Rc::clone(back);
        let shown = crate::carousel(Axis::Across, views)
            .page(top)
            .on_page_changed(move |at| turned(at + 1));
        if top == 0 {
            return shown.into();
        }
        shown
            .shortcut("Escape", back(top))
            .shortcut("<Alt>Left", back(top))
            .into()
    }

    #[track_caller]
    pub(super) fn info_sidebar(
        &self,
        info: View<M>,
        width: f32,
        docked: bool,
        shown: bool,
        out: bool,
        away: Sink<M>,
    ) -> [View<M>; 2] {
        let inset = self.window.inset();
        let panel = Self::panel_of(
            self.info_top(!docked, &away),
            info,
            width,
            !docked,
            false,
            inset,
        );
        let panel = slid(panel, shown, width + inset);
        let panel = if shown {
            panel.slide_fade_transition(SLIDE, width + inset, 0.0)
        } else {
            panel
        };
        let panel = if out {
            let panel = away.clone().attach_shortcut(panel, "Escape");
            let panel = away.clone().attach_shortcut(panel, INFO_KEY);
            let panel = if self.sidebars.0.is_some() {
                self.sidebar_toggle
                    .clone()
                    .attach_shortcut(panel, SIDEBAR_KEY)
            } else {
                panel
            };
            panel.modal()
        } else {
            panel
        };
        [faded_shade(out, away).key("info shade"), panel.key("info")]
    }

    fn stack_with_pinned(pinned: Option<View<M>>, content: View<M>) -> View<M> {
        match pinned {
            Some(pinned) => crate::column![align_pinned(pinned), content.expand()].into(),
            None => content,
        }
    }

    #[track_caller]
    fn scrolled(
        content: View<M>,
        title: Option<String>,
        toolbar: f32,
        below: f32,
        bottom_corner: crate::view::CornerClearance,
        pinned: Option<View<M>>,
    ) -> View<M> {
        let column = crate::column![content]
            .margin(Insets {
                top: toolbar,
                bottom: below,
                ..Insets::default()
            })
            .key("scroll-content");
        // Its bar, and what is sticky in it, keep clear of the toolbar; its
        // bar keeps clear of the window's corner too.
        let view = View::from(scroll(Axis::Down, column).key(("page", title)))
            .bar_ends_with_corners(
                (toolbar, crate::view::CornerClearance::None),
                (0.0, bottom_corner),
            )
            .covered(toolbar);
        match pinned {
            Some(header) => view.pinned_header(align_pinned(header)),
            None => view,
        }
    }
}

fn align_pinned<M>(mut view: View<M>) -> View<M> {
    view.layout.align[1] = Align::Start;
    if let Some(alt) = &mut view.alternate {
        alt.layout.align[1] = Align::Start;
    }
    view
}

fn apply_narrow_list_scroll<M>(view: &mut View<M>, clearance: f32) -> bool {
    let crate::view::Kind::Scroll(scroll) = &mut view.kind else {
        return false;
    };
    if scroll.axis != Axis::Down {
        return false;
    }
    scroll.covered = scroll.covered.max(clearance);
    scroll.bar_ends.start = scroll.bar_ends.start.max(clearance);
    scroll.bar_ends.start_corner = crate::view::CornerClearance::None;
    scroll.content.layout.margin.top += clearance;
    if let Some(alt) = &mut scroll.content.alternate {
        alt.layout.margin.top += clearance;
    }
    true
}

fn add_vertical_margin<M>(mut view: View<M>, top: f32, bottom: f32) -> View<M> {
    view.layout.margin.top += top;
    view.layout.margin.bottom += bottom;
    if let Some(alt) = &mut view.alternate {
        alt.layout.margin.top += top;
        alt.layout.margin.bottom += bottom;
    }
    view
}

fn clear_panel_scroll_corners<M>(view: &mut View<M>, at_top: bool, at_bottom: bool) {
    let is_default = |corner| {
        matches!(
            corner,
            crate::view::CornerClearance::Scaled(base)
                if (base - crate::tree::BAR_ENDS).abs() < 1e-4
        )
    };
    match &mut view.kind {
        crate::view::Kind::Scroll(scroll) if scroll.axis == Axis::Down => {
            if is_default(scroll.bar_ends.start_corner) {
                scroll.bar_ends.start_corner = if at_top {
                    crate::view::CornerClearance::Panel
                } else {
                    crate::view::CornerClearance::None
                };
            }
            if at_bottom && is_default(scroll.bar_ends.end_corner) {
                scroll.bar_ends.end_corner = crate::view::CornerClearance::Panel;
            }
        }
        crate::view::Kind::Overlay(children) => {
            for child in children {
                clear_panel_scroll_corners(child, at_top, at_bottom);
            }
        }
        crate::view::Kind::Boxed(boxed) if boxed.axis == Axis::Down => {
            let len = boxed.children.len();
            if let Some(first) = boxed.children.first_mut() {
                clear_panel_scroll_corners(first, at_top, at_bottom && len == 1);
            }
            if len > 1
                && let Some(last) = boxed.children.last_mut()
            {
                clear_panel_scroll_corners(last, false, at_bottom);
            }
        }
        _ => {}
    }
}

#[track_caller]
fn slid<M>(panel: View<M>, shown: bool, away: f32) -> View<M> {
    if shown {
        return panel;
    }
    panel
        .offset(away, 0.0)
        .opacity(0.0)
        .enabled(false)
        .hidden_from_access()
}

#[track_caller]
fn faded_shade<M: Clone>(shown: bool, away: Sink<M>) -> View<M> {
    scrim_sink(Some(away))
        .opacity(if shown { 1.0 } else { 0.0 })
        .enabled(shown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        About, Body, draw::drawn, navigation::PillAction, surface::WindowOptions, tree::Node,
        view::Key,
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

    fn layout_page(page: Page<()>) -> Node<()> {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let win = AppWindow::on_run(None, About::default(), &noop_run());
        let surface = win.managed_window(
            "main",
            WindowOptions::default(),
            Body::page(page),
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        drawn(surface.into_root(), 800.0, 600.0)
    }

    fn assert_margins(root: &Node<()>, expected_bottom_clearance: f32) {
        let (toolbar, _, _) = find_key(root, Key::of("toolbar")).expect("toolbar node");
        let (content, x, y) = find_key(root, Key::of("content")).expect("content node");
        let right = 800.0 - (x + content.place.width);
        let top = y - toolbar.place.height;
        let bottom = 600.0 - (y + content.place.height);
        assert!((x - 16.0).abs() < 0.5, "left margin lost: {x}");
        assert!((right - 16.0).abs() < 0.5, "right margin lost: {right}");
        assert!((top - 16.0).abs() < 0.5, "top margin lost: {top}");
        assert!(
            (bottom - (16.0 + expected_bottom_clearance)).abs() < 0.5,
            "bottom margin mismatch: {bottom} vs {}",
            16.0 + expected_bottom_clearance
        );
    }

    #[test]
    fn static_page_body_preserves_content_margins() {
        let plain = layout_page(
            Page::new(empty().expand().margin(Insets::all(16.0)).key("content")).title("Logs"),
        );
        assert_margins(&plain, 0.0);

        let with_pill = layout_page(
            Page::new(empty().expand().margin(Insets::all(16.0)).key("content"))
                .title("Logs")
                .action_pill([PillAction::new("user-trash-symbolic", "Delete", Some(()))]),
        );
        assert_margins(&with_pill, navigation::PILL + navigation::PILL_BOTTOM);
    }

    #[test]
    fn overlay_page_body_preserves_content_margins() {
        let root = layout_page(
            Page::new(empty().expand().margin(Insets::all(16.0)).key("content"))
                .title("Logs")
                .toolbar_hidden(false)
                .action_pill([PillAction::new("user-trash-symbolic", "Delete", Some(()))]),
        );
        assert_margins(&root, navigation::PILL + navigation::PILL_BOTTOM);
    }
}
