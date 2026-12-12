//! Going between an app's pages: pages pushed one over another and taken
//! back, a list beside what is open in it on a wide window, and what a
//! page shows when it has nothing to show.

use meridian_text::{Font, Weight};
use std::hash::Hash;
use std::rc::Rc;

use meridian_motion::Spring;
use meridian_style::{Color, DISABLED, Shadows, Tier};

use crate::{
    IntoView, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
    access::Role,
    button::{button, icon_button},
    controls,
    i18n::tr,
    menu::MenuItem,
    paint,
    view::{
        Align, Axis, DragData, DragPhase, DropEvent, DropPhase, Insets, Key, Paint, View, Widget,
        carousel, icon, label, scroll,
    },
};

pub(crate) const CORNER_ROOM: f32 = crate::app_window::INSET;
/// How large an empty state's icon is, the room between its parts, and
/// how wide its description runs at most.
pub(crate) const EMPTY_STATE_ICON: f32 = 64.0;
pub(crate) const EMPTY_STATE_SPACING: f32 = 12.0;
pub(crate) const EMPTY_STATE_SIDES: f32 = 24.0;
pub(crate) const EMPTY_STATE_WIDTH: f32 = 360.0;
pub(crate) const CAPSULE_ROOM: f32 = 3.0;
pub(crate) const CAPSULE: f32 = crate::button::SMALL + 2.0 * CAPSULE_ROOM;
pub(crate) const CAPSULE_RADIUS: f32 = crate::button::REGULAR_RADIUS;
const CAPSULE_RADIUS_TOUCH: f32 = 11.0;

pub(crate) fn capsule_height() -> f32 {
    crate::density::density_sized(CAPSULE, crate::button::SMALL_TOUCH + 2.0 * CAPSULE_ROOM)
}

pub(crate) fn capsule_radius() -> f32 {
    crate::density::density_sized(CAPSULE_RADIUS, CAPSULE_RADIUS_TOUCH)
}
pub(crate) const TAB_HEIGHT: f32 = crate::button::SMALL;
pub(crate) const TAB_LEAST: f32 = 120.0;
pub(crate) const TAB_MOST: f32 = 220.0;
pub(crate) const TAB_CLOSE: f32 = 22.0;
pub(crate) const TABS_SPACING: f32 = 6.0;
/// A mark of an index bar: how wide, and how tall at least.
pub(crate) const INDEX_WIDTH: f32 = 20.0;
pub(crate) const INDEX_MARK: f32 = 16.0;
pub(crate) const CRUMB_ARROW: f32 = 12.0;
/// The pill of actions on what is chosen: how tall, how far from a
/// window's sides and bottom, how wide at most, how far its actions are
/// inside its ends, and how large their symbols are.
pub(crate) const PILL: f32 = 60.0;
pub(crate) const PILL_SIDES: f32 = 14.0;
pub(crate) const PILL_BOTTOM: f32 = 30.0;
pub(crate) const PILL_MOST: f32 = 420.0;
pub(crate) const PILL_ROOM: f32 = CAPSULE_ROOM;
pub(crate) const PILL_SYMBOL: f32 = 18.0;
const PILL_FONT: Font = Font::SMALL.weight(Weight::SEMI_BOLD);

/// `stacked` pages shown one over another, the last on top. Each one
/// pushed has a back button at its top left; it, a finger or the pointer
/// dragging the page right, Escape and Alt+Left take it back, telling what
/// `back` makes of how many pages are left.
#[track_caller]
pub fn navigation<M: 'static>(
    stacked: impl IntoIterator<Item = impl IntoView<M>>,
    back: impl Fn(usize) -> M + 'static,
) -> View<M> {
    let back: Rc<dyn Fn(usize) -> M> = Rc::new(back);
    let raw: Vec<View<M>> = stacked.into_iter().map(Into::into).collect();
    let top = raw.len().saturating_sub(1);
    let stacked: Vec<View<M>> = raw
        .into_iter()
        .enumerate()
        .map(|(at, page)| {
            let page = if at == 0 {
                page
            } else {
                let button = View::from(
                    icon_button("go-previous-symbolic", tr!("back"))
                        .on_press(back(at))
                        .align(Align::Start, Align::Start)
                        .margin(Insets::all(CORNER_ROOM)),
                )
                .styled_layout(|layout, _, style| {
                    layout.margin =
                        Insets::all(crate::app_window::window_inset(style.corner_scale));
                });
                crate::overlay![page, button].into()
            };
            if at < top {
                page.enabled(false).hidden_from_access()
            } else {
                page
            }
        })
        .collect();
    let turned = Rc::clone(&back);
    let shown = carousel(Axis::Across, stacked)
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

/// What a page shows in place of what it has none of, from
/// [`empty_state`]: an icon large and dim, a title, and what to do about
/// it.
#[must_use]
pub struct EmptyState<M> {
    column: View<M>,
    icon_name: String,
    title: String,
    description: String,
    action: Option<(String, M)>,
}

/// `icon_name` large and dim over `title`, in place of what a page has
/// none of.
#[doc(alias = "placeholder")]
#[track_caller]
pub fn empty_state<M>(icon_name: impl Into<String>, title: impl Into<String>) -> EmptyState<M> {
    EmptyState {
        column: crate::column(Vec::<View<M>>::new())
            .padding(Insets::x(EMPTY_STATE_SIDES))
            .align(Align::Center, Align::Center)
            .expand()
            .into(),
        icon_name: icon_name.into(),
        title: title.into(),
        description: String::new(),
        action: None,
    }
}

impl<M> EmptyState<M> {
    /// What to do about it, under its title; none while empty.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// A suggested button under the description that fills or resolves the empty state.
    pub fn action(mut self, label: impl Into<String>, pressed: M) -> Self {
        self.action = Some((label.into(), pressed));
        self
    }
}

impl<M> From<EmptyState<M>> for View<M> {
    fn from(empty_state: EmptyState<M>) -> Self {
        let EmptyState {
            mut column,
            icon_name,
            title,
            description,
            action,
        } = empty_state;
        let parts = crate::column![
            icon(&icon_name, EMPTY_STATE_ICON)
                .opacity(0.5)
                .align(Align::Center, Align::Start),
            label(title)
                .font(Font::TITLE)
                .wrap()
                .centered()
                .max_text_width(EMPTY_STATE_WIDTH)
                .align(Align::Center, Align::Start),
            ..(!description.is_empty()).then(|| label(description)
                .wrap()
                .centered()
                .opacity(0.7)
                .max_text_width(EMPTY_STATE_WIDTH)
                .align(Align::Center, Align::Start)),
            ..action.map(|(text, pressed)| button(text)
                .suggested()
                .on_press(pressed)
                .align(Align::Center, Align::Start)
                .margin(Insets {
                    top: 6.0,
                    ..Insets::default()
                })),
        ]
        .spacing(EMPTY_STATE_SPACING);
        column.kind = View::from(parts).kind;
        column
    }
}

impl<M> IntoView<M> for EmptyState<M> {}

impl<M> Widget for EmptyState<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            column: change(self.column),
            ..self
        }
    }
}

/// Short marks down the side of a long list, as the first letters of its
/// sections: each tells what `pick` makes of its index as the pointer
/// presses it, and as a finger lands on the marks and slides along them.
#[track_caller]
pub fn index_bar<M: 'static>(
    marks: impl IntoIterator<Item = impl Into<String>>,
    pick: impl Fn(usize) -> M + 'static,
) -> View<M> {
    let marks: Vec<String> = marks.into_iter().map(Into::into).collect();
    let count = marks.len();
    let pick = Rc::new(pick);
    let shown: Vec<View<M>> = marks
        .into_iter()
        .enumerate()
        .map(|(at, mark)| {
            label(mark.clone())
                .font(Font::SMALL)
                .align(Align::Center, Align::Center)
                .min_size(INDEX_WIDTH, INDEX_MARK)
                .on_press(pick(at))
                .accessible_name(mark)
                .key(at)
                .into()
        })
        .collect();
    crate::column(shown)
        .align(Align::End, Align::Center)
        .on_touch(move |touch| {
            if !matches!(
                touch.phase,
                crate::view::Phase::Down | crate::view::Phase::Moved
            ) || count == 0
                || touch.height <= 0.0
            {
                return None;
            }
            let along = (touch.y / touch.height).clamp(0.0, 1.0);
            let at = ((along * count as f32) as usize).min(count - 1);
            Some(pick(at))
        })
        .into()
}

