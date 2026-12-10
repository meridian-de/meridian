//! What a widget takes: presses, touches, drags, keys and the focus.

use std::rc::Rc;

use meridian_canvas::Point;

use crate::{
    haptics::Haptic,
    view::{
        Axis, Carries, DirectIme, Drag, DragData, DragPreview, DropAction, DropData, DropEvent,
        ImeEvent, ImeHandle, Insets, Keystroke, Length, Modifiers, Pinch, PointerEvent,
        ScrollDelta, TextPurpose, Touch, View, Widget, WindowControl,
    },
};

/// What a widget takes: presses, touches, drags, keys, and focus.
///
/// See also [`Widget`], [`WidgetLayout`](crate::WidgetLayout),
/// [`WidgetLook`](crate::WidgetLook), [`WidgetAccess`](crate::WidgetAccess),
/// and [`WidgetMotion`](crate::WidgetMotion).
pub trait WidgetInput: Widget {
    /// Has Up and Down move the keyboard's focus to the view after or
    /// before the one with it among those in it that take it, as a menu's
    /// items, stopping at the first and the last.
    #[must_use]
    fn arrow_navigation(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().arrows = true;
            view
        })
    }

    /// Has the component told `message` when it is pressed, by a finger or
    /// the pointer's first button, and let go of over it.
    #[doc(alias = "on_click")]
    #[doc(alias = "clicked")]
    #[must_use]
    fn on_press(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().press = Some(message);
            view
        })
    }

    /// As [`WidgetInput::on_press`] with a message, and pressed by nothing
    /// without one, as a row that does nothing while what it would do is
    /// done.
    #[must_use]
    fn on_press_maybe(self, message: Option<Self::Message>) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().press = message;
            view
        })
    }

    /// Has the component told what `pressed` makes of the modifiers held
    /// as the pointer's first button or a finger pressed it and was let go
    /// of over it, as Ctrl and Shift choose more than one item of a list;
    /// pressed by keys or assistive technologies, of none held.
    #[must_use]
    fn on_press_with(self, pressed: impl Fn(Modifiers) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().press = Some(pressed(Modifiers::default()));
            view.handlers_mut().press_with = Some(Rc::new(pressed));
            view
        })
    }

    /// Has the component told `message` in place of what [`WidgetInput::on_press`]
    /// says for touch presses instead of pointer presses: for actions only
    /// for touch, as the on-screen keys.
    #[must_use]
    fn on_touch_press(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().finger_press = Some(message);
            view
        })
    }

    /// Has the component told `message` when it is pressed and let go of
    /// where it came down, not dragged across it: what a press anywhere on
    /// a large backdrop does, which a drag over it should not.
    #[must_use]
    fn on_tap(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().tap = Some(message);
            view
        })
    }

    /// Has the component told `message` when a finger taps it twice in
    /// quick succession, about where it tapped the first time. A tap is
    /// one finger's press, no other down, let go of where it came down
    /// before it would be held long.
    #[must_use]
    fn on_double_tap(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().double_tap = Some(message);
            view
        })
    }

    /// Has the component told `message` when the pointer's first button
    /// clicks it twice in quick succession at the same place.
    #[must_use]
    fn on_double_click(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().double_click = Some(message);
            view
        })
    }

    /// Has a drag of it move the window it is in, a double click make the
    /// window as large as it goes or back, and the pointer's secondary
    /// button show the window's menu, as a title bar does: on what the
    /// views in it take no presses of.
    #[must_use]
    fn window_handle(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().moves_window = true;
            view
        })
    }

    /// Has a press on it, let go of over it, have the compositor do
    /// `control` to the window it is in.
    #[must_use]
    fn on_press_window(self, control: WindowControl) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().window = Some(control);
            view
        })
    }

    /// Has the component told what it is pressed with by a click that
    /// closes the menu of another view of its surface too, as one of the
    /// buttons of a bar opening menus instead of only closing that menu.
    #[must_use]
    fn opens_menu(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().opens_menu = true;
            view
        })
    }

    /// Keeps the presses on it that nothing in it takes from what it is
    /// in, telling nothing of them: a card on a layer that closes when
    /// pressed beside it.
    #[must_use]
    fn absorbs_presses(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().holds_presses = true;
            view
        })
    }

    /// Has the component told what `pressed` makes of the point on its
    /// surface where each press on it lands, by any button or finger,
    /// beside what in it takes the press: a card that lets go of
    /// something once anything else on it is pressed.
    #[must_use]
    fn on_press_within(self, pressed: impl Fn(f32, f32) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().press_within = Some(Rc::new(pressed));
            view
        })
    }

    /// Has the component told `picked` each time a view in it is pressed
    /// and tells what it does, after that: a list put away once a row of it
    /// is picked.
    #[must_use]
    fn on_pick_within(self, picked: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().picked = Some(picked);
            view
        })
    }

    /// Has the component told what `pressed` makes of the point on its
    /// surface where the pointer's secondary button goes down on it: a
    /// menu opening there.
    #[doc(alias = "right_click")]
    #[must_use]
    fn on_secondary_press(self, pressed: impl Fn(f32, f32) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().secondary = Some(Rc::new(pressed));
            view
        })
    }

    /// Has the component told what `opened` makes of the point on its
    /// surface where a finger is held long on it, in place of what
    /// [`WidgetInput::on_secondary_press`] makes of it: a menu with what
    /// only a finger needs in it. Without it, a finger held long on a view
    /// opens what the pointer's secondary button would there, unless the
    /// view holds long presses itself.
    #[must_use]
    fn on_finger_menu(self, opened: impl Fn(f32, f32) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().finger_menu = Some(Rc::new(opened));
            view
        })
    }

    /// Has the component told `message` as the pointer's middle button
    /// goes down on it.
    #[must_use]
    fn on_middle_press(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().middle = Some(message);
            view
        })
    }

    /// Has the component told what `turned` makes of the wheel turning
    /// over it, by whole notches rightward and down: a touchpad's scroll
    /// counts a notch each time it goes as far as one moves.
    #[must_use]
    fn on_wheel(self, turned: impl Fn(f32, f32) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().wheel = Some(Rc::new(turned));
            view
        })
    }

    /// Has the component told what `zoomed` makes of the wheel turning
    /// over it, or over what is in it, with Ctrl held, in place of
    /// scrolling: by whole notches, more than none toward zooming in.
    #[must_use]
    fn on_zoom(self, zoomed: impl Fn(f32) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().zoom = Some(Rc::new(zoomed));
            view
        })
    }

    /// Has the component told what `scrolled` makes of the wheel or a
    /// touchpad scrolling over it, or over what is in it, as they move and
    /// whatever keys are held, in place of scrolling what it is in or
    /// zooming by whole notches: a picture moved and zoomed as a whole.
    #[must_use]
    fn on_scroll(self, scrolled: impl Fn(ScrollDelta) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().scroll = Some(Rc::new(scrolled));
            view
        })
    }

    /// Has the component told what `pinched` makes of fingers pinching
    /// over it, on a touchpad or two on the screen, each time they move,
    /// in place of zooming by steps as [`WidgetInput::on_zoom`] does.
    #[must_use]
    fn on_pinch(self, pinched: impl Fn(Pinch) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().pinch = Some(Rc::new(pinched));
            view
        })
    }

    /// Takes the pointer and fingers over it on a passive layer, which
    /// they go through elsewhere: a card over what is still used beside
    /// it.
    #[must_use]
    fn input_region(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().solid = true;
            view
        })
    }

    /// Has the component told `message` when it is held still long
    /// enough; it is then not pressed as it is let go of.
    #[must_use]
    fn on_long_press(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().long_press = Some(message);
            view
        })
    }

    /// As [`WidgetInput::on_long_press`], held long by a finger alone.
    #[must_use]
    fn on_touch_long_press(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().long_press = Some(message);
            view.handlers_mut().held_by_fingers = true;
            view
        })
    }

    /// Has the component told what `dragged` makes of it being dragged,
    /// once a finger on it has moved far enough to drag it; it is then
    /// not pressed as it is let go of.
    #[must_use]
    fn on_drag(self, dragged: impl Fn(Drag) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().drag = Some(Rc::new(dragged));
            view
        })
    }

    /// As [`WidgetInput::on_drag`], but dragged only by a finger moving more
    /// along `axis` than across it; one moving across it scrolls what it
    /// is in, as a card in a row thrown out upward leaves the row to
    /// scroll sideways.
    #[must_use]
    fn on_drag_along(self, axis: Axis, dragged: impl Fn(Drag) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().drag = Some(Rc::new(dragged));
            view.handlers_mut().drag_along = Some(axis);
            view
        })
    }

    /// As [`WidgetInput::on_drag`], but dragged only by a press begun on a view in
    /// it marked [`WidgetInput::drag_handle`]; one begun anywhere else in it
    /// scrolls what it is in, as on a list whose rows are dragged into
    /// order by their handles.
    #[must_use]
    fn on_drag_by_handle(self, dragged: impl Fn(Drag) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().drag = Some(Rc::new(dragged));
            view.handlers_mut().dragged_by_handle = true;
            view
        })
    }

    /// Where what it is in is dragged from, by [`WidgetInput::on_drag_by_handle`].
    #[must_use]
    fn drag_handle(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().drag_handle = true;
            view
        })
    }

    /// Has a drag of it carry `text` off its surface to whatever takes it,
    /// under the view `icon` makes, held by its middle unless it says
    /// otherwise, and made anew as what is under it takes it or not. Its
    /// drag is told as it begins and once it ends, wherever it was let go,
    /// where it began: what is under it on the way is told by what it is
    /// carried over.
    #[must_use]
    fn draggable(
        self,
        text: impl Into<String>,
        icon: impl Fn(&DragPreview) -> View<Self::Message> + 'static,
    ) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().carries = Some(Carries {
                carried: DropData::Text(text.into()),
                icon: Rc::new(icon),
                thrown_away: false,
                detach: None,
            });
            view
        })
    }

    /// Has a drag of it carry the files of `uris` off its surface, as
    /// [`WidgetInput::draggable`] carries text, their URIs as text too.
    #[must_use]
    fn draggable_files(
        self,
        uris: impl IntoIterator<Item = impl Into<String>>,
        icon: impl Fn(&DragPreview) -> View<Self::Message> + 'static,
    ) -> Self {
        let uris: Vec<String> = uris.into_iter().map(Into::into).collect();
        self.with_view(move |mut view| {
            view.handlers_mut().carries = Some(Carries {
                carried: DropData::Files(uris),
                icon: Rc::new(icon),
                thrown_away: false,
                detach: None,
            });
            view
        })
    }

    /// Has a drag of it carry `text` to the views of this program's alone,
    /// on any of its surfaces, as [`WidgetInput::draggable`] carries text:
    /// no other program is offered it, so none can take it.
    #[must_use]
    fn draggable_internal(
        self,
        text: impl Into<String>,
        icon: impl Fn(&DragPreview) -> View<Self::Message> + 'static,
    ) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().carries = Some(Carries {
                carried: DropData::Internal(text.into()),
                icon: Rc::new(icon),
                thrown_away: false,
                detach: None,
            });
            view
        })
    }

    /// Has what it carries be thrown away when nothing takes it: its icon
    /// fades out where dropped instead of returning to its origin.
    #[must_use]
    fn discard_on_cancel(self) -> Self {
        self.with_view(move |mut view| {
            if let Some(carries) = view.handlers.get_mut().and_then(|h| h.carries.as_mut()) {
                carries.thrown_away = true;
            }
            view
        })
    }

    /// Has its drag tell `message` once it is carried off every surface of
    /// the program, for the component to show what it carries in a window
    /// of its own, which [`crate::Sender::carry_window`] has go along with
    /// the drag. Where the compositor cannot carry a window, `message` is
    /// told as the drag is let go of off the program's surfaces where
    /// nothing takes it.
    #[must_use]
    fn detaches(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            if let Some(carries) = view.handlers.get_mut().and_then(|h| h.carries.as_mut()) {
                carries.detach = Some(message);
            }
            view
        })
    }

    /// Has it held by `x` and `y` from its corner as a drag's icon, in
    /// place of its middle.
    #[must_use]
    fn drag_hotspot(self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        let x = x.into().0;
        let y = y.into().0;
        self.with_view(move |mut view| {
            view.look_mut().held = Some(Point { x, y });
            view
        })
    }

    /// Has the component told what `carried` makes of text carried over
    /// it by a drag, from this program or another: it takes the text while
    /// that makes something of it, and is then told where it goes, whether
    /// it leaves, and what it was when it is let go of over it.
    #[must_use]
    fn on_drop(self, carried: impl Fn(DropEvent) -> Option<Self::Message> + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().carried = Some(Rc::new(carried));
            view
        })
    }

    /// Has drags it takes end in `action` unless the keys held choose
    /// another: by default a move of what is dragged from this program,
    /// a copy of what comes from another.
    #[must_use]
    fn drop_action(self, action: DropAction) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().drop_action = Some(action);
            view
        })
    }

    /// Has the component told what `rested` makes of what a drag carries
    /// once it has rested over it for [`meridian_motion::SPRING_LOADING`],
    /// as a folder springs open under a file held over it; again only after
    /// the drag leaves it and comes back. It need not take what is carried.
    #[must_use]
    fn spring_loaded(self, rested: impl Fn(&DragData) -> Option<Self::Message> + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().spring_loaded = Some(Rc::new(rested));
            view
        })
    }

    /// Has the component told what `touched` makes of each finger landing
    /// on it, from where it lands to where it lifts, wherever it goes
    /// meanwhile. It reads them ahead of the views in it, which take none
    /// of them.
    #[must_use]
    fn on_touch(self, touched: impl Fn(Touch) -> Option<Self::Message> + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().touch = Some(Rc::new(touched));
            view
        })
    }

    /// Has the vibration motor felt as `feel` each time what
    /// [`WidgetInput::on_press`] or [`WidgetInput::on_tap`] says is told, as a switch
    /// flips.
    #[must_use]
    fn haptic(self, feel: Haptic) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().feel = Some(feel);
            view
        })
    }

    /// Has the vibration motor felt as `felt` makes of each finger
    /// [`WidgetInput::on_touch`] reads, as a slider reaching an end is.
    #[must_use]
    fn touch_haptic(self, felt: impl Fn(&Touch) -> Option<Haptic> + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().touch_feel = Some(Rc::new(felt));
            view
        })
    }

    /// Has the component told what `pointed` makes of where on the
    /// surface the pointer is each time it moves over the view, and of none
    /// once it leaves it.
    #[must_use]
    fn on_pointer(self, pointed: impl Fn(Option<(f32, f32)>) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().pointer = Some(Rc::new(pointed));
            view
        })
    }

    /// Has the component told what `hovered` makes of the pointer entering
    /// the view (true) or leaving it (false), without sending messages
    /// while the pointer moves inside it.
    #[must_use]
    fn on_hover(self, hovered: impl Fn(bool) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().hover = Some(Rc::new(hovered));
            view
        })
    }

    /// Opens the menu `menu` builds lazily when secondary-clicked,
    /// long-pressed by touch, or opened by `Menu` / `Shift+F10` while
    /// focused; closes on item activation, Escape, or outside press.
    #[must_use]
    fn context_menu<W: crate::IntoView<Self::Message>>(
        self,
        menu: impl Fn() -> W + 'static,
    ) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().context_menu = Some(Rc::new(move || menu().into()));
            view
        })
    }

    /// Has the component told what `struck` makes of each key pressed or
    /// let go of while it, or a view in it, has the keyboard's focus; a
    /// key it makes nothing of goes on to the view it is in.
    #[must_use]
    fn on_key(self, struck: impl Fn(&Keystroke) -> Option<Self::Message> + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().key = Some(Rc::new(struck));
            view
        })
    }

    /// Handles keystrokes directly without emitting a message or rebuilding
    /// views when `struck` returns `true`.
    #[must_use]
    fn on_key_direct(self, struck: impl Fn(&Keystroke) -> bool + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut()
                .direct
                .get_or_insert_with(Box::default)
                .key = Some(Rc::new(struck));
            view
        })
    }

    /// Attaches direct `zwp_text_input_v3` IME support to a custom focusable
    /// widget without rebuilding views.
    #[must_use]
    fn text_input(
        self,
        purpose: TextPurpose,
        handle: ImeHandle,
        on_ime: impl Fn(ImeEvent) + 'static,
    ) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut()
                .direct
                .get_or_insert_with(Box::default)
                .ime = Some(DirectIme {
                purpose,
                handle,
                on_ime: Rc::new(on_ime),
            });
            view
        })
    }

    /// Handles pointer events directly without emitting a message or
    /// rebuilding views when `pointed` returns `true`.
    #[must_use]
    fn on_pointer_direct(self, pointed: impl Fn(PointerEvent) -> bool + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut()
                .direct
                .get_or_insert_with(Box::default)
                .pointer = Some(Rc::new(pointed));
            view
        })
    }

    /// Handles scroll events directly without emitting a message or
    /// rebuilding views when `scrolled` returns `true`.
    #[must_use]
    fn on_scroll_direct(self, scrolled: impl Fn(ScrollDelta) -> bool + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut()
                .direct
                .get_or_insert_with(Box::default)
                .scroll = Some(Rc::new(scrolled));
            view
        })
    }

    /// Called when a touchpad scroll gesture ends without rebuilding views.
    #[must_use]
    fn on_scroll_end_direct(self, ended: impl Fn() + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut()
                .direct
                .get_or_insert_with(Box::default)
                .scroll_end = Some(Rc::new(ended));
            view
        })
    }

    /// Tells `message` when `accelerator`, written as `<Control>q`, is
    /// pressed anywhere on its surface, unless the view with the keyboard's
    /// focus or one it is in takes the key first, as a text field takes
    /// the keys it edits with. Of several views saying the same, the one
    /// the focus is in wins, then the one drawn on top; while a modal view
    /// shows, only those in it count.
    #[must_use]
    fn shortcut(self, accelerator: &str, message: Self::Message) -> Self {
        let accelerator = accelerator.to_owned();
        self.with_view(move |mut view| {
            view.handlers_mut().shortcuts.push((accelerator, message));
            view
        })
    }

    /// While `enabled` is false, neither this widget nor its children take
    /// presses, touches, keys, or focus, and it is drawn dimmed; focus returns
    /// to widgets requesting it once enabled again.
    #[doc(alias = "disabled")]
    #[must_use]
    fn enabled(self, enabled: bool) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().insensitive = !enabled;
            view
        })
    }

    /// Drawn as it is, but taking nothing, all input going to what is under
    /// it: a picture of a view being dragged.
    #[must_use]
    fn inert(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().inert = true;
            view
        })
    }

    /// Takes the pointer and presses `beyond` its edges as well, for a
    /// target smaller than a pointer or a finger is sure to hit.
    #[must_use]
    fn hit_slop(self, beyond: impl Into<Insets>) -> Self {
        let beyond = beyond.into();
        self.with_view(move |mut view| {
            view.handlers_mut().reach = beyond;
            view
        })
    }

    /// What is in it takes presses where it is drawn past this view's own
    /// room, as it is drawn there: views moved on to further pages, in the
    /// first of a set of pages.
    #[must_use]
    fn input_overflow(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().spills = true;
            view
        })
    }

    /// Whether it takes the keyboard's focus, Tab moving it there; views
    /// pressed and text fields do unless said otherwise.
    #[must_use]
    fn focusable(self, focusable: bool) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().focusable = Some(focusable);
            view
        })
    }

    /// Has it take the keyboard's focus whenever nothing on its surface
    /// has it, as it shows and after what had it goes.
    #[must_use]
    fn autofocus(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().autofocus = true;
            view
        })
    }

    /// Keeps the keyboard's focus in it while it shows, as a dialog over
    /// its window does: Tab goes round what is in it alone, and the focus
    /// goes back where it was once it is gone.
    #[must_use]
    fn modal(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().modal = true;
            view
        })
    }

    /// Has it take the keyboard's focus from whatever has it as it comes
    /// onto a surface already shown or opens on a popover, and gives it
    /// initial focus when described on a new surface with no other focused
    /// or autofocused view. To give it the focus later, key it and ask with
    /// [`Sender::focus`](crate::Sender::focus).
    #[must_use]
    fn focus_on_show(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().take_focus = true;
            view
        })
    }

    /// Has the component told what `focused` makes of the keyboard's
    /// focus coming to it or a view in it, with true, and of it leaving,
    /// with false. The focus is in it only while its surface has the
    /// keyboard.
    #[must_use]
    fn on_focus(self, focused: impl Fn(bool) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().focus = Some(Rc::new(focused));
            view
        })
    }
}

impl<W: Widget> WidgetInput for W {}
