use std::{hash::Hash, rc::Rc};

use meridian_style::Color;

use crate::{
    IntoView,
    button::Button,
    menu::MenuItem,
    navigation::{self, PillAction},
    view::{Placed, View, Widget},
};

use super::ToolbarItem;

/// A page of an app's window: what it shows, under a toolbar holding its
/// title, a back button when it was opened from another page, and its
/// actions at the end.
#[must_use]
pub struct Page<M> {
    pub(super) content: View<M>,
    pub(super) scrolled: bool,
    pub(super) under_toolbar: bool,
    pub(super) toolbar_hidden: Option<bool>,
    pub(super) title: Option<String>,
    pub(super) subtitle: Option<String>,
    pub(super) back: Option<M>,
    pub(super) leading: Vec<View<M>>,
    pub(super) up: Option<View<M>>,
    pub(super) middle: Option<View<M>>,
    pub(super) actions: Vec<View<M>>,
    pub(super) menu: Vec<MenuItem<M>>,
    pub(super) submenu: Option<Submenu<M>>,
    pub(super) pinned: Option<View<M>>,
    pub(super) sticky_overlay: Option<View<M>>,
    pub(super) placed: Option<Rc<dyn Fn(Placed) -> M>>,
    pub(super) pill: Option<View<M>>,
    pub(super) over: Vec<View<M>>,
    pub(super) background: Option<Color>,
    pub(super) key: Option<crate::view::Key>,
}

pub(super) struct Submenu<M> {
    pub(super) title: String,
    pub(super) back: M,
    pub(super) sections: Vec<Vec<MenuItem<M>>>,
}

impl<M> Page<M> {
    /// A page showing `content`, which starts [`TOOLBAR`](super::TOOLBAR) down
    /// to be clear of the toolbar while it rests at its top.
    pub fn new(content: impl IntoView<M>) -> Self {
        Self {
            content: content.into(),
            scrolled: false,
            under_toolbar: false,
            toolbar_hidden: None,
            title: None,
            subtitle: None,
            back: None,
            leading: Vec::new(),
            up: None,
            middle: None,
            actions: Vec::new(),
            menu: Vec::new(),
            submenu: None,
            pinned: None,
            sticky_overlay: None,
            placed: None,
            pill: None,
            over: Vec::new(),
            background: None,
            key: None,
        }
    }

    /// Identifies this page across updates so single-page and split-view
    /// detail switches crossfade cleanly on
    /// [`Spring::QUICK`](meridian_motion::Spring::QUICK).
    pub fn key(mut self, key: impl Hash) -> Self {
        self.key = Some(crate::view::Key::of(key));
        self
    }

    /// A page scrolling `content`, which starts clear of the toolbar while
    /// the page rests at its top. Each title keeps a place of its own the
    /// page is scrolled to.
    pub fn scrolled(content: impl IntoView<M>) -> Self {
        Self {
            scrolled: true,
            ..Self::new(content)
        }
    }

    /// Lets a non-scrolled page's content run behind the floating toolbar
    /// pills from `y = 0` (for full-bleed canvases or custom scroll views
    /// that manage their own top fade via [`crate::Scroll::scroll_insets`]).
    /// Window control buttons on this page receive an opaque floating circle
    /// backing so they stay legible over variable-luminance content.
    pub fn under_toolbar(mut self) -> Self {
        self.under_toolbar = true;
        self
    }

    /// Hides the toolbar, the window's buttons with it, or shows it: for a
    /// page whose content is seen whole while nothing is done with it, as a
    /// picture or a video in a fullscreen window is. It fades out as it is
    /// hidden and comes back at once.
    pub fn toolbar_hidden(mut self, hidden: bool) -> Self {
        self.toolbar_hidden = Some(hidden);
        self
    }

    /// Overrides the page background with a flat color (including translucent
    /// colors over a clear canvas, without compositor glass blur). Window
    /// control buttons placed over the page adapt their ink to keep contrast
    /// against this color.
    pub fn background(mut self, color: Color) -> Self {
        self.background = Some(color);
        self
    }

    /// What the page is, never the app's name: a page that is all the app
    /// shows has none. The toolbar shows it in its middle.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Secondary context shown dimmed under the page's title without changing
    /// scroll-position keying.
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// A back button telling `back`, which Escape and Alt+Left tell too.
    pub fn back(mut self, back: M) -> Self {
        self.back = Some(back);
        self
    }

    /// `item` at the toolbar's start: history buttons, segmented toggles, or
    /// compact toolbar controls.
    pub fn leading(mut self, item: impl ToolbarItem<M>) -> Self {
        self.leading.push(item.into_toolbar_item());
        self
    }

    /// `button` going up to the page's parent, on a pill of its own after
    /// the history buttons.
    pub fn up(mut self, button: Button<M>) -> Self {
        self.up = Some(button.on_toolbar().into());
        self
    }

    /// `view` in the middle of the toolbar in the title's place, as a view
    /// switcher. When a [`crate::view_switcher`] does not fit beside the
    /// toolbar's other controls, it moves onto a centered pinned row below
    /// the toolbar and reveals the page's title if one was set.
    pub fn middle(mut self, view: impl IntoView<M>) -> Self {
        self.middle = Some(view.into());
        self
    }

    /// `view` pinned under the toolbar above page content without overlapping
    /// top rows (such as a search bar or banner).
    pub fn pinned(mut self, view: impl IntoView<M>) -> Self {
        self.pinned = Some(view.into());
        self
    }