/// A section of a long list, as the contacts under one letter: `title`
/// over `rows` in a card list. Its heading stays at the top of the list
/// as the list scrolls, on the window's own color so the rows going by
/// under it are hidden, until the section's last row goes past it.
#[track_caller]
pub fn list_section<M: 'static>(
    title: impl Into<String>,
    rows: impl IntoIterator<Item = impl IntoView<M>>,
) -> View<M> {
    let title: String = title.into();
    let heading = crate::overlay![
        label(title.clone())
            .font(Font::HEADING)
            .ellipsize()
            .align(Align::Start, Align::Center)
            .margin(Insets {
                left: crate::rows::ROW_SIDES,
                right: crate::rows::ROW_SIDES,
                bottom: crate::preferences::SECTION_SPACING,
                ..Insets::default()
            })
    ]
    .min_size(
        0.0,
        crate::preferences::SINGLE_LINE_HEADER + crate::preferences::SECTION_SPACING,
    )
    .background(paint::WINDOW)
    .sticky();
    crate::column![heading, crate::card_list(rows)]
        .role(Role::Group)
        .accessible_name(title)
        .into()
}

/// Small buttons together on a capsule floating over a page, as on a
/// window's toolbar: as tall as a button at the regular size, its room
/// round them between them too, so one lit under the pointer stays clear
/// of one chosen beside it.
#[track_caller]
pub fn capsule<M>(buttons: impl IntoIterator<Item = impl IntoView<M>>) -> View<M> {
    pill(
        crate::row(buttons).spacing(CAPSULE_ROOM),
        Insets::all(CAPSULE_ROOM),
    )
}

/// `content` on a pill floating over a page as a capsule does, `room`
/// in from its edges: a field on the toolbar, as tall as its other parts
/// and never narrower than a circle.
#[track_caller]
pub fn pill<M>(content: impl IntoView<M>, room: impl Into<Insets>) -> View<M> {
    let size = capsule_height();
    over_page(crate::overlay![content.into().margin(room)])
        .min_size(size, size)
        .radius(capsule_radius())
}

/// An action on what is chosen in a list, on its [`action_pill`].
#[must_use]
pub struct PillAction<M> {
    symbol: String,
    name: String,
    pressed: Option<M>,
    destructive: bool,
}

impl<M> PillAction<M> {
    /// `name` under the symbolic icon `symbol`, telling `pressed`; with
    /// none it cannot be pressed, as merging one contact.
    pub fn new(symbol: impl Into<String>, name: impl Into<String>, pressed: Option<M>) -> Self {
        Self {
            symbol: symbol.into(),
            name: name.into(),
            pressed,
            destructive: false,
        }
    }

    /// One that loses what is chosen, in red.
    pub fn destructive(self) -> Self {
        Self {
            destructive: true,
            ..self
        }
    }
}

/// What can be done with what is chosen in a list while it is being
/// chosen: each of `actions` a symbol over its name, spread along a pill
/// floating at the bottom of the page.
#[track_caller]
pub fn action_pill<M>(actions: impl IntoIterator<Item = PillAction<M>>) -> View<M> {
    let actions = actions.into_iter().enumerate().map(|(at, action)| {
        let shown = crate::column![
            icon(action.symbol, PILL_SYMBOL).align(Align::Center, Align::Center),
            label(action.name.clone())
                .font(PILL_FONT)
                .ellipsize()
                .align(Align::Center, Align::Center),
        ]
        .spacing(3.0)
        .align(Align::Fill, Align::Center);
        let pill_radius = meridian_style::control_radius(PILL);
        let item = crate::overlay![shown]
            .min_size(0.0, PILL - 2.0 * PILL_ROOM)
            .radius_within(pill_radius, PILL_ROOM)
            .expand_width()
            .role(Role::Button)
            .accessible_name(action.name)
            .key(("action", at));
        let item = if action.destructive {
            item.foreground(paint::DESTRUCTIVE_TEXT)
        } else {
            item
        };
        match action.pressed {
            Some(pressed) => item
                .hover_background(Paint::Foreground(0.1))
                .pressed_background(Paint::Foreground(0.2))
                .color_transition(Spring::QUICK)
                .on_press(pressed),
            None => item.enabled(false).opacity(DISABLED),
        }
    });
    over_page(crate::overlay![
        crate::row(actions)
            .homogeneous()
            .align(Align::Fill, Align::Center)
            .margin(Insets {
                left: PILL_ROOM,
                right: PILL_ROOM,
                ..Insets::default()
            })
    ])
    .min_size(0.0, PILL)
    .radius(meridian_style::control_radius(PILL))
    .role(Role::Group)
    .clamp(PILL_MOST, PILL_MOST)
    .align(Align::Fill, Align::End)
    .margin(Insets {
        top: PILL_SIDES,
        right: PILL_SIDES,
        bottom: PILL_BOTTOM,
        left: PILL_SIDES,
    })
    .slide_fade_transition(Spring::SWIFT, 0.0, 16.0)
}

/// `bar` floating over a page in a window, on the bars' tier: glass where
/// the style has glass, which an app's has not, else in the shade of a
/// sidebar, so every part floating over a page reads as one kind of thing,
/// casting the bars' shadow.
#[track_caller]
fn over_page<M>(bar: impl IntoView<M>) -> View<M> {
    bar.into()
        .styled(|look, style| controls::part(look, style, Tier::Bar, style.sidebar))
}

/// A page's views as tabs on a capsule floating over it, `chosen` of
/// `names` marked; pressing one tells what `choose` makes of its index.
#[track_caller]
pub fn view_switcher<M: 'static>(
    names: impl IntoIterator<Item = impl Into<String>>,
    chosen: usize,
    choose: impl Fn(usize) -> M,
) -> View<M> {
    let tabs: Vec<View<M>> = names
        .into_iter()
        .enumerate()
        .map(|(at, name)| {
            let name: String = name.into();
            let tab = button(name.clone()).on_press(choose(at));
            let tab = if at == chosen { tab } else { tab.flat() };
            tab.role(Role::Tab)
                .accessible_name(name)
                .selected(at == chosen)
                .key(at)
                .into()
        })
        .collect();
    // Its tabs are buttons at the regular size.
    switcher_capsule(tabs)
}

pub(crate) fn switcher_capsule<M: 'static>(tabs: Vec<View<M>>) -> View<M> {
    let inner_radius =
        crate::density::density_sized(crate::button::REGULAR_RADIUS, crate::button::LARGE_RADIUS);
    let mut view = capsule(tabs)
        .styled(move |look, style| {
            let radius = if style.corner_scale <= 0.0 {
                0.0
            } else {
                let gap = if style.simple_corners {
                    CAPSULE_ROOM
                } else {
                    CAPSULE_ROOM / meridian_style::CONTINUOUS
                };
                inner_radius * style.corner_scale + gap
            };
            look.radii = [radius; 4];
            look.corner_scale = Some(crate::view::CornerScaling::Concentric {
                simple: style.simple_corners,
            });
        })
        .role(Role::TabList);
    view.layout.is_switcher = true;
    view
}

/// A rich tab item for [`tab_bar_items`].
#[must_use]
#[non_exhaustive]
pub struct TabItem<M> {
    pub title: String,
    pub leading: Option<View<M>>,
    pub tooltip: Option<String>,
    pub accent: Option<Color>,
    pub closable: bool,
    pub key: Option<Key>,
}

impl<M> TabItem<M> {
    /// Creates a closable tab titled `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            leading: None,
            tooltip: None,
            accent: None,
            closable: true,
            key: None,
        }
    }

    /// Places a leading widget (such as an icon or spinner) before the title.
    pub fn leading(mut self, view: impl IntoView<M>) -> Self {
        self.leading = Some(view.into());
        self
    }

    /// Sets the hover tooltip text shown over this tab.
    pub fn tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Displays a leading color dot identifying this tab.
    pub fn accent(mut self, color: Color) -> Self {
        self.accent = Some(color);
        self
    }

    /// Controls whether this tab displays a close button and closes on middle click.
    pub fn closable(mut self, closable: bool) -> Self {
        self.closable = closable;
        self
    }

    /// Stable key matching this tab across reorders, insertions, and closes so
    /// neighboring tabs glide on [`Spring::SWIFT`] instead of swapping labels
    /// in place. Defaults to the tab's positional index when unset.
    pub fn key(mut self, key: impl Hash) -> Self {
        self.key = Some(Key::of(key));
        self
    }
}

/// Documents open side by side as tabs along the top, each on a capsule
/// of its own, as wide as its title up to a limit and scrolled across
/// when they do not fit: the `shown` one of `titles` filled, a press on
/// one telling what `show` makes of its index, and its close button or
/// the pointer's middle button what `close` does. [`TabBar`]'s methods
/// give it a menu, a button for a new tab and tabs moved by dragging.
#[track_caller]
pub fn tab_bar<M: Clone + 'static>(
    titles: impl IntoIterator<Item = impl Into<String>>,
    shown: usize,
    show: impl Fn(usize) -> M,
    close: impl Fn(usize) -> M,
) -> TabBar<M> {
    tab_bar_items(titles.into_iter().map(TabItem::new), shown, show, close)
}

