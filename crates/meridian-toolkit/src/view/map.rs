//! A view of one component's messages made into a view of another's, for
//! a part with messages of its own shown inside its parent.

use std::{
    any::{Any, TypeId},
    rc::Rc,
};

use meridian_style::Style;

use super::{
    Boxed, Carries, Columns, Grid, Handlers, Kind, LazyGrid, LazyList, Making, Modifiers, Popover,
    PopoverOptions, Scroll, Stack, View, Wrap,
};
use crate::access::{Access, Value};

type Told<M, N> = Rc<dyn Fn(M) -> N>;

type Maybe<A, M> = Rc<dyn Fn(&A) -> Option<M>>;

#[derive(Clone, Copy)]
struct MapperMeta {
    zst: bool,
    type_id: Option<TypeId>,
}

impl MapperMeta {
    const ERASED: Self = Self {
        zst: false,
        type_id: None,
    };

    fn of<F: 'static>() -> Self {
        Self {
            zst: std::mem::size_of::<F>() == 0,
            type_id: Some(TypeId::of::<F>()),
        }
    }
}

impl<M: 'static> View<M> {
    pub(crate) fn mapped<N: 'static>(self, told: &Told<M, N>) -> View<N> {
        self.mapped_meta(told, MapperMeta::ERASED)
    }

    pub(crate) fn mapped_fn<N: 'static, F: Fn(M) -> N + 'static>(self, told: F) -> View<N> {
        let meta = MapperMeta::of::<F>();
        let told: Told<M, N> = Rc::new(told);
        self.mapped_meta(&told, meta)
    }

    fn mapped_meta<N: 'static>(self, told: &Told<M, N>, meta: MapperMeta) -> View<N> {
        View {
            key: self.key,
            site: self.site,
            styling: self.styling,
            kind: kind(self.kind, told, meta),
            layout: self.layout,
            look: self.look,
            handlers: self.handlers.map(|h| handlers(h, told, meta)),
            popover: self.popover.map(|popover| Popover {
                side: popover.side,
                root: Box::new(popover.root.mapped_meta(told, meta)),
            }),
            popover_options: self
                .popover_options
                .map(|options| Box::new(popover_options(*options, told))),
            alternate: self.alternate,
        }
    }
}

fn views<M: 'static, N: 'static>(
    views: Vec<View<M>>,
    told: &Told<M, N>,
    meta: MapperMeta,
) -> Vec<View<N>> {
    views
        .into_iter()
        .map(|view| view.mapped_meta(told, meta))
        .collect()
}

fn then<A: ?Sized + 'static, M: 'static, N: 'static>(
    made: Rc<dyn Fn(&A) -> M>,
    told: &Told<M, N>,
) -> Rc<dyn Fn(&A) -> N> {
    let told = Rc::clone(told);
    Rc::new(move |taken| told(made(taken)))
}

fn maybe<A: ?Sized + 'static, M: 'static, N: 'static>(
    made: Maybe<A, M>,
    told: &Told<M, N>,
) -> Maybe<A, N> {
    let told = Rc::clone(told);
    Rc::new(move |taken| made(taken).map(|message| told(message)))
}

fn owned<A: 'static, M: 'static, N: 'static>(
    made: Rc<dyn Fn(A) -> M>,
    told: &Told<M, N>,
) -> Rc<dyn Fn(A) -> N> {
    let told = Rc::clone(told);
    Rc::new(move |taken| told(made(taken)))
}

fn owned_maybe<A: 'static, M: 'static, N: 'static>(
    made: Rc<dyn Fn(A) -> Option<M>>,
    told: &Told<M, N>,
) -> Rc<dyn Fn(A) -> Option<N>> {
    let told = Rc::clone(told);
    Rc::new(move |taken| made(taken).map(|message| told(message)))
}

fn two<M: 'static, N: 'static>(
    made: Rc<dyn Fn(f32, f32) -> M>,
    told: &Told<M, N>,
) -> Rc<dyn Fn(f32, f32) -> N> {
    let told = Rc::clone(told);
    Rc::new(move |x, y| told(made(x, y)))
}

