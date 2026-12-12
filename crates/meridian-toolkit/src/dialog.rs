//! What a window shows over what is in it for a moment: a dialog on a
//! sheet, an alert asking for an answer, and a toast telling of something
//! done, and a choice of colors, with the shade dimming the window under
//! all but the toast. In a window too narrow for them, dialogs and alerts
//! lie along its bottom.

use std::time::Duration;

use meridian_motion::Spring;
use meridian_style::{DISABLED, Scheme, Tier};
use meridian_text::Font;

use crate::{controls, paint};

use crate::access::Role;
use crate::button::{button, icon_button};
use crate::view::{
    Align, Axis, Insets, IntoView, Key, Keysym, Kind, Length, Paint, Sink, View, Widget,
    WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion, column,
    empty, entry, grid, icon, label, overlay, responsive, row, scroll, spinner,
};

pub(crate) const DIALOG_WIDTH: f32 = 420.0;
const BUSY_WIDTH: f32 = 360.0;

/// How round a dialog's sheet is, and an alert's.
pub const SHEET_RADIUS: f32 = 18.0;
pub(crate) const ALERT_RADIUS: f32 = 18.0;
pub(crate) const ALERT_WIDTH: f32 = 372.0;
pub(crate) const ALERT_SIDES: f32 = 24.0;
pub(crate) const ALERT_TOP: f32 = 32.0;
pub(crate) const ANSWER_SPACING: f32 = 12.0;
pub(crate) const DIALOG_ROOM: f32 = 24.0;
pub(crate) const BOTTOM_INSET: f32 = crate::app_window::INSET;
#[cfg(any(test, feature = "testing"))]
pub(crate) const BOTTOM_RADIUS: f32 =
    meridian_style::WINDOW_RADIUS - BOTTOM_INSET / meridian_style::CONTINUOUS;
pub(crate) const BOTTOM_ANSWER: f32 = 50.0;
pub(crate) const BOTTOM_ANSWER_SPACING: f32 = 10.0;
pub(crate) const DIALOG_HEADER: f32 = 47.0;
pub(crate) const TOAST: f32 = 40.0;
pub(crate) const TOAST_BOTTOM: f32 = 24.0;
pub(crate) const TOAST_SIDES: f32 = 12.0;
const PALETTE: [[u32; 5]; 9] = [
    [0x99c1f1, 0x62a0ea, 0x3584e4, 0x1c71d8, 0x1a5fb4],
    [0x8ff0a4, 0x57e389, 0x33d17a, 0x2ec27e, 0x26a269],
    [0xf9f06b, 0xf8e45c, 0xf6d32d, 0xf5c211, 0xe5a50a],
    [0xffbe6f, 0xffa348, 0xff7800, 0xe66100, 0xc64600],
    [0xf66151, 0xed333b, 0xe01b24, 0xc01c28, 0xa51d2d],
    [0xdc8add, 0xc061cb, 0x9141ac, 0x813d9c, 0x613583],
    [0xcdab8f, 0xb5835a, 0x986a44, 0x865e3c, 0x63452c],
    [0xffffff, 0xf6f5f4, 0xdeddda, 0xc0bfbc, 0x9a9996],
    [0x77767b, 0x5e5c64, 0x3d3846, 0x241f31, 0x000000],
];
pub(crate) const SWATCH: f32 = 36.0;
pub(crate) const SWATCH_SPACING: f32 = 6.0;

/// How an alert's answer looks.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Plain,
    /// The one most asked for, filled with the accent.
    Suggested,
    /// One that loses something, filled with red.
    Destructive,
}

/// The window shaded under a dialog, which takes presses meant for what
/// is under it, telling `dismissed` of one.
#[doc(alias = "backdrop")]
#[doc(alias = "modal_backdrop")]
#[track_caller]
pub fn scrim<M>(dismissed: Option<M>) -> View<M> {
    scrim_sink(dismissed.map(Sink::Tell))
}

#[track_caller]
pub(crate) fn scrim_sink<M>(dismissed: Option<Sink<M>>) -> View<M> {
    let shade = empty()
        .expand()
        .background(Paint::styled(|style| {
            Paint::Color(match style.scheme {
                Scheme::Light => [0.0, 0.0, 0.024, 0.14],
                Scheme::Dark => [0.0, 0.0, 0.024, 0.5],
            })
        }))
        .fade_transition(Spring::SWIFT)
        .input_region()
        .hidden_from_access();
    match dismissed {
        Some(dismissed) => dismissed.attach_press(shade),
        None => shade,
    }
}

#[track_caller]
fn sheet<M>(radius: f32, width: f32, content: View<M>) -> View<M> {
    let along_bottom = empty()
        .clip()
        .background(paint::WINDOW)
        .foreground(paint::ON_WINDOW)
        .align(Align::Fill, Align::End)
        .margin(Insets::all(BOTTOM_INSET))
        .styled_layout(|layout, look, style| {
            layout.margin = Insets::all(crate::app_window::window_inset(style.corner_scale));
            look.radii = [crate::app_window::panel_radius(style); 4];
            look.corner_scale = Some(crate::view::CornerScaling::Concentric {
                simple: style.simple_corners,
            });
            if style.shadows_enabled {
                look.box_shadow = Some(controls::cast(style.shadows.dialog));
            }
        })
        .slide_fade_transition(Spring::SWIFT, 0.0, 24.0);
    View::from(
        crate::overlay![content]
            .min_size(width, 0.0)
            .max_width(width)
            .radius(radius)
            .clip(),
    )
    .styled(|look, style| {
        if style.shadows_enabled {
            look.box_shadow = Some(controls::cast(style.shadows.dialog));
        }
    })
    .background(paint::WINDOW)
    .foreground(paint::ON_WINDOW)
    .input_region()
    .align(Align::Center, Align::Center)
    .below_width(width + 2.0 * DIALOG_ROOM, along_bottom)
}

fn apply_width<M>(mut sheet: View<M>, width: f32) -> View<M> {
    sheet.layout.least[0] = width;
    sheet.layout.most[0] = Some(width);
    if let Some(alt) = &mut sheet.alternate {
        alt.when = crate::view::When::Below(width + 2.0 * DIALOG_ROOM);
    }
    sheet
}

fn wrap_scrim<M: Clone>(mut sheet: View<M>, with_scrim: bool, dismiss: Option<Sink<M>>) -> View<M> {
    if sheet.handlers.whole_window() {
        return sheet;
    }
    if sheet.layout.margin == Insets::default() {
        sheet.layout.margin = Insets::y(DIALOG_ROOM);
    }
    sheet = sheet.fade_scaled(Spring::SWIFT, 0.94);
    if let Some(alt) = &mut sheet.alternate
        && alt.look.fade.is_none()
    {
        alt.look.fade = sheet.look.fade;
    }
    if !with_scrim {
        return sheet;
    }
    let key = sheet.key.take();
    let mut wrapped: View<M> = crate::overlay![scrim_sink(dismiss), sheet].into();
    wrapped.look_mut().fade = Some(crate::view::FadeTransition {
        spring: Spring::SWIFT,
        scale: None,
        offset: meridian_canvas::Point::default(),
        children_only: true,
    });
    wrapped.key = key;
    wrapped
}

/// A full-window modal media lightbox overlay, from [`lightbox`]: fades a
/// dark scrim on [`Spring::QUICK`], scales and fades its stage on
/// [`Spring::SWIFT`], and slides optional top and bottom floating chrome
/// bars in and out on [`Spring::QUICK`].
#[must_use]
pub struct Lightbox<M> {
    shell: View<M>,
    stage: View<M>,
    top: Option<View<M>>,
    bottom: Option<View<M>>,
    close: M,
    scrim_opacity: f32,
}