/// Documents open side by side as rich [`TabItem`]s along the top.
#[track_caller]
pub fn tab_bar_items<M: Clone + 'static>(
    items: impl IntoIterator<Item = TabItem<M>>,
    shown: usize,
    show: impl Fn(usize) -> M,
    close: impl Fn(usize) -> M,
) -> TabBar<M> {
    TabBar {
        bar: crate::row(Vec::<View<M>>::new())
            .align(Align::Fill, Align::Start)
            .into(),
        tabs: items
            .into_iter()
            .enumerate()
            .map(|(at, item)| (item, show(at), close(at)))
            .collect(),
        shown,
        menu: None,
        new_tab: None,
        new_tab_menu: None,
        wheel: None,
        focusable: true,
        moving: None,
        dragged: None,
        detach: None,
    }
}

/// A [`tab_bar`], made into a view as it is shown.
#[must_use]
pub struct TabBar<M> {
    bar: View<M>,
    tabs: Vec<(TabItem<M>, M, M)>,
    shown: usize,
    menu: Option<MenuAt<M>>,
    new_tab: Option<M>,
    new_tab_menu: Option<Rc<dyn Fn(f32, f32) -> M>>,
    wheel: Option<Rc<dyn Fn(f32, f32) -> M>>,
    focusable: bool,
    moving: Option<Moving<M>>,
    dragged: Option<usize>,
    detach: Option<Rc<dyn Fn(usize) -> M>>,
}

struct Moving<M> {
    dragged: Rc<dyn Fn(usize, DragPhase) -> M>,
    over: Rc<dyn Fn(usize) -> M>,
}

const TAB: &str = "meridian-toolkit-tab";

impl<M: Clone + 'static> TabBar<M> {
    /// Has a secondary press on a tab tell what `menu` makes of its index
    /// and the place pressed, for the menu to open there.
    pub fn on_context_menu(mut self, menu: impl Fn(usize, f32, f32) -> M + 'static) -> Self {
        self.menu = Some(Rc::new(menu));
        self
    }

    /// Shows a button for a new tab on a capsule of its own at the bar's
    /// end, telling `new_tab`.
    pub fn on_new_tab(mut self, new_tab: M) -> Self {
        self.new_tab = Some(new_tab);
        self
    }

    /// Attaches a secondary-click menu handler to the new-tab button.
    pub fn on_new_tab_menu(mut self, menu: impl Fn(f32, f32) -> M + 'static) -> Self {
        self.new_tab_menu = Some(Rc::new(menu));
        self
    }

    /// Attaches a scroll-wheel handler on the tab bar, receiving discrete wheel notches.
    pub fn on_wheel(mut self, wheel: impl Fn(f32, f32) -> M + 'static) -> Self {
        self.wheel = Some(Rc::new(wheel));
        self
    }

    /// Controls whether tabs, close buttons, and the new-tab button take
    /// keyboard focus on press or Tab navigation (default `true`).
    pub fn focusable(mut self, focusable: bool) -> Self {
        self.focusable = focusable;
        self
    }

    /// Has its tabs dragged: `dragged` tells where the drag of the tab at
    /// an index is on its way, [`DragPhase::Refused`] when it went nowhere
    /// and what it moved goes back; and `over` where among this bar's tabs
    /// a tab of any of the program's bars is carried, before the tab at an
    /// index or, at the count of tabs, after the last. The index `dragged`
    /// tells is the tab's as its drag began.
    pub fn on_move(
        mut self,
        dragged: impl Fn(usize, DragPhase) -> M + 'static,
        over: impl Fn(usize) -> M + 'static,
    ) -> Self {
        self.moving = Some(Moving {
            dragged: Rc::new(dragged),
            over: Rc::new(over),
        });
        self
    }

    /// Marks the tab at `at` as actively lifted by a drag so its slot in the
    /// bar stays recessed while neighboring tabs glide around it on
    /// [`Spring::SWIFT`].
    pub fn dragged(mut self, at: Option<usize>) -> Self {
        self.dragged = at;
        self
    }

    /// Has a movable tab carried off every window of the program tell what
    /// `detach` makes of its index, for the component to show it in a
    /// window of its own ([`WidgetInput::detaches`]).
    pub fn on_detach(mut self, detach: impl Fn(usize) -> M + 'static) -> Self {
        self.detach = Some(Rc::new(detach));
        self
    }

    fn tab(&self, at: usize, item: TabItem<M>, show: M, close: M) -> View<M> {
        let chosen = at == self.shown;
        let lifted = self.dragged == Some(at);
        let tab_key = item.key.unwrap_or_else(|| Key::of(at));
        let title = item.title;
        let closable = item.closable;
        let tab = tab_face(
            &title,
            item.leading,
            item.accent,
            closable,
            closable.then_some(close.clone()),
            chosen,
            self.focusable,
        )
        .hover_background(Paint::Foreground(0.06))
        .pressed_background(Paint::Foreground(0.12))
        .color_transition(Spring::QUICK)
        .on_press(show)
        .role(Role::Tab)
        .selected(chosen)
        .accessible_name(title.clone());
        let tab = if self.focusable {
            tab
        } else {
            tab.focusable(false)
        };
        let tab = if chosen { tab } else { tab.hover_scope() };
        let tab = if closable {
            tab.on_middle_press(close)
        } else {
            tab
        };
        let tab = match item.tooltip {
            Some(tip) => tab.tooltip(tip),
            None => tab,
        };
        let tab = match &self.menu {
            Some(menu) => {
                let menu = Rc::clone(menu);
                tab.on_secondary_press(move |x, y| menu(at, x, y))
            }
            None => tab,
        };
        // Its room on either side takes what is carried too, for none of
        // the bar to be between tabs.
        let room = Insets::new(0.0, TABS_SPACING / 2.0, 0.0, TABS_SPACING / 2.0);
        let Some(moving) = &self.moving else {
            let mut view = pill(tab, Insets::all(CAPSULE_ROOM))
                .margin(room)
                .animate(Spring::SWIFT);
            view.key = Some(tab_key);
            return view;
        };
        let dragged = Rc::clone(&moving.dragged);
        let tab = tab
            .draggable_internal(TAB, move |_| {
                pill(
                    tab_face::<M>(&title, None, item.accent, closable, None, chosen, false),
                    Insets::all(CAPSULE_ROOM),
                )
            })
            .on_drag(move |drag| dragged(at, drag.phase));
        let tab = match &self.detach {
            Some(detach) => tab.detaches(detach(at)),
            None => tab,
        };
        let capsule = if lifted {
            let size = capsule_height();
            crate::overlay![tab.opacity(0.0).margin(Insets::all(CAPSULE_ROOM))]
                .min_size(size, size)
                .radius(capsule_radius())
                .background(Paint::Foreground(0.04))
                .margin(room)
                .into()
        } else {
            pill(tab, Insets::all(CAPSULE_ROOM)).margin(room)
        };
        let over = Rc::clone(&moving.over);
        let mut view: View<M> = crate::overlay![capsule]
            .on_drop(move |drop| {
                let after = drop.x - drop.place.x > drop.place.width / 2.0;
                carried_tab(&drop).then(|| over(at + usize::from(after)))
            })
            .animate(Spring::SWIFT)
            .into();
        view.key = Some(tab_key);
        view
    }
}

impl<M: Clone + 'static> IntoView<M> for TabBar<M> {}

impl<M: Clone + 'static> Widget for TabBar<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            bar: change(self.bar),
            ..self
        }
    }
}

impl<M: Clone + 'static> From<TabBar<M>> for View<M> {
    fn from(mut bar: TabBar<M>) -> Self {
        let tabs = std::mem::take(&mut bar.tabs);
        let count = tabs.len();
        let tabs: Vec<View<M>> = (tabs.into_iter().enumerate())
            .map(|(at, (item, show, close))| bar.tab(at, item, show, close))
            .collect();
        let room = bar_shadow_room();
        let half = TABS_SPACING / 2.0;
        let tabs = scroll(
            Axis::Across,
            crate::overlay![crate::row(tabs).margin(Insets::new(
                0.0,
                room.right - half,
                0.0,
                room.left - half,
            ))],
        )
        .max_content_size(f32::INFINITY)
        .hide_scrollbar()
        .cross_bleed(room.top, room.bottom)
        .role(Role::TabList)
        .expand_width();
        let tabs = match &bar.wheel {
            Some(wheel) => {
                let wheel = Rc::clone(wheel);
                tabs.on_wheel(move |dx, dy| wheel(dx, dy))
            }
            None => tabs,
        };
        let tabs = match &bar.moving {
            Some(moving) => {
                let over = Rc::clone(&moving.over);
                tabs.on_drop(move |drop| carried_tab(&drop).then(|| over(count)))
            }
            None => tabs,
        };
        let add = bar.new_tab.take().map(|add| {
            let mut btn = icon_button("list-add-symbolic", tr!("new-tab"))
                .on_toolbar()
                .on_press(add);
            if !bar.focusable {
                btn = btn.focusable(false);
            }
            if let Some(menu) = bar.new_tab_menu.take() {
                btn = btn.on_secondary_press(move |x, y| menu(x, y));
            }
            capsule([btn]).margin(Insets {
                left: TABS_SPACING,
                ..Insets::default()
            })
        });
        let mut view = bar.bar;
        view.kind = View::from(crate::row![tabs, ..add]).kind;
        if let Some(wheel) = bar.wheel.take() {
            view = view.on_wheel(move |dx, dy| wheel(dx, dy));
        }
        view
    }
}