fn kind<M: 'static, N: 'static>(kind: Kind<M>, told: &Told<M, N>, meta: MapperMeta) -> Kind<N> {
    match kind {
        Kind::Boxed(boxed) => Kind::Boxed(Boxed {
            axis: boxed.axis,
            spacing: boxed.spacing,
            homogeneous: boxed.homogeneous,
            children: views(boxed.children, told, meta),
        }),
        Kind::Overlay(children) => Kind::Overlay(views(children, told, meta)),
        Kind::Centred(children) => Kind::Centred(views(children, told, meta)),
        Kind::Form(part, children) => Kind::Form(part, views(children, told, meta)),
        Kind::Grid(grid) => Kind::Grid(Box::new(Grid {
            spacing: grid.spacing,
            homogeneous: grid.homogeneous,
            children: views(grid.children, told, meta),
        })),
        Kind::Columns(columns) => Kind::Columns(Box::new(Columns {
            count: columns.count,
            spacing: columns.spacing,
            children: views(columns.children, told, meta),
        })),
        Kind::Wrap(wrap) => Kind::Wrap(Box::new(Wrap {
            spacing: wrap.spacing,
            item_width: wrap.item_width,
            children: views(wrap.children, told, meta),
        })),
        Kind::Stack(stack) => Kind::Stack(Box::new(Stack {
            shown: stack.shown,
            narrow: stack.narrow,
            fits: stack.fits,
            owned: stack.owned,
            size_to_active: stack.size_to_active,
            crossfade: stack.crossfade,
            slide: stack.slide,
            children: views(stack.children, told, meta),
        })),
        Kind::Scroll(scroll) => Kind::Scroll(Box::new(Scroll {
            axis: scroll.axis,
            content: Box::new(scroll.content.mapped_meta(told, meta)),
            pinned: scroll
                .pinned
                .map(|header| Box::new(header.mapped_meta(told, meta))),
            grows: scroll.grows,
            paged: scroll.paged,
            bar_ends: scroll.bar_ends,
            covered: scroll.covered,
            covered_bottom: scroll.covered_bottom,
            scroll_to: scroll.scroll_to,
            preserve_anchor: scroll.preserve_anchor,
            hide_scrollbar: scroll.hide_scrollbar,
            cross_bleed: scroll.cross_bleed,
        })),
        Kind::LazyGrid(grid) => {
            let (build, told) = (grid.build, Rc::clone(told));
            Kind::LazyGrid(Box::new(LazyGrid {
                columns: grid.columns,
                fit: grid.fit,
                kept_width: grid.kept_width,
                scroll_to: grid.scroll_to,
                count: grid.count,
                cell: grid.cell,
                spacing: grid.spacing,
                build: Rc::new(move |at| build(at).mapped_meta(&told, meta)),
                raised: grid.raised,
            }))
        }
        Kind::LazyList(list) => {
            let (build, told) = (list.build, Rc::clone(told));
            Kind::LazyList(Box::new(LazyList {
                count: list.count,
                estimated: list.estimated,
                spacing: list.spacing,
                scroll_to: list.scroll_to,
                build: Rc::new(move |at| build(at).mapped_meta(&told, meta)),
            }))
        }
        Kind::Label(label) => Kind::Label(label),
        Kind::Icon(icon) => Kind::Icon(icon),
        Kind::Picture(picture) => Kind::Picture(picture),
        Kind::Spinner => Kind::Spinner,
        Kind::Path(path) => Kind::Path(path),
        Kind::Levels(spec) => Kind::Levels(spec),
        Kind::Marquee(content, widest) => {
            Kind::Marquee(Box::new(content.mapped_meta(told, meta)), widest)
        }
        Kind::Entry(entry) => Kind::Entry(entry),
        Kind::Empty => Kind::Empty,
        Kind::Kept(making) => Kind::Kept(Box::new(Mapped {
            making,
            told: Rc::clone(told),
            meta,
        })),
        Kind::Styled(make) => {
            let told = Rc::clone(told);
            Kind::Styled(Box::new(move |style: &Style| {
                make(style).mapped_meta(&told, meta)
            }))
        }
    }
}

struct Mapped<M, N> {
    making: Box<dyn Making<M>>,
    told: Told<M, N>,
    meta: MapperMeta,
}

struct MappedKept {
    type_id: Option<TypeId>,
    inner: Box<dyn Any>,
}

impl<M: 'static, N: 'static> Making<N> for Mapped<M, N> {
    fn same(&self, kept: &dyn Any) -> bool {
        if !self.meta.zst {
            return false;
        }
        let Some(kept) = kept.downcast_ref::<MappedKept>() else {
            return false;
        };
        kept.type_id.is_some()
            && kept.type_id == self.meta.type_id
            && self.making.same(&*kept.inner)
    }