/// Full-window modal media lightbox over a dark scrim; pressing the scrim
/// or Escape tells `close`.
#[track_caller]
pub fn lightbox<M: Clone>(stage: impl IntoView<M>, close: M) -> Lightbox<M> {
    let shell: View<M> = empty()
        .modal()
        .shortcut("Escape", close.clone())
        .key("lightbox");
    Lightbox {
        shell,
        stage: stage.into(),
        top: None,
        bottom: None,
        close,
        scrim_opacity: 0.88,
    }
}

impl<M> Lightbox<M> {
    /// Floating chrome anchored at the top of the lightbox, sliding in from
    /// above on [`Spring::QUICK`].
    pub fn top(mut self, view: impl IntoView<M>) -> Self {
        self.top = Some(view.into());
        self
    }

    /// Floating chrome anchored at the bottom of the lightbox, sliding in
    /// from below on [`Spring::QUICK`].
    pub fn bottom(mut self, view: impl IntoView<M>) -> Self {
        self.bottom = Some(view.into());
        self
    }

    /// Opacity of the dark scrim behind the media stage (default `0.88`).
    pub fn scrim_opacity(mut self, opacity: f32) -> Self {
        self.scrim_opacity = opacity.clamp(0.0, 1.0);
        self
    }
}

fn absorb_chrome_presses<M>(view: &mut View<M>) {
    let paints_surface = view.look.fill.is_some()
        || view.look.glass.is_some()
        || view.look.border.is_some()
        || !view.styling.is_empty();
    if paints_surface {
        view.handlers_mut().solid = true;
    }
    if let Some(children) = view.kind.children_mut() {
        for child in children {
            absorb_chrome_presses(child);
        }
    } else if let Kind::Scroll(scroll) = &mut view.kind {
        absorb_chrome_presses(&mut scroll.content);
    } else if let Kind::Marquee(child, _) = &mut view.kind {
        absorb_chrome_presses(child);
    }
}

impl<M: Clone> From<Lightbox<M>> for View<M> {
    fn from(lightbox: Lightbox<M>) -> Self {
        let backdrop: View<M> = empty()
            .expand()
            .background([0.0, 0.0, 0.0, lightbox.scrim_opacity])
            .fade_transition(Spring::QUICK)
            .input_region()
            .hidden_from_access()
            .on_press(lightbox.close)
            .key("lightbox-scrim");
        let stage: View<M> = crate::overlay![lightbox.stage]
            .fade_scaled(Spring::SWIFT, 0.94)
            .key("lightbox-stage")
            .into();
        let mut layers: Vec<View<M>> = vec![backdrop, stage];
        if let Some(mut top) = lightbox.top {
            absorb_chrome_presses(&mut top);
            layers.push(
                crate::overlay![top]
                    .align(Align::Fill, Align::Start)
                    .slide_fade_transition(Spring::QUICK, 0.0, -12.0)
                    .key("lightbox-top")
                    .into(),
            );
        }
        if let Some(mut bottom) = lightbox.bottom {
            absorb_chrome_presses(&mut bottom);
            layers.push(
                crate::overlay![bottom]
                    .align(Align::Fill, Align::End)
                    .slide_fade_transition(Spring::QUICK, 0.0, 12.0)
                    .key("lightbox-bottom")
                    .into(),
            );
        }
        let mut wrapped = lightbox.shell;
        wrapped.kind = Kind::Overlay(layers);
        wrapped.look_mut().fade = Some(crate::view::FadeTransition {
            spring: Spring::SWIFT,
            scale: None,
            offset: meridian_canvas::Point::default(),
            children_only: true,
        });
        wrapped
    }
}

impl<M: Clone> IntoView<M> for Lightbox<M> {}

impl<M: Clone> Widget for Lightbox<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            shell: change(self.shell),
            ..self
        }
    }
}

pub(crate) const BANNER_HEIGHT: f32 = 48.0;

/// A modal dialog, from [`dialog`]: titled header with a close button,
/// optional scrolled body, Escape dismissal, and a window scrim (omitted
/// automatically when [`WidgetLayout::whole_window`] or [`Self::no_scrim`] is
/// set).
#[must_use]
pub struct Dialog<M> {
    sheet: View<M>,
    title: String,
    width: f32,
    max_height: Option<f32>,
    close: Sink<M>,
    escape: Option<Sink<M>>,
    content: View<M>,
    scrim: bool,
    dismiss_on_scrim: bool,
}

#[track_caller]
pub(crate) fn modal_sheet<M>(width: f32) -> View<M> {
    sheet(SHEET_RADIUS, width, empty()).modal()
}

/// A dialog titled `title` over `content`, closed by its header button or
/// Escape telling `close`. Defaults to 420 px wide with a blocking scrim.
#[track_caller]
pub fn dialog<M: Clone>(
    title: impl Into<String>,
    close: M,
    content: impl IntoView<M>,
) -> Dialog<M> {
    dialog_sink(title, Sink::Tell(close), content)
}

#[track_caller]
pub(crate) fn dialog_on_sheet<M: Clone>(
    sheet: View<M>,
    title: impl Into<String>,
    close: M,
    content: impl IntoView<M>,
) -> Dialog<M> {
    Dialog {
        sheet,
        title: title.into(),
        width: DIALOG_WIDTH,
        max_height: None,
        close: Sink::Tell(close),
        escape: None,
        content: content.into(),
        scrim: true,
        dismiss_on_scrim: false,
    }
}

#[track_caller]
pub(crate) fn dialog_sink<M: Clone>(
    title: impl Into<String>,
    close: Sink<M>,
    content: impl IntoView<M>,
) -> Dialog<M> {
    Dialog {
        sheet: sheet(SHEET_RADIUS, DIALOG_WIDTH, empty()).modal(),
        title: title.into(),
        width: DIALOG_WIDTH,
        max_height: None,
        close,
        escape: None,
        content: content.into(),
        scrim: true,
        dismiss_on_scrim: false,
    }
}

impl<M> Dialog<M> {
    /// Sets the dialog sheet's width in logical pixels (default 420 px).
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into().0;
        self
    }

    /// Scrolls the dialog's content vertically once taller than `max_height`.
    pub fn max_height(mut self, max_height: impl Into<Length>) -> Self {
        self.max_height = Some(max_height.into().0);
        self
    }

    /// Omits the backdrop scrim behind the dialog sheet.
    pub fn no_scrim(mut self) -> Self {
        self.scrim = false;
        self
    }

    /// Closes the dialog when the backdrop scrim outside the sheet is pressed.
    pub fn dismiss_on_scrim(mut self) -> Self {
        self.dismiss_on_scrim = true;
        self
    }

    pub(crate) fn on_escape(mut self, message: M) -> Self {
        self.escape = Some(Sink::Tell(message));
        self
    }
}