fn carried_tab(drop: &DropEvent) -> bool {
    matches!(&drop.carried, DragData::Internal(carried) if carried == TAB)
        && matches!(drop.phase, DropPhase::Over | DropPhase::Dropped(_))
}

fn tab_face<M: Clone + 'static>(
    title: &str,
    leading: Option<View<M>>,
    accent: Option<Color>,
    closable: bool,
    close: Option<M>,
    chosen: bool,
    focusable: bool,
) -> View<M> {
    let accent = accent.map(|color| {
        controls::swatch(color)
            .min_size(8.0, 8.0)
            .max_width(8.0)
            .max_height(8.0)
            .radius(4.0)
            .align(Align::Center, Align::Center)
    });
    let leading = leading.map(|view| view.align(Align::Center, Align::Center));
    let closing: Option<View<M>> = if closable {
        Some(match close {
            Some(close) => {
                let btn = crate::window_buttons::close_button_sink(crate::view::Sink::Tell(close))
                    .align(Align::End, Align::Center);
                let btn = if focusable { btn } else { btn.focusable(false) };
                if chosen { btn } else { btn.reveal_on_hover() }
            }
            None => crate::overlay![icon("window-close-symbolic", 12.0)]
                .min_size(TAB_CLOSE, TAB_CLOSE)
                .align(Align::End, Align::Center)
                .into(),
        })
    } else {
        None
    };
    let tab = crate::row![
        ..accent,
        ..leading,
        label(title.to_owned())
            .ellipsize()
            .align(Align::Start, Align::Center)
            .expand_width(),
        ..closing,
    ]
    .spacing(4.0)
    .margin(Insets {
        left: 12.0,
        right: (TAB_HEIGHT - TAB_CLOSE) / 2.0,
        ..Insets::default()
    });
    let tab = crate::overlay![tab]
        .min_size(TAB_LEAST, TAB_HEIGHT)
        .max_width(TAB_MOST)
        .radius_within(capsule_radius(), CAPSULE_ROOM);
    if chosen {
        tab.background(Paint::Foreground(0.1)).into()
    } else {
        tab.into()
    }
}

type MenuAt<M> = Rc<dyn Fn(usize, f32, f32) -> M>;

fn bar_shadow_room() -> Insets {
    let shadow = Shadows::BAR;
    let reach = shadow.blur + shadow.spread;
    let side = |toward: f32| (reach + toward).max(0.0);
    Insets::new(
        side(-shadow.y),
        side(shadow.x),
        side(shadow.y),
        side(-shadow.x),
    )
}

/// A step of a path bar: its name, shown with its icon when it has one,
/// and what a press on it tells.
#[must_use]
#[non_exhaustive]
pub struct Crumb<M> {
    pub icon: Option<String>,
    pub name: String,
    pub open: M,
}

impl<M> Crumb<M> {
    /// A path bar step labeled `name`, sending `open` when pressed.
    pub fn new(name: impl Into<String>, open: M) -> Self {
        Self {
            icon: None,
            name: name.into(),
            open,
        }
    }

    /// Shows the symbolic icon `icon` for this step when it is not the last.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }
}

/// Where a page is, as the steps leading to it on a capsule, the last
/// the page itself; short of room its middle steps fold into a menu, and
/// shorter still it scrolls across to its end.
#[doc(alias = "breadcrumbs")]
#[track_caller]
pub fn path_bar<M: Clone + 'static>(crumbs: impl IntoIterator<Item = Crumb<M>>) -> View<M> {
    steps(crumbs.into_iter().collect(), None, None)
}

/// A [`path_bar`] whose steps have a menu: a secondary press on one tells
/// what `menu` makes of its index and the place pressed, for the menu to
/// open there.
#[track_caller]
pub fn path_bar_with_menu<M: Clone + 'static>(
    crumbs: impl IntoIterator<Item = Crumb<M>>,
    menu: impl Fn(usize, f32, f32) -> M + 'static,
) -> View<M> {
    let menu: MenuAt<M> = Rc::new(menu);
    steps(crumbs.into_iter().collect(), Some(&menu), None)
}

type StepWith<M> = Rc<dyn Fn(usize, View<M>) -> View<M>>;

/// A [`path_bar_with_menu`] whose steps are each passed through `step`
/// with their index once made, for what they do besides opening: take
/// files dropped on them, or open under a drag resting on them.
#[track_caller]
pub fn path_bar_with<M: Clone + 'static>(
    crumbs: impl IntoIterator<Item = Crumb<M>>,
    menu: impl Fn(usize, f32, f32) -> M + 'static,
    step: impl Fn(usize, View<M>) -> View<M> + 'static,
) -> View<M> {
    let menu: MenuAt<M> = Rc::new(menu);
    let step: StepWith<M> = Rc::new(step);
    steps(crumbs.into_iter().collect(), Some(&menu), Some(&step))
}

const KEPT_AT_END: usize = 2;
const STEP_CUT: usize = 7;
const LAST_STEP_CUT: usize = 28;

fn cut_name(name: &str, most: usize) -> Option<String> {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() * 2 <= most * 3 {
        return None;
    }
    let before = most / 2;
    let after = most - 1 - before;
    let start: String = chars[..before].iter().collect();
    let end: String = chars[chars.len() - after..].iter().collect();
    Some(format!("{start}…{end}"))
}

#[track_caller]
fn steps<M: Clone + 'static>(
    crumbs: Vec<Crumb<M>>,
    menu: Option<&MenuAt<M>>,
    with: Option<&StepWith<M>>,
) -> View<M> {
    let crumbs: Rc<[Crumb<M>]> = crumbs.into();
    let last = crumbs.len().saturating_sub(1);
    let arrow = || -> View<M> {
        icon("go-next-symbolic", CRUMB_ARROW)
            .opacity(meridian_style::DIM)
            .align(Align::Center, Align::Center)
            .into()
    };
    let cut_to = |at: usize| if at == last { LAST_STEP_CUT } else { STEP_CUT };
    let step = |at: usize, cut: bool| -> View<M> {
        let crumb = &crumbs[at];
        let step = match &crumb.icon {
            Some(name) if at < last => icon_button(name, crumb.name.clone()),
            _ => match cut.then(|| cut_name(&crumb.name, cut_to(at))).flatten() {
                Some(shorter) => button(shorter).accessible_name(crumb.name.clone()),
                None => button(crumb.name.clone()),
            },
        }
        .small()
        .radius_within(capsule_radius(), CAPSULE_ROOM);
        let step = if at == last { step } else { step.flat() };
        let step = step.on_press(crumb.open.clone()).key(at);
        let step: View<M> = match menu {
            Some(menu) => {
                let menu = Rc::clone(menu);
                step.on_secondary_press(move |x, y| menu(at, x, y)).into()
            }
            None => step.into(),
        };
        match with {
            Some(with) => with(at, step),
            None => step,
        }
    };
    // The middle folds into "…", a menu of the folders it holds, keeping
    // the first step and the last two.
    let fold_to = crumbs.len().saturating_sub(KEPT_AT_END);
    let folds = fold_to > 1;
    let more = || -> View<M> {
        let hidden: Vec<MenuItem<M>> = (1..fold_to)
            .map(|at| MenuItem::new(crumbs[at].name.clone(), crumbs[at].open.clone()))
            .collect();
        button("…")
            .flat()
            .small()
            .radius_within(capsule_radius(), CAPSULE_ROOM)
            .accessible_name(tr!("folded-steps"))
            .popover_on_press(crate::Side::Bottom, crate::menu([hidden]), None)
            .key("folded")
            .into()
    };
    let line = |folded: bool, cut: bool| -> View<M> {
        let shown: Vec<usize> = if folded {
            std::iter::once(0).chain(fold_to..crumbs.len()).collect()
        } else {
            (0..crumbs.len()).collect()
        };
        let mut views = Vec::new();
        for (place, &at) in shown.iter().enumerate() {
            if place > 0 {
                views.push(arrow());
            }
            views.push(step(at, cut));
            if place == 0 && folded {
                views.push(arrow());
                views.push(more());
            }
        }
        crate::row(views).spacing(2.0).into()
    };
    // Shorter still, long names are cut short, and then the last step
    // stands alone, its name ending in an ellipsis.
    let long = (0..crumbs.len()).any(|at| cut_name(&crumbs[at].name, cut_to(at)).is_some());
    let shown = crate::view::first_fitting(
        std::iter::once(line(false, false))
            .chain(folds.then(|| line(true, false)))
            .chain(long.then(|| line(folds, true)))
            .chain((last > 0).then(|| step(last, true))),
    );
    pill(shown, Insets::all(CAPSULE_ROOM)).accessible_name(tr!("location"))
}