    fn make(self: Box<Self>) -> (View<N>, Box<dyn Any>) {
        let (made, kept) = self.making.make();
        let wrapped = MappedKept {
            type_id: self.meta.type_id,
            inner: kept,
        };
        (made.mapped_meta(&self.told, self.meta), Box::new(wrapped))
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one field mapping per handler on Handlers"
)]
fn handlers<M: 'static, N: 'static>(
    handlers: Handlers<M>,
    told: &Told<M, N>,
    meta: MapperMeta,
) -> Handlers<N> {
    let message = |message: Option<M>| message.map(|message| told(message));
    Handlers {
        press: message(handlers.press),
        finger_press: message(handlers.finger_press),
        tap: message(handlers.tap),
        double_tap: message(handlers.double_tap),
        double_click: message(handlers.double_click),
        link: handlers.link.map(|link| owned(link, told)),
        holds_presses: handlers.holds_presses,
        press_within: handlers.press_within.map(|within| two(within, told)),
        picked: message(handlers.picked),
        solid: handlers.solid,
        long_press: message(handlers.long_press),
        held_by_fingers: handlers.held_by_fingers,
        secondary: handlers.secondary.map(|secondary| two(secondary, told)),
        finger_menu: handlers.finger_menu.map(|menu| two(menu, told)),
        middle: message(handlers.middle),
        press_with: handlers.press_with.map(|pressed| owned(pressed, told)),
        wheel: handlers.wheel.map(|wheel| two(wheel, told)),
        zoom: handlers.zoom.map(|zoom| owned(zoom, told)),
        scroll: handlers.scroll.map(|scroll| owned(scroll, told)),
        pinch: handlers.pinch.map(|pinch| owned(pinch, told)),
        drag: handlers.drag.map(|drag| owned(drag, told)),
        band: handlers.band.map(|band| owned(band, told)),
        step: handlers.step.map(|(at, stepped)| {
            let told = Rc::clone(told);
            let stepped: Rc<dyn Fn(usize, Modifiers) -> N> =
                Rc::new(move |to, keys| told(stepped(to, keys)));
            (at, stepped)
        }),
        drag_along: handlers.drag_along,
        drag_edge: handlers.drag_edge,
        dragged_by_handle: handlers.dragged_by_handle,
        drag_handle: handlers.drag_handle,
        carries: handlers.carries.map(|carries| {
            let detach = carries.detach.map(|detach| told(detach));
            let (icon, told) = (carries.icon, Rc::clone(told));
            Carries {
                carried: carries.carried,
                icon: Rc::new(move |lifting| icon(lifting).mapped_meta(&told, meta)),
                thrown_away: carries.thrown_away,
                detach,
            }
        }),
        carried: handlers.carried.map(|carried| owned_maybe(carried, told)),
        spring_loaded: handlers.spring_loaded.map(|rested| maybe(rested, told)),
        drop_action: handlers.drop_action,
        touch: handlers.touch.map(|touch| owned_maybe(touch, told)),
        feel: handlers.feel,
        touch_feel: handlers.touch_feel,
        pointer: handlers.pointer.map(|pointer| owned(pointer, told)),
        hover: handlers.hover.map(|hover| owned(hover, told)),
        context_menu: handlers.context_menu.map(|menu| {
            let told = Rc::clone(told);
            let mapped: Rc<dyn Fn() -> View<N>> = Rc::new(move || menu().mapped_meta(&told, meta));
            mapped
        }),
        lazy_popover: handlers.lazy_popover.map(|lazy| {
            let told_build = Rc::clone(told);
            let build = lazy.build;
            crate::view::LazyPopover {
                side: lazy.side,
                build: Rc::new(move || build().mapped_meta(&told_build, meta)),
                dismissed: lazy.dismissed.map(|m| told(m)),
            }
        }),
        switch_page: handlers.switch_page,
        key_switch: handlers.key_switch,
        toggle_reveal: handlers.toggle_reveal,
        toggle_expand: handlers.toggle_expand,
        key: handlers.key.map(|key| maybe(key, told)),
        shortcuts: handlers
            .shortcuts
            .into_iter()
            .map(|(accelerator, message)| (accelerator, told(message)))
            .collect(),
        input: handlers.input.map(|input| then(input, told)),
        read: handlers.read.map(|read| maybe(read, told)),
        submit: message(handlers.submit),
        focusable: handlers.focusable,
        autofocus: handlers.autofocus,
        modal: handlers.modal,
        arrows: handlers.arrows,
        take_focus: handlers.take_focus,
        focus: handlers.focus.map(|focus| owned(focus, told)),
        scrolled: handlers.scrolled.map(|scrolled| owned(scrolled, told)),
        scrolled_bounds: handlers
            .scrolled_bounds
            .map(|scrolled| owned(scrolled, told)),
        pulled: handlers.pulled.map(|pulled| {
            let (at, pulled) = *pulled;
            Box::new((at, told(pulled)))
        }),
        turned: handlers.turned.map(|turned| owned(turned, told)),
        sized: handlers.sized.map(|sized| two(sized, told)),
        placed: handlers.placed.map(|placed| owned(placed, told)),
        left_out: handlers.left_out.map(|left_out| owned(left_out, told)),
        middle_fit: handlers.middle_fit.map(|fit| two(fit, told)),
        insensitive: handlers.insensitive,
        spills: handlers.spills,
        whole_window: handlers.whole_window,
        inert: handlers.inert,
        tooltip: handlers.tooltip,
        opens_menu: handlers.opens_menu,
        opens_popover: handlers.opens_popover,
        keeps_popover: handlers.keeps_popover,
        opened_by: handlers.opened_by,
        expires: handlers
            .expires
            .map(|(after, expired)| (after, told(expired))),
        cursor: handlers.cursor,
        dynamic_cursor: handlers.dynamic_cursor,
        direct: handlers.direct,
        moves_window: handlers.moves_window,
        backdrop: handlers.backdrop,
        reach: handlers.reach,
        window: handlers.window,
        access: handlers
            .access
            .map(|access| Box::new(self::access(*access, told))),
        settled: message(handlers.settled),
        run: handlers.run,
    }
}

