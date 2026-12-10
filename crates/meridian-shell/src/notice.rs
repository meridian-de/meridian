//! One notification as the toolkit draws it, on a banner and in the
//! Control Center's list alike: its icon, the app and how long ago it
//! came, its summary and body, the buttons for what it offers and one to
//! dismiss it. A press on it does what it offers by default; dragged aside
//! far enough it is thrown away. A banner answers one in place where it
//! can be. The newest of an app's heads the menu of its icon while the
//! icon has a dot.

use meridian_locale::tr;
use std::rc::Rc;

use meridian_toolkit::{
    Align, Axis, Drag, DragPhase, Font, Insets, View, WidgetAccess, WidgetInput, WidgetLayout,
    WidgetLook, WidgetMotion, column, entry, icon, label, overlay, paint, picture, row,
    style::{Style, Tier},
    surface::WidgetMaterial,
};

use crate::{
    Shell, apps,
    notifications::{Notice, ago},
};

/// How round one is in a card or a menu, and as a banner of its own, and
/// how far in its content is.
pub const RADIUS: f32 = 10.0;
pub const BANNER_RADIUS: f32 = 18.5;
const PADDING: Insets = Insets {
    top: 12.0,
    right: 10.0,
    bottom: 12.0,
    left: 14.0,
};
const ICON: f32 = 32.0;
const SPACING: f32 = 12.0;
const LINE_SPACING: f32 = 2.0;
const BUTTON_SPACING: f32 = 6.0;
const DISMISS: f32 = 24.0;
const SYMBOL: f32 = 16.0;
pub const PILL: f32 = 28.0;
const ACTION: f32 = 32.0;
const PILL_SIDES: f32 = 12.0;
const SUMMARY_FONT: Font = Font::HEADING;
const BODY_FONT: Font = Font::BODY;
const SMALL_FONT: Font = Font::BODY.size(9.17);
const PILL_FONT: Font = Font::BODY.size(10.0);
const SMALL_OPACITY: f32 = 0.7;
const THROWN: f32 = 1.0 / 3.0;
/// How long a swipe's release velocity is projected forward to decide whether
/// it throws a card away (matching the compositor's 150 ms gesture coast).
const THROW_COAST: f32 = 0.15;
const MENU_HEAD: f32 = 300.0;

/// What is done with a notification drawn.
#[derive(Debug, Clone)]
pub enum Event {
    Dismiss(u32),
    /// What it offers was pressed, by its key; "default" for a press on it.
    Activate(u32, String),
    OpenLink(u32, String),
    Copy(u32, String),
    Dragged(u32, Drag),
    /// Its field for an answer in place asked for.
    Reply(u32),
    /// What its field for an answer holds, as it is edited.
    Answered(u32, String),
    /// That answer sent.
    Send(u32),
}

/// How one is drawn besides what it says: whether its code was copied,
/// how far it is dragged aside, which way it slides out as it goes,
/// whether it is a banner, and its answer in place while it is answered;
/// and whether only a finger moving sideways drags it, as in a list that
/// scrolls down under the finger.
#[derive(Clone, Copy, Default)]
pub struct Shown<'a> {
    pub copied: bool,
    pub dragged: Option<f32>,
    pub going: Option<f32>,
    pub going_velocity: Option<f32>,
    pub banner: bool,
    pub answer: Option<&'a str>,
    pub sideways: bool,
}

/// The newest notification of the app of desktop entry `entry`, dragged
/// `dragged` aside, and how many more it has, for the head of the menu of
/// its icon while that has a dot; what is done with it told through
/// `heard`.
pub fn menu_head<M: 'static>(
    style: &Style,
    shell: &Shell,
    entry: &str,
    dragged: Option<f32>,
    heard: impl Fn(Event) -> M + 'static,
) -> Option<View<M>> {
    if !shell.notifications.has_dot(entry) {
        return None;
    }
    let (newest, more) = shell.notifications.newest_of(entry)?;
    let heard: Rc<dyn Fn(Event) -> M> = Rc::new(heard);
    let shown = Shown {
        dragged,
        sideways: true,
        ..Shown::default()
    };
    let mut rows = vec![view(style, &newest, shown, MENU_HEAD, &heard)];
    if more > 0 {
        let count = u32::try_from(more).unwrap_or(u32::MAX);
        rows.push(
            label(tr!("count-more", count = count))
                .font(SMALL_FONT)
                .opacity(SMALL_OPACITY)
                .align(Align::Start, Align::Center)
                .margin(Insets {
                    left: PADDING.left,
                    ..Insets::default()
                })
                .into(),
        );
    }
    Some(column(rows).spacing(LINE_SPACING * 2.0).into())
}

/// Does what a press on the notification `id` asks: what it offers as
/// `action`, "default" for a press on it. One that offers nothing for a
/// press brings up the app it names, starting it if needed.
pub fn activate(shell: &Shell, id: u32, action: &str) {
    let token = shell.display.activation_token(None);
    let Some(entry) = shell.notifications.activate(id, action, token) else {
        return;
    };
    if let Some(app) = apps::find(&entry) {
        apps::bring_up(shell, &app);
    }
}