#[cfg(test)]
pub(crate) fn tab_and_activate<M: Clone>(root: &mut crate::tree::Node<M>, steps: usize) -> Vec<M> {
    let mut focus = crate::focus::Focus::default();
    let mut typesetter = meridian_text::Typesetter::default();
    let mut told = Vec::new();
    focus.keyboard(true);
    for _ in 0..steps {
        for keysym in [crate::view::Keysym::Tab, crate::view::Keysym::Return] {
            focus.key(
                root,
                &crate::view::Keystroke {
                    keysym,
                    plain: keysym,
                    text: String::new(),
                    modifiers: crate::view::Modifiers::default(),
                    pressed: true,
                    repeat: false,
                    keycode: 0,
                    latin_keysym: None,
                },
                &mut typesetter,
                &mut told,
            );
        }
    }
    told
}

#[cfg(test)]
mod tests {
    use meridian_style::{Choices, Style};
    use meridian_text::Typesetter;

    use super::{CAPSULE, Crumb, capsule, path_bar, path_bar_with};
    use crate::surface::{Component, LayerOptions, Surface, layer};
    use crate::testing::Driver;
    use crate::tree::Node;
    use crate::view::{Axis, View, WidgetInput, empty};
    use crate::{Context, DropPhase};

    #[derive(Default)]
    struct Dropping {
        dropped: Vec<usize>,
    }

    impl Component for Dropping {
        type Message = Option<usize>;

        fn update(&mut self, dropped: Option<usize>) {
            self.dropped.extend(dropped);
        }

        fn view(&self, _: &Context) -> Vec<Surface<Option<usize>>> {
            let crumbs: Vec<Crumb<Option<usize>>> = ["Home", "Documents", "Notes"]
                .into_iter()
                .map(|name| Crumb {
                    icon: None,
                    name: name.to_owned(),
                    open: None,
                })
                .collect();
            let bar = path_bar_with(
                crumbs,
                |_, _, _| None,
                |at, step| {
                    step.on_drop(move |dropping| match dropping.phase {
                        DropPhase::Over => Some(None),
                        DropPhase::Dropped(_) => Some(Some(at)),
                        DropPhase::Left => None,
                    })
                },
            );
            vec![layer("path", LayerOptions::default(), bar)]
        }
    }

    #[test]
    fn files_dropped_on_a_step_are_told_with_its_index() {
        let mut driver = Driver::new(|_| Dropping::default());
        driver.drop_files("Documents", &["file:///tmp/a"]);
        driver.drop_files("Notes", &["file:///tmp/a"]);
        assert_eq!(driver.with(|dropping| dropping.dropped.clone()), [1, 2]);
    }

    #[test]
    fn bars_over_a_page_are_glass_casting_the_bars_shadow() {
        let style = Style::new(Choices {
            glass: true,
            shadows: true,
            ..Choices::default()
        });
        let crumb = Crumb {
            icon: None,
            name: "Home".to_owned(),
            open: (),
        };
        let bars: [View<()>; 2] = [capsule([empty::<()>()]), path_bar(vec![crumb])];
        for bar in bars {
            let look = bar.styled_in(&style).look;
            assert!(look.glass.is_some());
            assert_eq!(
                look.box_shadow,
                Some(crate::controls::cast(style.shadows.bar))
            );
        }
    }

    #[test]
    fn bars_over_a_page_without_glass_are_in_a_sidebar_s_shade() {
        let style = Style::new(Choices {
            glass: false,
            shadows: true,
            ..Choices::default()
        });
        let crumb = Crumb {
            icon: None,
            name: "Home".to_owned(),
            open: (),
        };
        let bars: [View<()>; 2] = [capsule([empty::<()>()]), path_bar(vec![crumb])];
        for bar in bars {
            let look = bar.styled_in(&style).look;
            assert_eq!(look.fill, Some(style.sidebar.background.into()));
            assert_eq!(
                look.box_shadow,
                Some(crate::controls::cast(style.shadows.bar))
            );
        }
    }

    #[test]
    fn a_path_shrinks_below_its_crumbs_down_to_a_circle() {
        let crumb = |name: &str| Crumb {
            icon: None,
            name: name.to_owned(),
            open: (),
        };
        let mut typesetter = Typesetter::default();
        let mut node = Node::new(path_bar(vec![crumb("Home"), crumb("Documents")]));
        let (least, natural) = node.measure(Axis::Across, None, &mut typesetter);
        assert!(natural > 100.0, "{natural}");
        assert!((CAPSULE..natural).contains(&least), "{least}");
    }

    #[test]
    fn a_path_without_room_folds_its_middle_keeping_its_first_step_and_last_two() {
        fn shown_keys(node: &Node<()>, keys: &mut Vec<crate::view::Key>) {
            for child in node.children.iter().filter(|child| node.shown.shows(child)) {
                keys.extend(child.key);
                shown_keys(child, keys);
            }
        }
        let folded_at = |width: f32| {
            let crumbs: Vec<_> = ["Home", "Projects", "Spiral", "Source", "Views", "Grid"]
                .into_iter()
                .map(|name| Crumb {
                    icon: None,
                    name: name.to_owned(),
                    open: (),
                })
                .collect();
            let mut node = Node::new(path_bar(crumbs));
            node.allocate(
                crate::tree::Place {
                    x: 0.0,
                    y: 0.0,
                    width,
                    height: 40.0,
                },
                &mut Typesetter::default(),
            );
            let mut keys = Vec::new();
            shown_keys(&node, &mut keys);
            let has = |key: crate::view::Key| keys.contains(&key);
            (
                has(crate::view::Key::of("folded")),
                has(crate::view::Key::of(2_usize)),
                has(crate::view::Key::of(4_usize)),
            )
        };
        assert_eq!(folded_at(2000.0), (false, true, true), "whole with room");
        assert_eq!(folded_at(330.0), (true, false, true), "Spiral folded away");
    }

    #[test]
    fn a_path_shorter_of_room_still_cuts_its_long_names_in_their_middle() {
        const LAST: &str = "Its last folder, whose name runs on at great length";
        fn shown_texts(node: &Node<()>, texts: &mut Vec<String>) {
            if let crate::tree::Shown::Label(text) = &node.shown {
                texts.push(text.label.text.clone());
            }
            for child in node.children.iter().filter(|child| node.shown.shows(child)) {
                shown_texts(child, texts);
            }
        }
        let shown_at = |width: f32| {
            let crumbs: Vec<_> = ["Home", "A folder whose name goes on", LAST]
                .into_iter()
                .map(|name| Crumb {
                    icon: None,
                    name: name.to_owned(),
                    open: (),
                })
                .collect();
            let mut node = Node::new(path_bar(crumbs));
            node.allocate(
                crate::tree::Place {
                    x: 0.0,
                    y: 0.0,
                    width,
                    height: 40.0,
                },
                &mut Typesetter::default(),
            );
            let mut texts = Vec::new();
            shown_texts(&node, &mut texts);
            texts
        };
        assert_eq!(
            shown_at(2000.0),
            ["Home", "A folder whose name goes on", LAST]
        );
        assert_eq!(
            shown_at(420.0),
            ["Home", "A f… on", "Its last folde… great length"]
        );
        assert_eq!(shown_at(200.0), ["Its last folde… great length"]);
    }

    #[test]
    fn tab_bar_items_supports_leading_accent_tooltip_non_closable_and_hooks() {
        use super::{TabItem, tab_bar_items};
        use crate::{Widget, WidgetLayout};

        let items = [
            TabItem::new("Pinned")
                .closable(false)
                .accent([0.2, 0.6, 0.9, 1.0])
                .tooltip("Pinned tab")
                .leading(crate::view::empty().min_size(10.0, 10.0).key("spin")),
            TabItem::new("Scratch"),
        ];
        let bar: View<i32> = tab_bar_items(
            items,
            0,
            |i| i32::try_from(i).unwrap_or(0),
            |i| 10 + i32::try_from(i).unwrap_or(0),
        )
        .on_new_tab(99)
        .on_new_tab_menu(|_, _| 100)
        .on_wheel(|dx, dy| (dx + dy) as i32)
        .into();
        let node = Node::new(bar);
        assert!(node.handlers.get().is_some_and(|h| h.wheel.is_some()));
    }