impl<M: Clone> From<Dialog<M>> for View<M> {
    fn from(dialog: Dialog<M>) -> Self {
        let Dialog {
            sheet,
            title,
            width,
            max_height,
            close,
            escape,
            content,
            scrim,
            dismiss_on_scrim,
        } = dialog;
        let mut sheet = apply_width(sheet, width);
        let escaped = escape.unwrap_or_else(|| close.clone());
        let scrim_dismiss = dismiss_on_scrim.then(|| close.clone());
        let close_btn = crate::window_buttons::close_button_sink(close)
            .align(Align::End, Align::Center)
            .margin(Insets {
                right: ((DIALOG_HEADER - crate::window_buttons::CIRCLE) / 2.0).floor(),
                ..Insets::default()
            })
            .key("close");
        let header = crate::overlay![heading(title.clone(), 48.0), close_btn]
            .min_size(0.0, DIALOG_HEADER)
            .window_handle()
            .key("header");
        let content: View<M> = match max_height {
            Some(most) => scroll(Axis::Down, content)
                .bar_ends_with_corners(
                    (0.0, crate::view::CornerClearance::None),
                    (0.0, crate::view::CornerClearance::Scaled(SHEET_RADIUS)),
                )
                .max_content_size(most)
                .into(),
            None => content,
        };
        sheet.kind = Kind::Overlay(vec![
            crate::column![header, content.expand().key("content")].into(),
        ]);
        let access = sheet.handlers.access_mut();
        access.role.get_or_insert(Role::Dialog);
        access.name.get_or_insert(title);
        let sheet = escaped.attach_shortcut(sheet, "Escape");
        wrap_scrim(sheet, scrim, scrim_dismiss)
    }
}

impl<M: Clone> IntoView<M> for Dialog<M> {}

impl<M: Clone> Widget for Dialog<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            sheet: change(self.sheet),
            ..self
        }
    }
}

#[track_caller]
fn heading<M>(title: String, end: f32) -> View<M> {
    let sides = end.max(ALERT_SIDES);
    label(title)
        .font(Font::HEADING)
        .ellipsize()
        .align(Align::Center, Align::Center)
        .margin(Insets {
            left: sides,
            right: sides,
            ..Insets::default()
        })
        .into()
}

/// A modal form dialog, from [`form_dialog`]: titled header, content
/// (optionally scrolled via [`Self::max_height`]), Cancel and Confirm buttons
/// at its end, Escape cancellation, and a non-dismissing backdrop scrim.
#[must_use]
pub struct FormDialog<M> {
    sheet: View<M>,
    title: String,
    width: f32,
    max_height: Option<f32>,
    cancel: Option<(String, M)>,
    confirm: Option<(String, Option<M>, bool)>,
    content: View<M>,
    scrim: bool,
}

/// A form dialog titled `title` over `content`. Configure actions with
/// [`FormDialog::cancel`] and [`FormDialog::confirm`] (or
/// [`FormDialog::destructive_confirm`]). Defaults to 420 px wide.
#[track_caller]
pub fn form_dialog<M: Clone>(title: impl Into<String>, content: impl IntoView<M>) -> FormDialog<M> {
    FormDialog {
        sheet: sheet(SHEET_RADIUS, DIALOG_WIDTH, empty()).modal(),
        title: title.into(),
        width: DIALOG_WIDTH,
        max_height: None,
        cancel: None,
        confirm: None,
        content: content.into(),
        scrim: true,
    }
}

impl<M> FormDialog<M> {
    /// Sets the dialog sheet's width in logical pixels (default 420 px).
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into().0;
        self
    }

    /// Scrolls the form content vertically once taller than `max_height`.
    pub fn max_height(mut self, max_height: impl Into<Length>) -> Self {
        self.max_height = Some(max_height.into().0);
        self
    }

    /// Adds the canceling action button (`label`), also triggered by Escape.
    pub fn cancel(mut self, label: impl Into<String>, message: M) -> Self {
        self.cancel = Some((label.into(), message));
        self
    }

    /// Adds the suggested confirm button (`label`), disabled while `message`
    /// is `None`.
    pub fn confirm(mut self, label: impl Into<String>, message: Option<M>) -> Self {
        self.confirm = Some((label.into(), message, false));
        self
    }

    /// Adds a destructive confirm button (`label`), disabled while `message`
    /// is `None`.
    pub fn destructive_confirm(mut self, label: impl Into<String>, message: Option<M>) -> Self {
        self.confirm = Some((label.into(), message, true));
        self
    }

    /// Omits the backdrop scrim behind the dialog sheet.
    pub fn no_scrim(mut self) -> Self {
        self.scrim = false;
        self
    }
}

impl<M: Clone> From<FormDialog<M>> for View<M> {
    fn from(dialog: FormDialog<M>) -> Self {
        let FormDialog {
            sheet,
            title,
            width,
            max_height,
            cancel,
            confirm,
            content,
            scrim,
        } = dialog;
        let mut sheet = apply_width(sheet, width);
        let escaped = cancel.as_ref().map(|(_, msg)| msg.clone());
        let mut buttons: Vec<View<M>> = Vec::new();
        if let Some((text, msg)) = cancel {
            buttons.push(button(text).on_press(msg).key("cancel").into());
        }
        if let Some((text, msg, destructive)) = confirm {
            let styled = if destructive {
                button(text).destructive()
            } else {
                button(text).suggested()
            };
            let btn = match msg {
                Some(pressed) => styled.on_press(pressed),
                // A button still, though it does nothing yet.
                None => styled.enabled(false).opacity(DISABLED).role(Role::Button),
            }
            .key("confirm");
            buttons.push(btn.into());
        }
        let header = crate::overlay![heading(title.clone(), ALERT_SIDES)]
            .min_size(0.0, DIALOG_HEADER)
            .window_handle()
            .key("header");
        let bottom_corner = if buttons.is_empty() {
            crate::view::CornerClearance::Scaled(SHEET_RADIUS)
        } else {
            crate::view::CornerClearance::None
        };
        let content: View<M> = match max_height {
            Some(most) => scroll(Axis::Down, content)
                .bar_ends_with_corners(
                    (0.0, crate::view::CornerClearance::None),
                    (0.0, bottom_corner),
                )
                .max_content_size(most)
                .into(),
            None => content,
        };
        let answers = (!buttons.is_empty()).then(|| {
            crate::row(buttons)
                .spacing(ANSWER_SPACING)
                .align(Align::End, Align::Center)
                .margin(Insets {
                    top: 0.0,
                    right: ALERT_SIDES,
                    bottom: ALERT_SIDES,
                    left: ALERT_SIDES,
                })
                .key("answers")
        });
        sheet.kind = Kind::Overlay(vec![
            crate::column![header, content.expand().key("content"), ..answers].into(),
        ]);
        let access = sheet.handlers.access_mut();
        access.role.get_or_insert(Role::Dialog);
        access.name.get_or_insert(title);
        let sheet = match escaped {
            Some(msg) => sheet.shortcut("Escape", msg),
            None => sheet,
        };
        wrap_scrim(sheet, scrim, None)
    }
}

impl<M: Clone> IntoView<M> for FormDialog<M> {}

impl<M: Clone> Widget for FormDialog<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            sheet: change(self.sheet),
            ..self
        }
    }
}

/// A non-dismissible modal progress sheet, from [`busy_dialog`], showing a
/// spinner and status text, with an optional cancel button.
#[must_use]
pub struct BusyDialog<M> {
    sheet: View<M>,
    title: String,
    body: String,
    width: f32,
    cancel: Option<(String, M)>,
    scrim: bool,
}

/// A modal busy sheet headed `title` with status `body` and a spinner. Cannot
/// be dismissed by clicking outside or pressing Escape unless
/// [`BusyDialog::cancel`] is set.
#[track_caller]
pub fn busy_dialog<M: Clone>(title: impl Into<String>, body: impl Into<String>) -> BusyDialog<M> {
    BusyDialog {
        sheet: sheet(SHEET_RADIUS, BUSY_WIDTH, empty()).modal(),
        title: title.into(),
        body: body.into(),
        width: BUSY_WIDTH,
        cancel: None,
        scrim: true,
    }
}