/// Does what was done with the notification at the head of an icon's
/// menu, keeping how far it is `dragged` aside; whether the menu closes,
/// the notification opened.
pub fn menu_head_heard(shell: &Shell, heard: Event, dragged: &mut Option<f32>) -> bool {
    let notifications = &shell.notifications;
    match heard {
        Event::Activate(id, action) => {
            activate(shell, id, &action);
            true
        }
        Event::OpenLink(_, link) => {
            apps::open_uri(&link);
            true
        }
        Event::Dismiss(id) => {
            notifications.dismiss(id);
            false
        }
        Event::Copy(_, code) => {
            shell.wayland.copy(&code);
            false
        }
        Event::Dragged(id, drag) => {
            if matches!(drag.phase, DragPhase::Began | DragPhase::Moved) {
                *dragged = Some(drag.dx);
            } else {
                *dragged = None;
                if drag.phase == DragPhase::Ended && thrown(drag.dx, drag.vx, MENU_HEAD) {
                    notifications.dismiss(id);
                }
            }
            false
        }
        // Answered in place only on a banner.
        Event::Reply(_) | Event::Answered(..) | Event::Send(_) => false,
    }
}

/// Whether one `width` wide let go `dx` aside at `vx` px/s is thrown away.
pub fn thrown(dx: f32, vx: f32, width: f32) -> bool {
    let projected = dx + vx * THROW_COAST;
    dx.abs() > width * THROWN || (dx * vx >= 0.0 && projected.abs() > width * THROWN)
}

/// `notice` drawn `width` wide as `shown` says, what is done with it
/// told through `heard`.
pub fn view<M: 'static>(
    _style: &Style,
    notice: &Notice,
    shown: Shown<'_>,
    width: f32,
    heard: &Rc<dyn Fn(Event) -> M>,
) -> View<M> {
    let shown_icon = shown_icon(notice);
    let small = |text: String| label(text).font(SMALL_FONT).opacity(SMALL_OPACITY);
    let mut lines: Vec<View<_>> = vec![
        row![
            small(notice.app.clone())
                .ellipsize()
                .expand_width()
                .align(Align::Start, Align::Center),
            small(ago(notice.time)).align(Align::End, Align::Center),
        ]
        .spacing(BUTTON_SPACING)
        .into(),
        label(notice.summary.as_str())
            .font(SUMMARY_FONT)
            .wrap()
            .max_lines(2)
            .align(Align::Start, Align::Start)
            .into(),
    ];
    if !notice.body.is_empty() {
        let (ranges, targets): (Vec<_>, Vec<_>) = notice.body_links.iter().cloned().unzip();
        let opening = Rc::clone(heard);
        let id = notice.id;
        lines.push(
            label(notice.body.as_str())
                .links(ranges, move |link| {
                    opening(Event::OpenLink(id, targets[link].clone()))
                })
                .font(BODY_FONT)
                .wrap()
                .max_lines(3)
                .align(Align::Start, Align::Start)
                .into(),
        );
    }
    let buttons = buttons(notice, shown, heard);
    if !buttons.is_empty() {
        lines.push(
            row(buttons)
                .spacing(BUTTON_SPACING)
                .margin(Insets {
                    top: BUTTON_SPACING,
                    ..Insets::default()
                })
                .align(Align::Start, Align::Start)
                .into(),
        );
    }
    if let (true, Some(answer), Some((_, placeholder))) =
        (shown.banner, shown.answer, &notice.reply)
    {
        lines.push(answer_field(notice.id, answer, placeholder, heard));
    }
    let dismiss =
        close(tr!("dismiss"), heard(Event::Dismiss(notice.id))).align(Align::End, Align::Start);
    let id = notice.id;
    let dragging = Rc::clone(heard);
    let mut card = overlay![
        row![
            overlay![shown_icon]
                .min_size(ICON, ICON)
                .max_width(ICON)
                .align(Align::Start, Align::Start),
            column(lines)
                .spacing(LINE_SPACING)
                .expand_width()
                .align(Align::Fill, Align::Start),
            dismiss,
        ]
        .spacing(SPACING)
        .margin(PADDING)
    ]
    .radius(if shown.banner { BANNER_RADIUS } else { RADIUS });
    card = if shown.banner {
        card.part(Tier::Card)
    } else {
        card.background(paint::GLASS_CONTROL).inset()
    };
    let dragged = move |drag| dragging(Event::Dragged(id, drag));
    card = if shown.sideways {
        card.on_drag_along(Axis::Across, dragged)
    } else {
        card.on_drag(dragged)
    };
    card = card.on_press(heard(Event::Activate(id, "default".to_owned())));
    moved(card.into(), shown, width)
}