    #[test]
    fn tab_bar_measures_natural_width_fires_wheel_over_tabs_and_respects_focusable_false() {
        use super::{TabItem, tab_bar_items};
        use crate::{draw::drawn, input::Fingers, seat::Input, view::Axis};

        fn any_focusable<M>(node: &Node<M>) -> bool {
            node.focusable() || node.children.iter().any(any_focusable)
        }

        let make_bar = || -> View<i32> {
            tab_bar_items(
                [TabItem::new("One"), TabItem::new("Two")],
                0,
                |i| i32::try_from(i).unwrap_or(0),
                |i| 10 + i32::try_from(i).unwrap_or(0),
            )
            .on_new_tab(99)
            .on_wheel(|_, dy| if dy > 0.0 { 1 } else { -1 })
            .focusable(false)
            .into()
        };

        let mut measured = Node::new(make_bar());
        let mut typesetter = Typesetter::default();
        let (_, natural_w) = measured.measure(Axis::Across, None, &mut typesetter);
        assert!(
            natural_w > 200.0,
            "TabBar must measure wide enough for its tabs in Page::middle, got {natural_w}"
        );

        let mut node = drawn(make_bar(), 600.0, 60.0);
        let mut fingers = Fingers::default();
        let mut told = Vec::new();
        let mut lifts = Vec::new();
        let now = std::time::Instant::now();
        fingers.take(
            &mut node,
            &Input::Moved {
                by: crate::Finger::Pointer,
                x: 60.0,
                y: 25.0,
            },
            now,
            now,
            &mut told,
            &mut lifts,
        );
        fingers.take(
            &mut node,
            &Input::Scroll {
                dx: 0.0,
                dy: 1.0,
                notches: true,
                keys: crate::Modifiers::default(),
                source: crate::ScrollSource::Wheel,
            },
            now,
            now,
            &mut told,
            &mut lifts,
        );
        assert_eq!(told, [1], "wheel over tabs should reach TabBar::on_wheel");

        assert!(
            !any_focusable(&node),
            "TabBar::focusable(false) must exclude tabs, close buttons, and new-tab button"
        );
    }

    fn find_y<M>(
        node: &Node<M>,
        parent_y: f32,
        matches: &impl Fn(&crate::access::Access<M>) -> bool,
    ) -> Option<(f32, f32)> {
        let y = parent_y + node.place.y;
        if node
            .handlers
            .get()
            .and_then(|h| h.access.as_deref())
            .is_some_and(matches)
        {
            return Some((y, node.place.height));
        }
        node.children
            .iter()
            .find_map(|child| find_y(child, y, matches))
    }

    #[test]
    fn tab_bar_hides_scrollbar_and_aligns_symmetrically_with_toolbar_capsules() {
        use super::{CAPSULE, TabItem, tab_bar_items};
        use crate::{
            app_window::{AppWindow, Body, Page, TOOLBAR},
            draw::{drawn, find_scroll},
            view::{Align, Axis, WidgetLayout, empty},
        };

        // Overflowing TabBar suppresses the scrollbar thumb while keeping scroll range.
        let overflowing: View<usize> = tab_bar_items(
            (0..6).map(|i| TabItem::new(format!("Document {i}"))),
            0,
            |i| i,
            |i| 100 + i,
        )
        .on_new_tab(99)
        .into();
        let node = drawn(overflowing, 260.0, 60.0);
        let scrolled = find_scroll(&node).expect("tab list scroll");
        assert!(scrolled.most > 0.0, "tabs should overflow at 260 px");
        assert!(
            !scrolled.has_bar(),
            "TabBar must hide horizontal scrollbar even when overflowing"
        );
        assert!(
            (node.place.height - CAPSULE).abs() < 0.01,
            "TabBar height must equal CAPSULE ({CAPSULE}), got {}",
            node.place.height
        );

        // Fractional middle width inside centered_row must not cause spurious overflow.
        let fractional: View<()> = crate::centered_row(
            empty().min_size(60.0, CAPSULE),
            crate::scroll(
                Axis::Across,
                empty()
                    .min_size(120.4, CAPSULE)
                    .align(Align::Start, Align::Center),
            )
            .max_content_size(f32::INFINITY),
            empty().min_size(60.0, CAPSULE),
        );
        let centered_node = drawn(fractional, 500.0, CAPSULE);
        let centered_scroll = find_scroll(&centered_node).expect("centered scroll");
        assert!(
            centered_scroll.most.abs() < f32::EPSILON,
            "fractional natural width must not leave spurious scroll overflow, got {}",
            centered_scroll.most
        );

        // Inside Page::middle, TabBar aligns vertically with Window Menu and never bleeds past TOOLBAR.
        let _loop = meridian_loop::Loop::new().expect("loop");
        let noop: std::rc::Rc<dyn Fn(crate::app_window::AppWindowMessage)> =
            std::rc::Rc::new(|_| {});
        let window = AppWindow::on_run(None, crate::About::default(), &noop);
        let bar = tab_bar_items([TabItem::new("First")], 0, |_| 1_u8, |_| 2_u8).on_new_tab(3);
        let body = Body::page(Page::new(empty::<u8>().expand()).middle(bar));
        let surface = window.managed_window(
            "main",
            crate::surface::WindowOptions::default(),
            body,
            noop,
            std::rc::Rc::new(|| {}),
            1.0,
        );
        let root = drawn(surface.into_root(), 700.0, 400.0);
        let (tab_y, tab_h) =
            find_y(&root, 0.0, &|a| a.role == Some(crate::access::Role::Tab)).expect("tab");
        let (menu_y, menu_h) =
            find_y(&root, 0.0, &|a| a.name.as_deref() == Some("Window Menu")).expect("window menu");
        assert!(
            (tab_y - menu_y).abs() < 0.01 && (tab_h - menu_h).abs() < 0.01,
            "tab ({tab_y}, {tab_h}) must align with Window Menu ({menu_y}, {menu_h})"
        );
        let (list_y, list_h) = find_y(&root, 0.0, &|a| {
            a.role == Some(crate::access::Role::TabList)
        })
        .expect("tab list");
        assert!(
            list_y + list_h <= TOOLBAR + 0.01,
            "tab list ({list_y}..{}) must stay within TOOLBAR ({TOOLBAR})",
            list_y + list_h
        );
    }

    fn find_tabs<'a, M>(
        node: &'a Node<M>,
        parent: crate::input::Frame,
        out: &mut Vec<(crate::input::Frame, &'a Node<M>)>,
    ) {
        let frame = parent.of(node);
        if node
            .handlers
            .get()
            .and_then(|h| h.access.as_deref())
            .is_some_and(|a| a.role == Some(crate::access::Role::Tab))
        {
            out.push((frame, node));
            return;
        }
        for (idx, child) in node.children.iter().enumerate() {
            find_tabs(child, frame.within_child(node, idx), out);
        }
    }

    fn find_close<M>(
        node: &Node<M>,
        parent: crate::input::Frame,
    ) -> Option<(crate::input::Frame, &Node<M>)> {
        let frame = parent.of(node);
        if node
            .handlers
            .get()
            .and_then(|h| h.access.as_deref())
            .and_then(|a| a.name.as_deref())
            == Some("Close")
        {
            return Some((frame, node));
        }
        node.children
            .iter()
            .enumerate()
            .find_map(|(idx, child)| find_close(child, frame.within_child(node, idx)))
    }

    fn sent_opacity<M>(node: &Node<M>) -> f32 {
        match node.sent.group.as_ref() {
            Some((_, meridian_canvas::NodeData::Group(group))) => group.opacity,
            _ => panic!("missing sent group"),
        }
    }

    fn send_tap(
        fingers: &mut crate::input::Fingers,
        root: &mut Node<usize>,
        by: crate::view::Finger,
        (x, y): (f32, f32),
        now: std::time::Instant,
    ) -> Vec<usize> {
        let (mut told, mut lifts) = (Vec::new(), Vec::new());
        fingers.take(
            root,
            &crate::seat::Input::Down {
                by,
                x,
                y,
                keys: crate::Modifiers::default(),
            },
            now,
            now,
            &mut told,
            &mut lifts,
        );
        fingers.take(
            root,
            &crate::seat::Input::Up { by },
            now,
            now,
            &mut told,
            &mut lifts,
        );
        told
    }

    fn send_move(
        fingers: &mut crate::input::Fingers,
        root: &mut Node<usize>,
        (x, y): (f32, f32),
        now: std::time::Instant,
    ) {
        let (mut told, mut lifts) = (Vec::new(), Vec::new());
        fingers.take(
            root,
            &crate::seat::Input::Moved {
                by: crate::view::Finger::Pointer,
                x,
                y,
            },
            now,
            now,
            &mut told,
            &mut lifts,
        );
        fingers.mark(root);
    }