impl<M> BusyDialog<M> {
    /// Sets the dialog sheet's width in logical pixels (default 360 px).
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into().0;
        self
    }

    /// Offers a cancel button (`label`), also triggered by Escape.
    pub fn cancel(mut self, label: impl Into<String>, message: M) -> Self {
        self.cancel = Some((label.into(), message));
        self
    }

    /// Omits the backdrop scrim behind the dialog sheet.
    pub fn no_scrim(mut self) -> Self {
        self.scrim = false;
        self
    }
}

impl<M: Clone> From<BusyDialog<M>> for View<M> {
    fn from(dialog: BusyDialog<M>) -> Self {
        let BusyDialog {
            sheet,
            title,
            body,
            width,
            cancel,
            scrim,
        } = dialog;
        let mut sheet = apply_width(sheet, width);
        let escaped = cancel.as_ref().map(|(_, msg)| msg.clone());
        let mut parts: Vec<View<M>> = vec![
            spinner()
                .min_size(32.0, 32.0)
                .align(Align::Center, Align::Center),
        ];
        if !title.is_empty() {
            parts.push(
                label(title.clone())
                    .font(Font::TITLE)
                    .wrap()
                    .centered()
                    .align(Align::Center, Align::Start)
                    .into(),
            );
        }
        if !body.is_empty() {
            parts.push(
                label(body.clone())
                    .wrap()
                    .centered()
                    .opacity(meridian_style::DIM)
                    .align(Align::Center, Align::Start)
                    .into(),
            );
        }
        if let Some((text, msg)) = cancel {
            parts.push(
                button(text)
                    .on_press(msg)
                    .align(Align::Center, Align::Start)
                    .margin(Insets {
                        top: 8.0,
                        ..Insets::default()
                    })
                    .key("cancel")
                    .into(),
            );
        }
        sheet.kind = Kind::Overlay(vec![
            column(parts)
                .spacing(12.0)
                .margin(Insets::all(ALERT_SIDES))
                .into(),
        ]);
        let access = sheet.handlers.access_mut();
        access.role.get_or_insert(Role::Dialog);
        access.name.get_or_insert(title);
        access.description.get_or_insert(body);
        let sheet = match escaped {
            Some(msg) => sheet.shortcut("Escape", msg),
            None => sheet,
        };
        wrap_scrim(sheet, scrim, None)
    }
}

impl<M: Clone> IntoView<M> for BusyDialog<M> {}

impl<M: Clone> Widget for BusyDialog<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            sheet: change(self.sheet),
            ..self
        }
    }
}

/// An alert, from [`alert`]: its heading over its body, a view under
/// them if it has one, then its answers side by side, each telling its
/// message.
#[must_use]
pub struct Alert<M> {
    sheet: View<M>,
    heading: String,
    body: String,
    content: Option<View<M>>,
    answers: Vec<(String, Answer, M)>,
    escape: Option<M>,
    scrim: bool,
}

/// An alert headed `heading`, with no answers yet.
#[doc(alias = "confirm_dialog")]
#[doc(alias = "message_dialog")]
#[track_caller]
pub fn alert<M>(heading: impl Into<String>) -> Alert<M> {
    Alert {
        sheet: sheet(ALERT_RADIUS, ALERT_WIDTH, empty()).modal(),
        heading: heading.into(),
        body: String::new(),
        content: None,
        answers: Vec::new(),
        escape: None,
        scrim: true,
    }
}

impl<M> Alert<M> {
    /// What it says under its heading; none while empty.
    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    /// A view under its body, such as a field to fill in.
    pub fn content(mut self, content: impl IntoView<M>) -> Self {
        self.content = Some(content.into());
        self
    }

    /// An answer labeled `label` after those it has, telling `answered`.
    pub fn answer(mut self, label: impl Into<String>, look: Answer, answered: M) -> Self {
        self.answers.push((label.into(), look, answered));
        self
    }

    /// `answers` after those it has, each its label, look and message.
    pub fn answers(
        mut self,
        answers: impl IntoIterator<Item = (impl Into<String>, Answer, M)>,
    ) -> Self {
        self.answers.extend(
            answers
                .into_iter()
                .map(|(text, look, msg)| (text.into(), look, msg)),
        );
        self
    }

    /// Message sent when Escape is pressed; defaults to the first plain answer
    /// (or the sole non-destructive answer).
    pub fn escape(mut self, message: M) -> Self {
        self.escape = Some(message);
        self
    }

    /// Omits the backdrop scrim behind the alert sheet.
    pub fn no_scrim(mut self) -> Self {
        self.scrim = false;
        self
    }
}

fn alert_escape_message<M: Clone>(escape: Option<M>, answers: &[(String, Answer, M)]) -> Option<M> {
    escape
        .or_else(|| {
            answers
                .iter()
                .find(|(_, look, _)| matches!(look, Answer::Plain))
                .map(|(_, _, msg)| msg.clone())
        })
        .or_else(|| {
            (answers.len() == 1 && !matches!(answers[0].1, Answer::Destructive))
                .then(|| answers[0].2.clone())
        })
}

fn alert_answer_button<M: Clone>(
    at: usize,
    (text, look, pressed): (String, Answer, M),
    along_bottom: bool,
) -> crate::button::Button<M> {
    let button = button(text).large();
    let button = match look {
        Answer::Plain => button,
        Answer::Suggested => button.suggested(),
        Answer::Destructive if along_bottom => button.foreground(paint::DESTRUCTIVE_TEXT),
        Answer::Destructive => button.destructive(),
    };
    let button = if along_bottom {
        button
            .min_size(0.0, BOTTOM_ANSWER)
            .radius(meridian_style::control_radius(BOTTOM_ANSWER))
    } else {
        button
    }
    .on_press(pressed)
    .expand_width()
    .key(("answer", at));
    if at == 0 {
        button.focus_on_show()
    } else {
        button
    }
}

impl<M: Clone> From<Alert<M>> for View<M> {
    fn from(alert: Alert<M>) -> Self {
        let Alert {
            mut sheet,
            heading,
            body,
            content,
            answers,
            escape,
            scrim,
        } = alert;
        let escaped = alert_escape_message(escape, &answers);
        let access = sheet.handlers.access_mut();
        access.role.get_or_insert(Role::AlertDialog);
        access.name.get_or_insert(heading.clone());
        access.description.get_or_insert(body.clone());
        let mut message: Vec<View<M>> = Vec::new();
        if !heading.is_empty() {
            message.push(
                label(heading)
                    .font(Font::TITLE)
                    .wrap()
                    .centered()
                    .key("heading")
                    .into(),
            );
        }
        if !body.is_empty() {
            message.push(label(body).wrap().centered().key("body").into());
        }
        if let Some(content) = content {
            message.push(content.margin(Insets {
                top: 8.0,
                ..Insets::default()
            }));
        }
        let message = column(message).spacing(10.0).margin(Insets {
            top: ALERT_TOP,
            right: ALERT_SIDES,
            bottom: 9.0,
            left: ALERT_SIDES,
        });
        let beside = row(answers
            .iter()
            .cloned()
            .enumerate()
            .map(|(at, said)| alert_answer_button(at, said, false)))
        .homogeneous()
        .spacing(ANSWER_SPACING);
        let stacked = column(
            answers
                .into_iter()
                .enumerate()
                .map(|(at, said)| alert_answer_button(at, said, true)),
        )
        .spacing(BOTTOM_ANSWER_SPACING);
        let answers = responsive(ALERT_WIDTH + 2.0 * DIALOG_ROOM, stacked, beside).margin(Insets {
            top: 12.0,
            right: ALERT_SIDES,
            bottom: ALERT_SIDES,
            left: ALERT_SIDES,
        });
        sheet.kind = Kind::Overlay(vec![
            crate::column![message.key("message"), answers.key("answers")].into(),
        ]);
        let sheet = match escaped {
            Some(msg) => sheet.shortcut("Escape", msg),
            None => sheet,
        };
        wrap_scrim(sheet, scrim, None)
    }
}

