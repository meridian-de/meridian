//! A view of one component's messages made into a view of another's, for
//! a part with messages of its own shown inside its parent.

use std::{any::Any, rc::Rc};

use meridian_style::Style;

use super::{
    Boxed, Carries, Columns, Grid, Handlers, Kind, LazyGrid, LazyList, Making, Modifiers, Popover,
    PopoverOptions, Scroll, Stack, View, Wrap,
};
use crate::access::{Access, Value};

type Told<M, N> = Rc<dyn Fn(M) -> N>;

type Maybe<A, M> = Rc<dyn Fn(&A) -> Option<M>>;

impl<M: 'static> View<M> {
    pub(crate) fn mapped<N: 'static>(self, told: &Told<M, N>) -> View<N> {
        View {
            key: self.key,
            site: self.site,
            styling: self.styling,
            kind: kind(self.kind, told),
            layout: self.layout,
            look: self.look,
            handlers: self.handlers.map(|h| handlers(h, told)),
            popover: self.popover.map(|popover| Popover {
                side: popover.side,
                root: Box::new(popover.root.mapped(told)),
            }),
            popover_options: self
                .popover_options
                .map(|options| Box::new(popover_options(*options, told))),
            alternate: self.alternate,
        }
    }
}

fn views<M: 'static, N: 'static>(views: Vec<View<M>>, told: &Told<M, N>) -> Vec<View<N>> {
    views.into_iter().map(|view| view.mapped(told)).collect()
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

fn kind<M: 'static, N: 'static>(kind: Kind<M>, told: &Told<M, N>) -> Kind<N> {
    match kind {
        Kind::Boxed(boxed) => Kind::Boxed(Boxed {
            axis: boxed.axis,
            spacing: boxed.spacing,
            homogeneous: boxed.homogeneous,
            children: views(boxed.children, told),
        }),
        Kind::Overlay(children) => Kind::Overlay(views(children, told)),
        Kind::Centred(children) => Kind::Centred(views(children, told)),
        Kind::Form(part, children) => Kind::Form(part, views(children, told)),
        Kind::Grid(grid) => Kind::Grid(Box::new(Grid {
            spacing: grid.spacing,
            homogeneous: grid.homogeneous,
            children: views(grid.children, told),
        })),
        Kind::Columns(columns) => Kind::Columns(Box::new(Columns {
            count: columns.count,
            spacing: columns.spacing,
            children: views(columns.children, told),
        })),
        Kind::Wrap(wrap) => Kind::Wrap(Box::new(Wrap {
            spacing: wrap.spacing,
            item_width: wrap.item_width,
            children: views(wrap.children, told),
        })),
        Kind::Stack(stack) => Kind::Stack(Box::new(Stack {
            shown: stack.shown,
            narrow: stack.narrow,
            fits: stack.fits,
            owned: stack.owned,
            size_to_active: stack.size_to_active,
            crossfade: stack.crossfade,
            slide: stack.slide,
            children: views(stack.children, told),
        })),
        Kind::Scroll(scroll) => Kind::Scroll(Box::new(Scroll {
            axis: scroll.axis,
            content: Box::new(scroll.content.mapped(told)),
            pinned: scroll.pinned.map(|header| Box::new(header.mapped(told))),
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
                build: Rc::new(move |at| build(at).mapped(&told)),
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
                build: Rc::new(move |at| build(at).mapped(&told)),
            }))
        }
        Kind::Label(label) => Kind::Label(label),
        Kind::Icon(icon) => Kind::Icon(icon),
        Kind::Picture(picture) => Kind::Picture(picture),
        Kind::Spinner => Kind::Spinner,
        Kind::Path(path) => Kind::Path(path),
        Kind::Marquee(content, widest) => Kind::Marquee(Box::new(content.mapped(told)), widest),
        Kind::Entry(entry) => Kind::Entry(entry),
        Kind::Empty => Kind::Empty,
        Kind::Kept(making) => Kind::Kept(Box::new(Mapped {
            making,
            told: Rc::clone(told),
        })),
        Kind::Styled(make) => {
            let told = Rc::clone(told);
            Kind::Styled(Box::new(move |style: &Style| make(style).mapped(&told)))
        }
    }
}

struct Mapped<M, N> {
    making: Box<dyn Making<M>>,
    told: Told<M, N>,
}

impl<M: 'static, N: 'static> Making<N> for Mapped<M, N> {
    fn same(&self, kept: &dyn Any) -> bool {
        self.making.same(kept)
    }

    fn make(self: Box<Self>) -> (View<N>, Box<dyn Any>) {
        let (made, kept) = self.making.make();
        (made.mapped(&self.told), kept)
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one field mapping per handler on Handlers"
)]
fn handlers<M: 'static, N: 'static>(handlers: Handlers<M>, told: &Told<M, N>) -> Handlers<N> {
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
                icon: Rc::new(move |lifting| icon(lifting).mapped(&told)),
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
            let mapped: Rc<dyn Fn() -> View<N>> = Rc::new(move || menu().mapped(&told));
            mapped
        }),
        lazy_popover: handlers.lazy_popover.map(|lazy| {
            let told_build = Rc::clone(told);
            let build = lazy.build;
            crate::view::LazyPopover {
                side: lazy.side,
                build: Rc::new(move || build().mapped(&told_build)),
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