    #[test]
    fn inactive_tab_close_button_is_hidden_until_hovered_and_ignores_unhovered_presses() {
        use super::{TabItem, tab_bar_items};
        use crate::{
            draw::drawn,
            input::{Fingers, Frame},
            view::Finger,
        };
        use meridian_canvas::Channel;

        let bar: View<usize> = tab_bar_items(
            [TabItem::new("Active"), TabItem::new("Inactive")],
            0,
            |i| i,
            |i| 10 + i,
        )
        .into();
        let mut root = drawn(bar, 500.0, 50.0);

        let mut tabs = Vec::new();
        find_tabs(&root, Frame::SURFACE, &mut tabs);
        assert_eq!(tabs.len(), 2);
        let (_, active_close) = find_close(tabs[0].1, tabs[0].0).expect("active close");
        let (inactive_close_frame, inactive_close) =
            find_close(tabs[1].1, tabs[1].0).expect("inactive close");
        assert!((sent_opacity(active_close) - 1.0).abs() < f32::EPSILON);
        assert!(sent_opacity(inactive_close).abs() < f32::EPSILON);
        let close_pt = (
            inactive_close_frame.x + inactive_close.place.width / 2.0,
            inactive_close_frame.y + inactive_close.place.height / 2.0,
        );
        let label_pt = (
            tabs[1].0.x + 12.0,
            tabs[1].0.y + tabs[1].1.place.height / 2.0,
        );

        let mut fingers = Fingers::default();
        let now = std::time::Instant::now();
        assert_eq!(
            send_tap(&mut fingers, &mut root, Finger::Touch(1), close_pt, now),
            [1],
            "unhovered tap over inactive close button must activate tab instead of closing"
        );

        // Moving pointer onto the inactive tab's label reveals its close button.
        send_move(&mut fingers, &mut root, label_pt, now);
        let mut typesetter = Typesetter::default();
        let mut ids = crate::draw::Ids::default();
        let mut edits = Vec::new();
        crate::draw::drawn_with(&mut root, &mut typesetter, &mut ids, &mut edits);
        let mut tabs = Vec::new();
        find_tabs(&root, Frame::SURFACE, &mut tabs);
        let (_, hovered_close) = find_close(tabs[1].1, tabs[1].0).expect("hovered close");
        assert!((sent_opacity(hovered_close) - 1.0).abs() < f32::EPSILON);
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                meridian_canvas::Edit::Animate(a)
                    if a.channel == Channel::Opacity && (a.target[0] - 1.0).abs() < f32::EPSILON
            )),
            "revealing close button should fade smoothly"
        );

        send_move(&mut fingers, &mut root, close_pt, now);
        assert_eq!(
            send_tap(&mut fingers, &mut root, Finger::Pointer, close_pt, now),
            [11],
            "clicking revealed close button on hovered inactive tab must close it"
        );
    }

    #[test]
    fn view_switcher_keeps_concentric_outer_corners_across_corner_sizes() {
        use crate::view::{Align, WidgetLayout};
        use meridian_style::{CONTINUOUS, Choices, Style};

        let radii = |corner_scale, simple_corners| {
            let style = Style::new(Choices {
                corner_scale,
                simple_corners,
                ..Choices::default()
            });
            let view = super::view_switcher(["One", "Two"], 0, |i| i)
                .align(Align::Center, Align::Center)
                .styled_in(&style);
            let node = crate::draw::drawn(view, 300.0, 60.0);
            node.look.drawn_radii(node.place.width, node.place.height)[0]
        };

        let outer_half = crate::button::REGULAR / 2.0 + super::CAPSULE_ROOM;
        assert!(radii(0.0, false).abs() < 1e-6);
        assert!(
            (radii(0.5, false)
                - (crate::button::REGULAR_RADIUS * 0.5 + super::CAPSULE_ROOM / CONTINUOUS))
                .abs()
                < 1e-4
        );
        assert!(
            (radii(1.0, false)
                - (crate::button::REGULAR_RADIUS + super::CAPSULE_ROOM / CONTINUOUS))
                .abs()
                < 1e-4
        );
        assert!(
            (radii(1.0, true) - (crate::button::REGULAR_RADIUS + super::CAPSULE_ROOM)).abs() < 1e-4
        );
        assert!((radii(2.0, false) - outer_half / CONTINUOUS).abs() < 1e-4);
        assert!((radii(2.0, true) - outer_half).abs() < 1e-4);
    }

    #[test]
    fn action_pill_insets_outer_actions_evenly_for_concentric_corners() {
        use meridian_style::{CONTINUOUS, Choices, Style};

        fn collect<'a, M>(
            node: &'a crate::tree::Node<M>,
            ox: f32,
            oy: f32,
            out: &mut Vec<(f32, f32, &'a crate::tree::Node<M>)>,
        ) {
            if node.handlers.pressable() {
                out.push((ox, oy, node));
            }
            for child in &node.children {
                collect(child, ox + child.place.x, oy + child.place.y, out);
            }
        }

        let style = Style::new(Choices {
            corner_scale: 1.0,
            simple_corners: false,
            ..Choices::default()
        });
        let pill = super::action_pill([
            super::PillAction::new("document-send-symbolic", "Share", Some(0)),
            super::PillAction::new("user-trash-symbolic", "Delete", Some(1)),
        ])
        .styled_in(&style);
        let root = crate::draw::drawn(pill, 460.0, 200.0);

        let mut actions = Vec::new();
        collect(&root, 0.0, 0.0, &mut actions);
        assert_eq!(actions.len(), 2);

        let (first_x, first_y, first_node) = actions[0];
        let (last_x, last_y, last_node) = actions[1];
        let left = first_x;
        let top = first_y;
        let right = root.place.width - (last_x + last_node.place.width);
        let bottom = root.place.height - (last_y + last_node.place.height);
        assert!((left - top).abs() < 0.01, "left={left} top={top}");
        assert!(
            (right - bottom).abs() < 0.01,
            "right={right} bottom={bottom}"
        );
        assert!((top - super::CAPSULE_ROOM).abs() < 0.01);

        let outer_r = root.look.drawn_radii(root.place.width, root.place.height)[0];
        let inner_r = first_node
            .look
            .drawn_radii(first_node.place.width, first_node.place.height)[0];
        assert!(
            ((outer_r - inner_r) - top / CONTINUOUS).abs() < 1e-4,
            "outer_r={outer_r} inner_r={inner_r} gap={top}"
        );
    }

    #[test]
    fn navigation_back_button_and_capsule_buttons_follow_corner_presets() {
        use crate::{
            button::icon_button,
            view::{Align, WidgetInput, WidgetLayout, label},
        };
        use meridian_style::{CONTINUOUS, Choices, Style};

        fn find_pressable<M>(node: &crate::tree::Node<M>, ox: f32, oy: f32) -> Option<(f32, f32)> {
            if node.handlers.pressable() {
                return Some((ox, oy));
            }
            node.children
                .iter()
                .find_map(|c| find_pressable(c, ox + c.place.x, oy + c.place.y))
        }

        for (scale, expected_inset) in [(0.0, 3.0), (0.5, 3.0), (1.0, 5.0), (1.5, 8.0), (2.0, 10.0)]
        {
            let style = Style::new(Choices {
                corner_scale: scale,
                ..Choices::default()
            });
            let nav =
                super::navigation([label("One"), label("Two")], |left| left).styled_in(&style);
            let root = crate::draw::drawn(nav, 400.0, 300.0);
            let (bx, by) = find_pressable(&root, 0.0, 0.0).expect("back button");
            // Second page sits at x = 400 in the carousel, scrolled to offset 400 -> screen x = bx.
            assert!(
                (bx - expected_inset).abs() < 0.5 && (by - expected_inset).abs() < 0.5,
                "scale={scale}: back button at ({bx}, {by}), expected ({expected_inset}, {expected_inset})"
            );
        }

        for simple in [false, true] {
            let divisor = if simple { 1.0 } else { CONTINUOUS };
            for scale in [0.5, 1.0, 1.5, 2.0] {
                let style = Style::new(Choices {
                    corner_scale: scale,
                    simple_corners: simple,
                    ..Choices::default()
                });
                let pill_view = super::capsule([icon_button("go-previous-symbolic", "Back")
                    .on_toolbar()
                    .on_press(())])
                .align(Align::Start, Align::Start)
                .styled_in(&style);
                let pill_node = crate::draw::drawn(pill_view, 200.0, 60.0);
                let btn = &pill_node.children[0].children[0];
                let outer_r = pill_node
                    .look
                    .drawn_radii(pill_node.place.width, pill_node.place.height)[0];
                let inner_r = btn.look.drawn_radii(btn.place.width, btn.place.height)[0];
                assert!(
                    ((outer_r - inner_r) - super::CAPSULE_ROOM / divisor).abs() < 1e-4,
                    "scale={scale} simple={simple}: outer={outer_r} inner={inner_r}"
                );

                let bar_view = super::path_bar(vec![
                    Crumb {
                        icon: None,
                        name: "Home".to_owned(),
                        open: (),
                    },
                    Crumb {
                        icon: None,
                        name: "Docs".to_owned(),
                        open: (),
                    },
                ])
                .align(Align::Start, Align::Start)
                .styled_in(&style);
                let bar_node = crate::draw::drawn(bar_view, 300.0, 60.0);
                let bar_outer = bar_node
                    .look
                    .drawn_radii(bar_node.place.width, bar_node.place.height)[0];
                let step = &bar_node.children[0].children[0].children[0];
                let step_inner = step.look.drawn_radii(step.place.width, step.place.height)[0];
                assert!(
                    ((bar_outer - step_inner) - super::CAPSULE_ROOM / divisor).abs() < 1e-4,
                    "path_bar scale={scale} simple={simple}: outer={bar_outer} inner={step_inner}"
                );
            }
        }
    }

    #[test]
    fn touch_density_keeps_path_bar_and_tab_bar_radii_concentric_with_touch_pill() {
        use crate::{WidgetLayout, view::Align};

        let style = Style::new(Choices::default());
        let divisor = meridian_style::CONTINUOUS;
        crate::density::with_touch(true, || {
            let bar_view = super::path_bar(vec![
                Crumb {
                    icon: None,
                    name: "Home".to_owned(),
                    open: (),
                },
                Crumb {
                    icon: None,
                    name: "Docs".to_owned(),
                    open: (),
                },
            ])
            .align(Align::Start, Align::Start)
            .styled_in(&style);
            let bar_node = crate::draw::drawn(bar_view, 300.0, 60.0);
            let bar_outer = bar_node
                .look
                .drawn_radii(bar_node.place.width, bar_node.place.height)[0];
            let step = &bar_node.children[0].children[0].children[0];
            let step_inner = step.look.drawn_radii(step.place.width, step.place.height)[0];
            assert!(
                ((bar_outer - step_inner) - super::CAPSULE_ROOM / divisor).abs() < 1e-4,
                "touch path_bar: outer={bar_outer} inner={step_inner}"
            );

            let tab_view = crate::View::from(
                super::tab_bar(["One"], 0, |_| (), |_| ()).align(Align::Start, Align::Start),
            )
            .styled_in(&style);
            let tab_node = crate::draw::drawn(tab_view, 300.0, 60.0);
            let tab_pill = &tab_node.children[0].children[0].children[0].children[0];
            let tab_outer = tab_pill
                .look
                .drawn_radii(tab_pill.place.width, tab_pill.place.height)[0];
            let tab_face = &tab_pill.children[0];
            let tab_inner = tab_face
                .look
                .drawn_radii(tab_face.place.width, tab_face.place.height)[0];
            assert!(
                ((tab_outer - tab_inner) - super::CAPSULE_ROOM / divisor).abs() < 1e-4,
                "touch tab_bar: outer={tab_outer} inner={tab_inner}"
            );
        });
    }

    #[test]
    fn keyed_tabs_spring_shuffle_and_recess_dragged_slot_preserving_width() {
        use super::{TabItem, tab_bar_items};
        use crate::draw::{Ids, drawn_with};
        use crate::tree::{Node, Place};
        use meridian_canvas::{Channel, Curve, Edit};
        use meridian_motion::Spring;
        use meridian_text::Typesetter;

        fn tab_row(node: &Node<usize>) -> &[Node<usize>] {
            &node.children[0].children[0].children[0].children
        }

        let make = |order: &[(&str, u64)], dragged: Option<usize>| -> crate::View<usize> {
            let items = order.iter().map(|&(title, id)| TabItem::new(title).key(id));
            tab_bar_items(items, 0, |i| i, |i| 100 + i)
                .on_move(|i, _| 200 + i, |i| 300 + i)
                .dragged(dragged)
                .into()
        };

        let area = Place {
            x: 0.0,
            y: 0.0,
            width: 600.0,
            height: 50.0,
        };
        let mut typesetter = Typesetter::default();
        let mut ids = Ids::default();
        let mut root = Node::new(make(&[("Alpha", 10), ("Beta", 20), ("Gamma", 30)], None));
        let mut edits = Vec::new();
        root.allocate(area, &mut typesetter);
        drawn_with(&mut root, &mut typesetter, &mut ids, &mut edits);

        let initial_groups: Vec<_> = tab_row(&root)
            .iter()
            .map(|n| {
                (
                    n.key,
                    n.sent.group.as_ref().map(|(id, _)| *id),
                    n.place.width,
                )
            })
            .collect();
        assert_eq!(initial_groups.len(), 3);

        // Reorder Alpha after Beta while Alpha is actively dragged (slot index 1).
        let mut gone = Vec::new();
        root.update(
            make(&[("Beta", 20), ("Alpha", 10), ("Gamma", 30)], Some(1)),
            &mut gone,
        );
        edits.clear();
        root.allocate(area, &mut typesetter);
        drawn_with(&mut root, &mut typesetter, &mut ids, &mut edits);

        let moved_row = tab_row(&root);
        // Beta kept its exact canvas group id and moved to index 0; Alpha kept its group id and width at index 1.
        assert_eq!(
            moved_row[0].sent.group.as_ref().map(|(id, _)| *id),
            initial_groups[1].1,
            "Beta must keep its node and canvas group across reorder"
        );
        assert_eq!(
            moved_row[1].sent.group.as_ref().map(|(id, _)| *id),
            initial_groups[0].1,
            "Alpha must keep its node and canvas group across reorder"
        );
        assert!(
            (moved_row[1].place.width - initial_groups[1].2).abs() < 1e-3,
            "recessed dragged tab slot must preserve exact slot width: got {}, expected {}",
            moved_row[1].place.width,
            initial_groups[1].2
        );

        let beta_group = initial_groups[1].1.expect("beta group");
        let alpha_group = initial_groups[0].1.expect("alpha group");
        let swift = Spring::SWIFT.response as f32;
        for (name, group) in [("Beta", beta_group), ("Alpha", alpha_group)] {
            assert!(
                edits.iter().any(|edit| matches!(
                    edit,
                    Edit::Animate(anim)
                        if anim.node == group
                            && anim.channel == Channel::Translation
                            && matches!(anim.curve, Curve::Spring { response } if (response - swift).abs() < 1e-4)
                )),
                "{name} must glide on Spring::SWIFT Translation after keyed reorder"
            );
        }

        // The dragged slot recesses its capsule with a transparent face.
        let slot_capsule = &moved_row[1].children[0];
        let slot_face = &slot_capsule.children[0];
        assert!(
            slot_face.look.opacity.abs() < f32::EPSILON,
            "dragged tab face should be hidden inside recessed slot"
        );
    }

    #[test]
    fn navigation_hides_offscreen_lower_pages_from_focus_and_access() {
        use crate::{
            access::{self, Role},
            button,
        };

        let nav = super::navigation(
            [
                button("Lower Action").on_press(1),
                button("Top Action").on_press(2),
            ],
            |left| left + 100,
        );
        let mut root = crate::draw::drawn(nav, 400.0, 300.0);
        let update = access::tree(&root, (Role::Window, ""), None, &[]);
        let labels: Vec<&str> = update.nodes.iter().filter_map(|(_, n)| n.label()).collect();
        assert!(labels.contains(&"Top Action"));
        assert!(
            !labels.contains(&"Lower Action"),
            "off-screen lower navigation page must be hidden from AccessKit: {labels:?}"
        );

        let told = super::tab_and_activate(&mut root, 6);
        assert!(told.contains(&2), "top page action must remain focusable");
        assert!(
            !told.contains(&1),
            "off-screen lower navigation page must not be Tab-focusable: {told:?}"
        );
    }

    #[test]
    fn empty_state_pads_horizontally_and_wraps_long_title_at_360px() {
        fn find_label<M>(
            node: &crate::tree::Node<M>,
            left: f32,
            target: &str,
        ) -> Option<(f32, f32, f32)> {
            let x = left + node.place.x;
            if let crate::tree::Shown::Label(text) = &node.shown
                && text.label.text == target
            {
                return Some((x, x + node.place.width, node.place.height));
            }
            node.children
                .iter()
                .find_map(|child| find_label(child, x, target))
        }

        let title = "No Matching Items Found in This Workspace Directory";
        let view = super::empty_state::<()>("folder-symbolic", title)
            .description("Try a shorter search term or switch to another folder.");
        let root = crate::draw::drawn(view, 360.0, 400.0);
        let (left, right, height) = find_label(&root, 0.0, title).expect("empty state title");
        assert!(
            left >= 16.0 - 0.5 && right <= 344.0 + 0.5,
            "EmptyState title must keep >= 16 px horizontal padding inside 360 px: left={left} right={right}"
        );
        assert!(
            height > 32.0,
            "long EmptyState title must wrap to multiple lines at 360 px: height={height}"
        );
    }
}