impl<M: Clone> IntoView<M> for Alert<M> {}

impl<M: Clone> Widget for Alert<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            sheet: change(self.sheet),
            ..self
        }
    }
}

/// A toast, from [`toast`]: what it tells along the bottom of the window,
/// with a button doing something about it if it has one, and a button
/// closing it.
#[must_use]
pub struct Toast<M> {
    bar: View<M>,
    text: String,
    action: Option<(String, Sink<M>)>,
    dismissed: Sink<M>,
    timeout: Option<Duration>,
}

/// A toast along the bottom of the window telling `text`, closed by its
/// button telling `dismissed`.
///
/// Inside an [`App`](crate::App), prefer [`Sender::toast`](crate::Sender::toast)
/// for ephemeral notifications. When placing a declarative `toast(...)`
/// directly in a view with [`Toast::timeout`], chain `.key(generation)` so
/// repeating the same message text restarts the dismissal timer.
#[track_caller]
pub fn toast<M>(text: impl Into<String>, dismissed: M) -> Toast<M> {
    toast_sink(text, Sink::Tell(dismissed))
}

#[track_caller]
pub(crate) fn toast_sink<M>(text: impl Into<String>, dismissed: Sink<M>) -> Toast<M> {
    toast_sink_at(text, dismissed, TOAST_BOTTOM)
}

#[track_caller]
pub(crate) fn toast_sink_at<M>(
    text: impl Into<String>,
    dismissed: Sink<M>,
    bottom: f32,
) -> Toast<M> {
    Toast {
        bar: overlay(Vec::<View<M>>::new())
            .min_size(0.0, TOAST)
            .radius(meridian_style::control_radius(TOAST))
            .part(Tier::Menu)
            .align(Align::Center, Align::End)
            .margin(Insets {
                top: TOAST_SIDES,
                right: TOAST_SIDES,
                bottom,
                left: TOAST_SIDES,
            })
            .slide_fade_transition(Spring::SWIFT, 0.0, 16.0)
            .into(),
        text: text.into(),
        action: None,
        dismissed,
        timeout: None,
    }
}

impl<M> Toast<M> {
    /// A button labeled `label` before its close button, telling
    /// `pressed`.
    pub fn action(mut self, label: impl Into<String>, pressed: M) -> Self {
        self.action = Some((label.into(), Sink::Tell(pressed)));
        self
    }

    pub(crate) fn action_sink(mut self, label: impl Into<String>, pressed: Sink<M>) -> Self {
        self.action = Some((label.into(), pressed));
        self
    }

    /// Closes it too once it has shown for `after`, telling `dismissed`.
    /// The pointer or a finger on it holds it, and it waits all of `after`
    /// again once they leave; another text shown in it starts the wait
    /// again too.
    pub fn timeout(mut self, after: Duration) -> Self {
        self.timeout = Some(after);
        self
    }
}

impl<M: Clone> From<Toast<M>> for View<M> {
    fn from(toast: Toast<M>) -> Self {
        let Toast {
            mut bar,
            text,
            action,
            dismissed,
            timeout,
        } = toast;
        if let Some(after) = timeout {
            bar = dismissed.clone().attach_expires(bar, after);
            bar.key.get_or_insert(Key::of(&text));
        }
        let close = crate::window_buttons::close_button_sink(dismissed).key("close");
        let action = action.map(|(text, pressed)| {
            pressed.attach_press(
                crate::overlay![
                    label(text)
                        .font(Font::HEADING)
                        .align(Align::Center, Align::Center)
                        .margin(Insets {
                            left: 10.0,
                            right: 10.0,
                            ..Insets::default()
                        })
                ]
                .min_size(0.0, 28.0)
                .radius(crate::button::SMALL_RADIUS)
                .hover_background(Paint::Foreground(0.15))
                .pressed_background(Paint::Foreground(0.3))
                .color_transition(Spring::QUICK)
                .key("action")
                .into(),
            )
        });
        let content = crate::row![
            label(text)
                .wrap()
                .align(Align::Start, Align::Center)
                .expand_width()
                .margin(Insets {
                    left: 6.0,
                    right: 6.0,
                    ..Insets::default()
                }),
            ..action,
            close,
        ]
        .spacing(6.0)
        .margin(Insets {
            top: 6.0,
            right: 6.0,
            bottom: 6.0,
            left: 12.0,
        });
        bar.kind = Kind::Overlay(vec![content.into()]);
        bar
    }
}

impl<M: Clone> IntoView<M> for Toast<M> {}

impl<M: Clone> Widget for Toast<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            bar: change(self.bar),
            ..self
        }
    }
}

/// `color` as `#rrggbb`.
pub fn hex(color: u32) -> String {
    format!("#{:06x}", color & 0x00ff_ffff)
}

/// A color written `#rrggbb` or `rrggbb`.
pub fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    (digits.len() == 6)
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

/// `color`, `0xrrggbb`, as 0..1 RGBA.
pub fn color_of(color: u32) -> [f32; 4] {
    let [_, red, green, blue] = color.to_be_bytes();
    let channel = |value: u8| f32::from(value) / 255.0;
    [channel(red), channel(green), channel(blue), 1.0]
}