    /// `view` overlaid under the toolbar over scrolled content without shifting
    /// the scroll offset, for mid-scroll sticky section headers.
    pub fn sticky_overlay(mut self, view: impl IntoView<M>) -> Self {
        self.sticky_overlay = Some(view.into());
        self
    }

    /// What `placed` makes of where the page's scrolled view is laid out,
    /// told as it shows and each time that changes: the frame the places
    /// of what scrolls in it are measured against.
    pub fn on_placed(mut self, placed: impl Fn(Placed) -> M + 'static) -> Self {
        self.placed = Some(Rc::new(placed));
        self
    }

    /// `item` at the toolbar's end, after those before it and before the
    /// window menu; a button is flat unless it is suggested or destructive.
    /// Short of room, actions leave for the window menu as items named as
    /// their buttons are, the last first: ranked 0, 1 and on from the last
    /// for views of the page's middle given an `overflow_priority`. The info
    /// sidebar's button leaves after all of them.
    pub fn action(mut self, item: impl ToolbarItem<M>) -> Self {
        self.actions.push(item.into_toolbar_item());
        self
    }

    /// `items` the page can do that its buttons do not show, first in the
    /// window menu over the app's own: at most five, one that destroys
    /// last.
    pub fn menu(mut self, items: impl IntoIterator<Item = MenuItem<M>>) -> Self {
        self.menu = items.into_iter().collect();
        self
    }

    /// The window menu showing `sections` under `title` in place of its
    /// items, as an item of it opening a submenu asks: `back` is told by
    /// the item going back and as the menu closes, for it to open on its
    /// own items again.
    pub fn submenu(
        mut self,
        title: impl Into<String>,
        back: M,
        sections: impl IntoIterator<Item = impl IntoIterator<Item = MenuItem<M>>>,
    ) -> Self {
        self.submenu = Some(Submenu {
            title: title.into(),
            back,
            sections: sections
                .into_iter()
                .map(|section| section.into_iter().collect())
                .collect(),
        });
        self
    }

    /// `actions` on what is chosen on the page, on its
    /// [`navigation::action_pill`] at its bottom; what the page scrolls
    /// keeps room after it to come out from under the pill.
    pub fn action_pill(mut self, actions: impl IntoIterator<Item = PillAction<M>>) -> Self {
        self.pill = Some(navigation::action_pill(actions).key("pill"));
        self
    }

    /// `views` shown over the whole window above the page and sidebars, such
    /// as a dialog or sheet owned by this page.
    pub fn over(mut self, views: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.over.extend(views.into_iter().map(Into::into));
        self
    }

    /// A dialog shown over the whole window on behalf of this page.
    pub fn dialog(mut self, dialog: impl IntoView<M>) -> Self {
        self.over.push(dialog.into());
        self
    }

    /// Applies `apply` when `condition` is true, otherwise returns `self` unchanged.
    pub fn when(self, condition: bool, apply: impl FnOnce(Self) -> Self) -> Self {
        if condition { apply(self) } else { self }
    }

    /// Applies `apply` with the inner value when `value` is `Some`, otherwise
    /// returns `self` unchanged.
    pub fn when_some<T>(self, value: Option<T>, apply: impl FnOnce(Self, T) -> Self) -> Self {
        match value {
            Some(value) => apply(self, value),
            None => self,
        }
    }
}

impl<M: 'static> Page<M> {
    /// The same page, mapping its messages through `told`.
    pub fn map<N: 'static>(self, told: impl Fn(M) -> N + 'static) -> Page<N> {
        let told: Rc<dyn Fn(M) -> N> = Rc::new(told);
        self.mapped(&told)
    }

    fn mapped<N: 'static>(self, told: &Rc<dyn Fn(M) -> N>) -> Page<N> {
        Page {
            content: self.content.mapped(told),
            key: self.key,
            scrolled: self.scrolled,
            under_toolbar: self.under_toolbar,
            toolbar_hidden: self.toolbar_hidden,
            background: self.background,
            title: self.title,
            subtitle: self.subtitle,
            back: self.back.map(&**told),
            leading: (self.leading.into_iter())
                .map(|view| view.mapped(told))
                .collect(),
            up: self.up.map(|view| view.mapped(told)),
            middle: self.middle.map(|view| view.mapped(told)),
            actions: (self.actions.into_iter())
                .map(|view| view.mapped(told))
                .collect(),
            menu: (self.menu.into_iter())
                .map(|item| item.mapped(told))
                .collect(),
            submenu: self.submenu.map(|submenu| Submenu {
                title: submenu.title,
                back: told(submenu.back),
                sections: (submenu.sections.into_iter())
                    .map(|section| {
                        (section.into_iter())
                            .map(|item| item.mapped(told))
                            .collect()
                    })
                    .collect(),
            }),
            pinned: self.pinned.map(|view| view.mapped(told)),
            sticky_overlay: self.sticky_overlay.map(|view| view.mapped(told)),
            placed: self.placed.map(|placed| {
                let told = Rc::clone(told);
                Rc::new(move |at| told(placed(at))) as Rc<dyn Fn(Placed) -> N>
            }),
            pill: self.pill.map(|view| view.mapped(told)),
            over: self
                .over
                .into_iter()
                .map(|view| view.mapped(told))
                .collect(),
        }
    }
}