fn access<M: 'static, N: 'static>(access: Access<M>, told: &Told<M, N>) -> Access<N> {
    Access {
        role: access.role,
        name: access.name,
        description: access.description,
        hidden: access.hidden,
        shows: access.shows,
        toggled: access.toggled,
        expanded: access.expanded,
        selected: access.selected,
        value: access.value.map(|value| Value {
            now: value.now,
            lower: value.lower,
            upper: value.upper,
            step: value.step,
            set: owned(value.set, told),
        }),
        measured: access.measured,
        terminal: access.terminal,
    }
}

fn popover_options<M: 'static, N: 'static>(
    options: PopoverOptions<M>,
    told: &Told<M, N>,
) -> PopoverOptions<N> {
    PopoverOptions {
        offset: options.offset,
        gap: options.gap,
        align: options.align,
        passive: options.passive,
        placed: options.placed.map(|placed| owned(placed, told)),
        dismissed: options.dismissed.map(|dismissed| told(dismissed)),
        owned: options.owned,
        submenu: options.submenu,
        pointer: options.pointer,
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use crate::{
        WidgetInput,
        tree::Node,
        view::{View, empty, memo},
    };

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct InnerMsg(u32);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum OuterMsg {
        First(InnerMsg),
        Second(InnerMsg),
        Row(usize, InnerMsg),
    }

    struct MemoInput {
        id: u32,
        builds: Rc<Cell<usize>>,
    }

    impl PartialEq for MemoInput {
        fn eq(&self, other: &Self) -> bool {
            self.id == other.id
        }
    }

    fn build_inner(input: &MemoInput) -> View<InnerMsg> {
        input.builds.set(input.builds.get() + 1);
        empty().on_press(InnerMsg(input.id))
    }

    #[test]
    fn mapped_memo_caches_zst_and_invalidates_capturing_or_changed_mapper() {
        let press_msg =
            |node: &Node<OuterMsg>| node.children[0].handlers.get().and_then(|h| h.press);
        let builds = Rc::new(Cell::new(0_usize));
        let input = || MemoInput {
            id: 1,
            builds: Rc::clone(&builds),
        };
        let mut gone = Vec::new();

        let mut node = Node::new(memo(input(), build_inner).mapped_fn(OuterMsg::First));
        assert_eq!(builds.get(), 1);
        assert_eq!(press_msg(&node), Some(OuterMsg::First(InnerMsg(1))));

        // Same ZST mapper hits the memo cache.
        node.update(
            memo(input(), build_inner).mapped_fn(OuterMsg::First),
            &mut gone,
        );
        assert_eq!(builds.get(), 1);
        assert_eq!(press_msg(&node), Some(OuterMsg::First(InnerMsg(1))));

        // Switching to a different ZST mapper invalidates the cache.
        node.update(
            memo(input(), build_inner).mapped_fn(OuterMsg::Second),
            &mut gone,
        );
        assert_eq!(builds.get(), 2);
        assert_eq!(press_msg(&node), Some(OuterMsg::Second(InnerMsg(1))));

        // Capturing closures invalidate on every update so captured state stays current.
        let row = 7_usize;
        node.update(
            memo(input(), build_inner).mapped_fn(move |msg| OuterMsg::Row(row, msg)),
            &mut gone,
        );
        assert_eq!(builds.get(), 3);
        assert_eq!(press_msg(&node), Some(OuterMsg::Row(7, InnerMsg(1))));

        let row = 8_usize;
        node.update(
            memo(input(), build_inner).mapped_fn(move |msg| OuterMsg::Row(row, msg)),
            &mut gone,
        );
        assert_eq!(builds.get(), 4);
        assert_eq!(press_msg(&node), Some(OuterMsg::Row(8, InnerMsg(1))));
    }
}