/// A dialog titled `title` offering the palette's colors and one typed,
/// `text` as typed so far; the one `chosen` ticked. A color pressed, or
/// one typed and entered, tells `picked`.
#[track_caller]
pub fn color_chooser<M: Clone + 'static>(
    title: impl Into<String>,
    chosen: Option<u32>,
    text: &str,
    edited: impl Fn(String) -> M + 'static,
    picked: impl Fn(u32) -> M,
    close: M,
) -> View<M> {
    let swatches = PALETTE.iter().enumerate().flat_map(|(column, shades)| {
        let picked = &picked;
        shades.iter().enumerate().map(move |(at, &color)| {
            let tick = (chosen == Some(color)).then(|| {
                let light = color_of(color)[..3].iter().sum::<f32>() > 2.0;
                icon("object-select-symbolic", 16.0)
                    .foreground(if light {
                        [0.0, 0.0, 0.0, 0.8]
                    } else {
                        [1.0, 1.0, 1.0, 1.0]
                    })
                    .fade_transition(Spring::QUICK)
                    .align(Align::Center, Align::Center)
            });
            overlay(tick)
                .min_size(SWATCH, SWATCH)
                .radius(meridian_style::control_radius(SWATCH))
                .background(color_of(color))
                .border(1.0, Paint::Foreground(0.15))
                .press_scale()
                .tooltip(hex(color))
                .on_press(picked(color))
                .role(Role::RadioButton)
                .toggled(chosen == Some(color))
                .cell(column, at, 1, 1)
                .key(color)
        })
    });
    let typed = parse_hex(text);
    let field = crate::overlay![
        entry(text)
            .placeholder("#rrggbb")
            .on_input(edited)
            .align(Align::Fill, Align::Center)
            .margin(Insets::x(crate::rows::SPIN_BUTTON_TEXT))
    ]
    .min_size(0.0, 34.0)
    .radius(crate::button::REGULAR_RADIUS)
    .clip()
    .background(Paint::Foreground(0.1))
    .focus_within()
    .expand_width()
    .key("field");
    let preview = empty()
        .min_size(34.0, 34.0)
        .radius(crate::button::REGULAR_RADIUS)
        .background(typed.map_or([0.0; 4], color_of))
        .border(1.0, Paint::Foreground(0.15))
        .color_transition(Spring::QUICK)
        .key("preview");
    let entered = typed.map(&picked);
    let custom = crate::row![preview, field]
        .spacing(6.0)
        .on_key(move |keystroke| {
            (keystroke.pressed && matches!(keystroke.keysym, Keysym::Return | Keysym::KP_Enter))
                .then(|| entered.clone())
                .flatten()
        });
    let content = crate::column![
        grid(swatches)
            .spacing(SWATCH_SPACING)
            .align(Align::Center, Align::Start)
            .key("palette"),
        custom.key("custom"),
    ]
    .spacing(18.0)
    .margin(Insets {
        top: 6.0,
        right: 18.0,
        bottom: 18.0,
        left: 18.0,
    });
    let columns = PALETTE.len() as f32;
    let width = columns * SWATCH + (columns - 1.0) * SWATCH_SPACING + 2.0 * 18.0;
    dialog(title, close, content).width(width).into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum BannerTone {
    #[default]
    Accent,
    Success,
    Warning,
    Error,
}

/// A banner, from [`banner`]: a message that stays above a page's content
/// while what it tells is so, as that the app is offline, with an optional
/// action button and close button.
#[must_use]
pub struct Banner<M> {
    bar: View<M>,
    text: String,
    tone: BannerTone,
    action: Option<(String, M)>,
    dismiss: Option<M>,
}

/// A banner telling `text` above a page's content.
#[doc(alias = "notice")]
#[track_caller]
pub fn banner<M>(text: impl Into<String>) -> Banner<M> {
    Banner {
        bar: overlay(Vec::<View<M>>::new())
            .min_size(0.0, BANNER_HEIGHT)
            .radius(meridian_style::control_radius(BANNER_HEIGHT))
            .clip()
            .animate(Spring::SWIFT)
            .collapse_transition()
            .role(Role::Group)
            .into(),
        text: text.into(),
        tone: BannerTone::Accent,
        action: None,
        dismiss: None,
    }
}

impl<M> Banner<M> {
    /// A button labeled `label` at its end, telling `pressed`.
    pub fn action(mut self, label: impl Into<String>, pressed: M) -> Self {
        self.action = Some((label.into(), pressed));
        self
    }

    /// Adds a close button at the banner's end, sending `dismissed`.
    pub fn on_dismiss(mut self, dismissed: M) -> Self {
        self.dismiss = Some(dismissed);
        self
    }

    /// Tints the banner in the success color.
    pub fn success(mut self) -> Self {
        self.tone = BannerTone::Success;
        self
    }

    /// Tints the banner in the warning color.
    pub fn warning(mut self) -> Self {
        self.tone = BannerTone::Warning;
        self
    }

    /// Tints the banner in the error color.
    pub fn error(mut self) -> Self {
        self.tone = BannerTone::Error;
        self
    }
}

impl<M> From<Banner<M>> for View<M> {
    fn from(banner: Banner<M>) -> Self {
        let Banner {
            mut bar,
            text,
            tone,
            action,
            dismiss,
        } = banner;
        if bar.look.fill.is_none() {
            let tint = match tone {
                BannerTone::Accent => crate::paint::ACCENT.opacity(0.2),
                BannerTone::Success => crate::paint::SUCCESS.opacity(0.2),
                BannerTone::Warning => crate::paint::WARNING.opacity(0.22),
                BannerTone::Error => crate::paint::ERROR.opacity(0.2),
            };
            bar = bar.background(tint);
        }
        let content = crate::row![
            label(text)
                .wrap()
                .align(Align::Start, Align::Center)
                .expand_width(),
            ..action.map(|(text, pressed)| {
                button(text)
                    .on_press(pressed)
                    .align(Align::End, Align::Center)
                    .key("action")
            }),
            ..dismiss.map(|dismissed| {
                icon_button("window-close-symbolic", crate::i18n::tr!("close"))
                    .flat()
                    .small()
                    .on_press(dismissed)
                    .align(Align::End, Align::Center)
                    .key("dismiss")
            }),
        ]
        .spacing(12.0)
        .margin(Insets {
            top: 8.0,
            right: 8.0,
            bottom: 8.0,
            left: 16.0,
        });
        bar.kind = Kind::Overlay(vec![content.into()]);
        bar
    }
}

impl<M> IntoView<M> for Banner<M> {}

impl<M> Widget for Banner<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            bar: change(self.bar),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use meridian_canvas::{Edit, NodeData};
    use meridian_style::{Choices, Scheme, Style};

    use crate::{draw::drawn_edits, view::View};

    fn keyed<M>(
        node: &crate::tree::Node<M>,
        key: crate::view::Key,
    ) -> Option<&crate::tree::Node<M>> {
        if node.key == Some(key) {
            return Some(node);
        }
        node.children.iter().find_map(|child| keyed(child, key))
    }

    #[test]
    fn a_dialog_casts_a_dialog_s_shadow_its_header_moving_the_window_its_title_centred() {
        let style = Style::new(Choices {
            scheme: Scheme::Dark,
            glass: false,
            shadows: true,
            ..Choices::default()
        });
        let dialog: View<()> = super::dialog("Properties", (), crate::view::empty())
            .width(400.0)
            .no_scrim()
            .into();
        let edits = drawn_edits(dialog.styled_in(&style), 600.0, 400.0);
        let shadow = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Shadow(shadow),
                ..
            } => Some(shadow),
            _ => None,
        });
        assert_eq!(
            shadow.map(|shadow| shadow.blur),
            Some(style.shadows.dialog.blur)
        );

        let mut node = crate::tree::Node::new(
            super::dialog("Properties", (), crate::view::empty())
                .width(400.0)
                .no_scrim()
                .into(),
        );
        node.allocate(
            crate::tree::Place {
                x: 0.0,
                y: 0.0,
                width: 600.0,
                height: 400.0,
            },
            &mut meridian_text::Typesetter::default(),
        );
        let header = keyed(&node, crate::view::Key::of("header")).expect("the header");
        assert!(
            header.handlers.get().is_some_and(|h| h.moves_window),
            "the header moves the window"
        );
        let title = &header.children[0].place;
        let middle = header.place.x + header.place.width / 2.0;
        assert!(
            (title.x + title.width / 2.0 - middle).abs() < 1.0,
            "the title at {title:?} in the middle of {:?}",
            header.place
        );
    }

    #[test]
    fn a_dialog_that_is_the_whole_of_its_window_fills_it_and_one_over_a_window_lies_along_its_bottom()
     {
        use crate::WidgetLayout;
        // On a surface as large as it asks for, as a window sized to its
        // view is.
        let laid = |dialog: View<()>| {
            let mut typesetter = meridian_text::Typesetter::default();
            let mut node = crate::tree::Node::new(dialog);
            let height = node
                .measure(crate::Axis::Down, Some(400.0), &mut typesetter)
                .1;
            let whole = crate::tree::Place {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height,
            };
            node.allocate_root(whole, &mut typesetter);
            (whole, node.place)
        };
        let (_, over) = laid(
            super::dialog("Rename", (), crate::view::empty())
                .width(400.0)
                .no_scrim()
                .into(),
        );
        assert_eq!(
            (over.x, over.width),
            (super::BOTTOM_INSET, 400.0 - 2.0 * super::BOTTOM_INSET),
            "along the bottom: {over:?}"
        );
        let (whole, card) = laid(
            super::dialog("Rename", (), crate::view::empty())
                .width(400.0)
                .whole_window()
                .into(),
        );
        assert_eq!(card, whole);
    }

    #[test]
    fn a_toast_floats_in_the_shade_and_shadow_of_a_pill() {
        let style = Style::new(Choices {
            scheme: Scheme::Dark,
            app: true,
            shadows: true,
            ..Choices::default()
        });
        let toast: View<()> = super::toast("Saved", ()).into();
        let edits = drawn_edits(toast.styled_in(&style), 300.0, 100.0);
        let nodes: Vec<&NodeData> = edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Node { node, .. } => Some(node),
                _ => None,
            })
            .collect();
        let fill = nodes.iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle),
            _ => None,
        });
        assert_eq!(fill.map(|fill| fill.color), Some(style.sidebar.background));
        let shadow = nodes.iter().find_map(|node| match node {
            NodeData::Shadow(shadow) => Some(shadow),
            _ => None,
        });
        let shadow = shadow.expect("a shadow");
        assert_eq!(
            (shadow.offset.y, shadow.blur, shadow.color),
            (
                style.shadows.bar.y,
                style.shadows.bar.blur,
                style.shadows.bar.color
            )
        );
    }

    #[test]
    fn dialog_form_and_busy_builders_bundle_scrim_and_support_max_height() {
        let plain: View<()> = super::dialog("Info", (), crate::view::label("Details"))
            .max_height(200.0)
            .into();
        let node = crate::tree::Node::new(plain);
        assert_eq!(node.children.len(), 2, "scrim + sheet");

        let form: View<()> = super::form_dialog("Edit", crate::view::label("Field"))
            .max_height(240.0)
            .cancel("Cancel", ())
            .destructive_confirm("Delete", Some(()))
            .into();
        let form_node = crate::tree::Node::new(form);
        assert_eq!(form_node.children.len(), 2, "form bundles scrim + sheet");

        let busy: View<()> = super::busy_dialog("Working", "Please wait...").into();
        let busy_node = crate::tree::Node::new(busy);
        assert_eq!(busy_node.children.len(), 2, "busy bundles scrim + sheet");
    }

    #[test]
    fn alert_escape_triggers_plain_cancel_answer() {
        use crate::{Keystroke, Keysym, Modifiers, focus::Focus};
        let send_escape = |view: View<u8>| {
            let mut root = crate::tree::Node::new(view);
            let mut typesetter = meridian_text::Typesetter::default();
            root.allocate_root(
                crate::tree::Place {
                    x: 0.0,
                    y: 0.0,
                    width: 600.0,
                    height: 400.0,
                },
                &mut typesetter,
            );
            let mut focus = Focus::default();
            focus.keyboard(true);
            focus.mark(&mut root);
            let escape = Keystroke {
                keysym: Keysym::Escape,
                plain: Keysym::Escape,
                latin_keysym: Some(Keysym::Escape),
                keycode: 9,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::default(),
                text: String::new(),
            };
            let mut told = Vec::new();
            focus.key(&mut root, &escape, &mut typesetter, &mut told);
            told
        };

        let default_cancel = super::alert("Delete?")
            .answer("Cancel", super::Answer::Plain, 1)
            .answer("Delete", super::Answer::Destructive, 2)
            .into();
        assert_eq!(send_escape(default_cancel), [1]);

        let custom = super::alert("Confirm")
            .answer("Delete", super::Answer::Destructive, 2)
            .escape(9)
            .into();
        assert_eq!(send_escape(custom), [9]);

        let destructive_only = super::alert("Erase")
            .answer("Erase", super::Answer::Destructive, 2)
            .into();
        assert!(
            send_escape(destructive_only).is_empty(),
            "Escape must not fire a destructive answer"
        );
    }

    #[test]
    fn bottom_alert_answers_scale_proportionally_and_stay_squircles_at_largest() {
        let answer_radius = |corner_scale, simple_corners| {
            let style = Style::new(Choices {
                corner_scale,
                simple_corners,
                ..Choices::default()
            });
            let view: View<u8> = super::alert("Delete?")
                .answer("Cancel", super::Answer::Plain, 1)
                .into();
            let node = crate::draw::drawn(view.styled_in(&style), 360.0, 600.0);
            let answer = keyed(&node, crate::view::Key::of(("answer", 0usize)))
                .expect("bottom answer button");
            answer
                .look
                .drawn_radii(answer.place.width, answer.place.height)[0]
        };

        assert!(
            (answer_radius(1.0, false) - meridian_style::control_radius(super::BOTTOM_ANSWER))
                .abs()
                < 1e-4
        );
        assert!(
            (answer_radius(2.0, false) - (super::BOTTOM_ANSWER / 2.0) / meridian_style::CONTINUOUS)
                .abs()
                < 1e-4
        );
        assert!((answer_radius(2.0, true) - super::BOTTOM_ANSWER / 2.0).abs() < 1e-4);
    }

    #[test]
    fn bottom_sheet_inset_and_corners_follow_window_across_corner_presets() {
        use crate::WidgetLayout;
        use meridian_style::CONTINUOUS;

        for (scale, simple, expected_inset) in [
            (0.0, false, 3.0),
            (0.5, false, 3.0),
            (1.0, false, 5.0),
            (1.5, false, 8.0),
            (2.0, false, 10.0),
            (2.0, true, 10.0),
        ] {
            let style = Style::new(Choices {
                corner_scale: scale,
                simple_corners: simple,
                ..Choices::default()
            });
            let view: View<()> =
                super::dialog("Rename", (), crate::view::empty().min_size(0.0, 160.0))
                    .width(400.0)
                    .no_scrim()
                    .into();
            let mut node = crate::tree::Node::new(view.styled_in(&style));
            let mut typesetter = meridian_text::Typesetter::default();
            node.allocate_root(
                crate::tree::Place {
                    x: 0.0,
                    y: 0.0,
                    width: 360.0,
                    height: 600.0,
                },
                &mut typesetter,
            );
            assert!(
                (node.place.x - expected_inset).abs() < 0.01
                    && (node.place.width - (360.0 - 2.0 * expected_inset)).abs() < 0.01
                    && (600.0 - (node.place.y + node.place.height) - expected_inset).abs() < 0.01,
                "scale={scale}: bottom sheet place {:?}",
                node.place
            );
            let divisor = if simple { 1.0 } else { CONTINUOUS };
            let expected_radius =
                (meridian_style::WINDOW_RADIUS * scale - expected_inset / divisor).max(0.0);
            let drawn = node.look.drawn_radii(node.place.width, node.place.height)[0];
            assert!(
                (drawn - expected_radius).abs() < 1e-4,
                "scale={scale} simple={simple}: drawn={drawn} expected={expected_radius}"
            );
        }
    }

    #[test]
    fn dialog_close_button_is_equidistant_from_top_and_right_and_scroll_clears_sheet_corner() {
        use crate::WidgetLayout;

        let style = Style::new(Choices {
            corner_scale: 2.0,
            ..Choices::default()
        });
        let view: View<()> =
            super::dialog("Details", (), crate::view::empty().min_size(0.0, 600.0))
                .max_height(200.0)
                .no_scrim()
                .into();
        let node = crate::draw::drawn(view.styled_in(&style), 600.0, 500.0);
        let header = keyed(&node, crate::view::Key::of("header")).expect("header");
        let close = keyed(header, crate::view::Key::of("close")).expect("close");
        let top_gap = close.place.y;
        let right_gap = header.place.width - (close.place.x + close.place.width);
        assert!(
            (top_gap - right_gap).abs() < 0.01,
            "close button gaps top={top_gap} right={right_gap}"
        );

        let scrolled = crate::draw::find_scroll(&node).expect("scrolled dialog content");
        assert!(
            (scrolled.bar_ends.1 - super::SHEET_RADIUS * 2.0).abs() < 1e-4,
            "dialog scrollbar end should clear scaled sheet corner: {:?}",
            scrolled.bar_ends
        );
    }

    fn click_surface<M: Clone>(
        fingers: &mut crate::input::Fingers,
        root: &mut crate::tree::Node<M>,
        (x, y): (f32, f32),
    ) -> Vec<M> {
        let now = std::time::Instant::now();
        let mut told = Vec::new();
        for input in [
            crate::seat::Input::Down {
                by: crate::Finger::Pointer,
                x,
                y,
                keys: crate::view::Modifiers::default(),
            },
            crate::seat::Input::Up {
                by: crate::Finger::Pointer,
            },
        ] {
            fingers.take(root, &input, now, now, &mut told, &mut Vec::new());
        }
        told
    }

    fn center_of<M>(root: &crate::tree::Node<M>, name: &'static str) -> (f32, f32) {
        let id = keyed(root, crate::view::Key::of(name))
            .and_then(crate::input::id_of)
            .expect("keyed node");
        let (node, frame) =
            crate::input::find(root, id, crate::input::Frame::SURFACE).expect("framed node");
        (
            frame.x + node.place.width / 2.0,
            frame.y + node.place.height / 2.0,
        )
    }

    #[test]
    fn lightbox_chrome_pills_absorb_presses_while_exposed_scrim_dismisses() {
        use meridian_style::Tier;

        use crate::{
            Align, Insets, Widget, WidgetInput, WidgetLayout, WidgetLook, capsule, icon_button,
            input::Fingers,
            pill,
            view::{WidgetMaterial, empty, label},
        };

        #[derive(Debug, Clone, PartialEq, Eq)]
        enum Event {
            CloseScrim,
            CloseButton,
            Play,
        }

        let style = Style::new(Choices::default());
        let top = crate::row![
            crate::overlay![
                pill(label("photo.jpg"), Insets::xy(12.0, 0.0))
                    .align(Align::Start, Align::Center)
                    .key("title-pill")
            ]
            .expand_width(),
            capsule([icon_button("window-close-symbolic", "Close")
                .small()
                .flat()
                .on_press(Event::CloseButton)
                .key("close-btn")])
            .key("close-pill"),
        ]
        .spacing(8.0)
        .align(Align::Fill, Align::Center)
        .margin(Insets::xy(12.0, 10.0));

        let bottom = crate::overlay![
            crate::row![
                icon_button("media-playback-start-symbolic", "Play")
                    .flat()
                    .on_press(Event::Play)
                    .key("play-btn"),
                label("0:04").key("duration"),
            ]
            .spacing(10.0)
            .align(Align::Fill, Align::Center)
            .margin(Insets::xy(12.0, 6.0))
        ]
        .part(Tier::Menu)
        .radius(14.0)
        .clamp(280.0, 280.0)
        .align(Align::Fill, Align::End)
        .margin(Insets::xy(16.0, 16.0))
        .key("controls-pill");

        let view: View<Event> = super::lightbox(
            empty()
                .min_size(120.0, 80.0)
                .align(Align::Center, Align::Center),
            Event::CloseScrim,
        )
        .top(top)
        .bottom(bottom)
        .into();
        let mut root = crate::draw::drawn(view.styled_in(&style), 600.0, 400.0);
        let mut fingers = Fingers::default();

        let title_pt = center_of(&root, "title-pill");
        let duration_pt = center_of(&root, "duration");
        let play_pt = center_of(&root, "play-btn");
        let close_pt = center_of(&root, "close-btn");
        assert_eq!(click_surface(&mut fingers, &mut root, title_pt), []);
        assert_eq!(click_surface(&mut fingers, &mut root, duration_pt), []);
        assert_eq!(
            click_surface(&mut fingers, &mut root, play_pt),
            [Event::Play]
        );
        assert_eq!(
            click_surface(&mut fingers, &mut root, close_pt),
            [Event::CloseButton]
        );
        assert_eq!(
            click_surface(&mut fingers, &mut root, (300.0, title_pt.1)),
            [Event::CloseScrim]
        );
        assert_eq!(
            click_surface(&mut fingers, &mut root, (20.0, duration_pt.1)),
            [Event::CloseScrim]
        );
    }

    struct SheetSurface {
        place: crate::tree::Place,
        has_glass: bool,
        fill: Option<[f32; 4]>,
        shadow: Option<(f32, f32, [f32; 4])>,
    }

    fn render_sheet_surface(style: &Style, surface_width: f32) -> SheetSurface {
        let view: View<()> = super::dialog("Preferences", (), crate::view::empty())
            .width(400.0)
            .no_scrim()
            .into();
        let mut node = crate::tree::Node::new(view.styled_in(style));
        let mut typesetter = meridian_text::Typesetter::default();
        let place = crate::tree::Place {
            x: 0.0,
            y: 0.0,
            width: surface_width,
            height: 600.0,
        };
        node.allocate_root(place, &mut typesetter);
        let mut edits = Vec::new();
        crate::draw::drawn_with(
            &mut node,
            &mut typesetter,
            &mut crate::draw::Ids::default(),
            &mut edits,
        );
        let has_glass = edits.iter().any(|edit| {
            matches!(
                edit,
                Edit::Node {
                    node: NodeData::Glass(_),
                    ..
                }
            )
        });
        let fill = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Rectangle(rect),
                ..
            } => Some(rect.color),
            _ => None,
        });
        let shadow = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Shadow(shadow),
                ..
            } => Some((shadow.offset.y, shadow.blur, shadow.color)),
            _ => None,
        });
        SheetSurface {
            place: node.place,
            has_glass,
            fill,
            shadow,
        }
    }

    #[test]
    fn narrow_dialog_sheet_uses_opaque_window_surface_and_shadow() {
        for scheme in [Scheme::Light, Scheme::Dark] {
            for glass in [false, true] {
                for app in [false, true] {
                    let style = Style::new(Choices {
                        scheme,
                        glass,
                        app,
                        shadows: true,
                        ..Choices::default()
                    });
                    let wide = render_sheet_surface(&style, 700.0);
                    let narrow = render_sheet_surface(&style, 360.0);

                    assert!(wide.place.width <= 400.0 + 1e-3 && wide.place.x > 100.0);
                    let inset = crate::app_window::window_inset(style.corner_scale);
                    assert!((narrow.place.x - inset).abs() < 0.01);
                    assert!((narrow.place.width - (360.0 - 2.0 * inset)).abs() < 0.01);
                    assert!(!wide.has_glass && !narrow.has_glass);
                    assert_eq!(wide.fill, Some(style.dialog.background));
                    assert_eq!(narrow.fill, wide.fill);
                    assert_eq!(narrow.shadow, wide.shadow);
                    assert_eq!(
                        narrow.shadow,
                        Some((
                            style.shadows.dialog.y,
                            style.shadows.dialog.blur,
                            style.shadows.dialog.color,
                        ))
                    );
                }
            }
        }
    }
}