fn close<M: 'static>(tooltip: String, pressed: M) -> View<M> {
    overlay![icon("window-close-symbolic", SYMBOL).align(Align::Center, Align::Center)]
        .min_size(DISMISS, DISMISS)
        .radius(meridian_toolkit::style::control_radius(DISMISS))
        .item_control(false)
        .tooltip(tooltip)
        .on_press(pressed)
        .into()
}

fn moved<M>(card: View<M>, shown: Shown<'_>, width: f32) -> View<M> {
    if let Some(toward) = shown.going {
        let mut card = card.offset(toward * width, 0.0).opacity(0.0);
        if let Some(vx) = shown.going_velocity.filter(|&vx| vx * toward > 0.0) {
            card = card.offset_velocity(vx, 0.0);
        }
        return card;
    }
    match shown.dragged {
        Some(by) => card
            .offset(by, 0.0)
            .opacity((1.0 - by.abs() / (width * THROWN) / 2.0).clamp(0.0, 1.0)),
        None => card,
    }
}

fn buttons<M: 'static>(
    notice: &Notice,
    shown: Shown<'_>,
    heard: &Rc<dyn Fn(Event) -> M>,
) -> Vec<View<M>> {
    let mut buttons = Vec::new();
    if let Some(code) = &notice.code {
        let text = if shown.copied {
            tr!("copied")
        } else {
            tr!("copy-code", code = code)
        };
        buttons.push(pill(
            &text,
            ACTION,
            heard(Event::Copy(notice.id, code.clone())),
        ));
    }
    for (link, place) in &notice.links {
        let text = if notice.links.len() == 1 {
            tr!("open-link")
        } else {
            tr!("open-place", place = place)
        };
        buttons.push(
            pill(
                &text,
                ACTION,
                heard(Event::OpenLink(notice.id, link.clone())),
            )
            .tooltip(link.clone()),
        );
    }
    buttons.extend(
        notice
            .actions
            .iter()
            .map(|(key, text)| pill(text, ACTION, heard(Event::Activate(notice.id, key.clone())))),
    );
    if let (true, Some((text, _))) = (shown.banner, &notice.reply) {
        buttons.push(pill(text, ACTION, heard(Event::Reply(notice.id))));
    }
    buttons
}

fn answer_field<M: 'static>(
    id: u32,
    answer: &str,
    placeholder: &str,
    heard: &Rc<dyn Fn(Event) -> M>,
) -> View<M> {
    let editing = Rc::clone(heard);
    row![
        entry(answer)
            .placeholder(placeholder)
            .focus_on_show()
            .on_input(move |text| editing(Event::Answered(id, text)))
            .on_submit(heard(Event::Send(id)))
            .expand_width()
            .align(Align::Fill, Align::Center),
        pill(&tr!("send"), ACTION, heard(Event::Send(id))),
    ]
    .spacing(BUTTON_SPACING)
    .margin(Insets {
        top: BUTTON_SPACING,
        ..Insets::default()
    })
    .into()
}

/// A pill `height` tall of `text` doing `pressed`, cut short where it is
/// too long.
pub fn pill<M: 'static>(text: &str, height: f32, pressed: M) -> View<M> {
    overlay![
        label(text)
            .font(PILL_FONT)
            .ellipsize()
            .margin(Insets {
                top: 0.0,
                right: PILL_SIDES,
                bottom: 0.0,
                left: PILL_SIDES,
            })
            .align(Align::Center, Align::Center)
    ]
    .min_size(0.0, height)
    .radius(meridian_toolkit::style::control_radius(height))
    .control(true)
    .on_press(pressed)
    .into()
}

fn shown_icon<M>(notice: &Notice) -> View<M> {
    match &notice.image {
        Some(path) => picture(path.clone()),
        None => app_icon(notice, ICON),
    }
}

fn app_icon<M>(notice: &Notice, size: f32) -> View<M> {
    if notice.icon.starts_with("file://") {
        return match meridian_desktop::exec::path_of_uri(&notice.icon) {
            Some(path) => picture(path).min_size(size, size),
            None => icon(icon_name(""), size).into(),
        };
    }
    if notice.icon.starts_with('/') {
        return picture(notice.icon.as_str()).min_size(size, size);
    }
    icon(icon_name(&notice.icon), size).into()
}

fn icon_name(name: &str) -> &str {
    if name.is_empty() {
        "dialog-information-symbolic"
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::thrown;

    #[test]
    fn thrown_accepts_fast_flicks_and_rejects_reversed_drag() {
        let width = 360.0;
        // Slow drag past 1/3 width throws.
        assert!(thrown(130.0, 0.0, width));
        // Short slow drag does not throw.
        assert!(!thrown(60.0, 0.0, width));
        // Short fast flick in drag direction throws via projected coast.
        assert!(thrown(40.0, 800.0, width));
        // Reversing direction mid-drag does not throw via velocity.
        assert!(!thrown(80.0, -1000.0, width));
    }
}
