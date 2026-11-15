//! What an app tells of itself: its about dialog.

use crate::{
    WidgetLayout, WidgetLook,
    controls::boxed_list,
    dialog::dialog,
    i18n::gettext,
    rows::action_row,
    style::DIM,
    view::{Align, Axis, Insets, View, Widget, icon, label, scroll},
};
use meridian_text::Font;

const ABOUT_WIDTH: f32 = 400.0;
const APP_ICON: f32 = 96.0;
const LINK_ICON: f32 = 16.0;
/// How tall the dialog grows before its content scrolls.
const DIALOG_MOST: f32 = 560.0;

/// The app an about dialog tells of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    /// The icon's name in the icon theme, as the app id.
    pub icon: String,
    pub name: String,
    pub version: String,
    pub developer: String,
    pub website: Option<String>,
    pub issues: Option<String>,
    /// The license, as `GPL-3.0-or-later`.
    pub license: String,
    pub copyright: String,
}

/// A dialog telling of `about`'s app: its icon, name, version and who made
/// it, links that tell `open` what to open, and its license; a button
/// closing it telling `close`.
#[track_caller]
pub fn about_dialog<M: Clone + 'static>(
    about: &About,
    close: M,
    open: impl Fn(String) -> M,
) -> View<M> {
    let link = |title: String, uri: &Option<String>| {
        uri.as_ref().map(|uri| {
            action_row(
                title,
                "",
                [],
                [icon("go-next-symbolic", LINK_ICON).into()],
                Some(open(uri.clone())),
            )
            .key(uri.clone())
        })
    };
    let links: Vec<View<M>> = [
        link(gettext("Website"), &about.website),
        link(gettext("Report an Issue"), &about.issues),
    ]
    .into_iter()
    .flatten()
    .collect();
    let dim = |text: &str| {
        (!text.is_empty()).then(|| {
            label(text)
                .opacity(DIM)
                .wrap()
                .centered()
                .align(Align::Center, Align::Start)
        })
    };
    let content = crate::column![
        icon(about.icon.clone(), APP_ICON).align(Align::Center, Align::Start),
        label(about.name.clone())
            .font(Font::TITLE)
            .wrap()
            .centered()
            .align(Align::Center, Align::Start),
        ..dim(&about.developer),
        ..dim(&about.version),
        ..(!links.is_empty()).then(|| boxed_list(false, None, links).margin(Insets {
            top: 12.0,
            ..Insets::default()
        })),
        ..dim(&about.copyright),
        ..dim(&about.license),
    ]
    .spacing(6.0)
    .margin(Insets::all(24.0));
    dialog(
        gettext("About"),
        ABOUT_WIDTH,
        close,
        scroll(Axis::Down, content).max_content_size(DIALOG_MOST),
    )
}
