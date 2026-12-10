//! What an app tells of itself: its about dialog.

use crate::{
    WidgetLayout, WidgetLook,
    controls::card_list,
    dialog::dialog_sink,
    i18n::tr,
    rows::list_row,
    style::DIM,
    view::{Align, Axis, Insets, Sink, View, Widget, icon, label, scroll, themed_icon},
};
use meridian_text::Font;

const ABOUT_WIDTH: f32 = 400.0;
const APP_ICON: f32 = 96.0;
const LINK_ICON: f32 = 16.0;
/// How tall the dialog grows before its content scrolls.
const DIALOG_MOST: f32 = 560.0;

/// The app an about dialog tells of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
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
    /// Short description of the app shown under its version.
    pub comments: String,
    /// Translator credits shown in a credits section when non-empty.
    pub translators: String,
}

impl About {
    /// Sets the themed icon name shown at the top of the about dialog.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = icon.into();
        self
    }

    /// Sets the application display name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Sets the application version string.
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// Sets the author or developer name.
    pub fn developer(mut self, developer: impl Into<String>) -> Self {
        self.developer = developer.into();
        self
    }

    /// Sets the homepage URL shown in the about dialog.
    pub fn website(mut self, website: impl Into<String>) -> Self {
        self.website = Some(website.into());
        self
    }

    /// Sets the issue-tracker URL shown in the about dialog.
    pub fn issues(mut self, issues: impl Into<String>) -> Self {
        self.issues = Some(issues.into());
        self
    }

    /// Sets the SPDX license identifier (for example `"MIT OR Apache-2.0"`).
    pub fn license(mut self, license: impl Into<String>) -> Self {
        self.license = license.into();
        self
    }

    /// Sets the copyright line shown in the about dialog.
    pub fn copyright(mut self, copyright: impl Into<String>) -> Self {
        self.copyright = copyright.into();
        self
    }

    /// Sets the short description displayed below the version.
    pub fn comments(mut self, comments: impl Into<String>) -> Self {
        self.comments = comments.into();
        self
    }

    /// Sets translator credits shown in the credits section when non-empty.
    pub fn translators(mut self, translators: impl Into<String>) -> Self {
        self.translators = translators.into();
        self
    }
}

/// Builds an [`About`] populated from the calling crate's Cargo package
/// metadata (`CARGO_PKG_VERSION`, `CARGO_PKG_AUTHORS`, `CARGO_PKG_DESCRIPTION`,
/// `CARGO_PKG_LICENSE`, `CARGO_PKG_HOMEPAGE` / `CARGO_PKG_REPOSITORY`).
///
/// Leaves `name` and `icon` empty so [`crate::Program::about`] fills them from
/// [`crate::Program::name`] and [`crate::Program::new`]; chain `.name(...)` or
/// `.icon(...)` to override either.
#[macro_export]
macro_rules! about {
    () => {{
        let raw_author = ::core::option_env!("CARGO_PKG_AUTHORS")
            .unwrap_or("")
            .split(':')
            .next()
            .unwrap_or("");
        let developer = match raw_author.split_once('<') {
            ::core::option::Option::Some((person, _)) => person.trim(),
            ::core::option::Option::None => raw_author.trim(),
        };
        let mut about = $crate::About::default()
            .version(::core::env!("CARGO_PKG_VERSION"))
            .developer(developer)
            .license(::core::option_env!("CARGO_PKG_LICENSE").unwrap_or(""))
            .comments(::core::option_env!("CARGO_PKG_DESCRIPTION").unwrap_or(""));
        if let ::core::option::Option::Some(url) = ::core::option_env!("CARGO_PKG_HOMEPAGE")
            .filter(|s| !s.is_empty())
            .or_else(|| ::core::option_env!("CARGO_PKG_REPOSITORY").filter(|s| !s.is_empty()))
        {
            about = about.website(url);
        }
        about
    }};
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
    about_dialog_sink(about, Sink::Tell(close), |uri| Sink::Tell(open(uri)))
}

#[track_caller]
pub(crate) fn about_dialog_sink<M: Clone + 'static>(
    about: &About,
    close: Sink<M>,
    open: impl Fn(String) -> Sink<M>,
) -> View<M> {
    let link = |title: String, uri: &Option<String>| {
        uri.as_ref().map(|uri| {
            View::from(
                list_row(title)
                    .suffix(icon("go-next-symbolic", LINK_ICON))
                    .key(uri.clone())
                    .with_view(|view| open(uri.clone()).attach_press(view)),
            )
        })
    };
    let links: Vec<View<M>> = [
        link(tr!("website"), &about.website),
        link(tr!("report-an-issue"), &about.issues),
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
        themed_icon(
            [
                about.icon.clone(),
                "application-x-executable-symbolic".to_owned(),
            ],
            APP_ICON,
        )
        .align(Align::Center, Align::Start),
        label(about.name.clone())
            .font(Font::TITLE)
            .wrap()
            .centered()
            .align(Align::Center, Align::Start),
        ..dim(&about.developer),
        ..dim(&about.version),
        ..dim(&about.comments),
        ..(!links.is_empty()).then(|| card_list(links).margin(Insets {
            top: 12.0,
            ..Insets::default()
        })),
        ..(!about.translators.is_empty()).then(|| {
            crate::column![
                label(tr!("translators"))
                    .font(Font::HEADING)
                    .align(Align::Center, Align::Start),
                label(about.translators.clone())
                    .opacity(DIM)
                    .wrap()
                    .centered()
                    .align(Align::Center, Align::Start),
            ]
            .spacing(4.0)
            .margin(Insets {
                top: 12.0,
                ..Insets::default()
            })
        }),
        ..dim(&about.copyright),
        ..dim(&about.license),
    ]
    .spacing(6.0)
    .margin(Insets::all(24.0));
    dialog_sink(
        tr!("about"),
        close,
        scroll(Axis::Down, content)
            .bar_ends_with_corners(
                (0.0, crate::view::CornerClearance::None),
                (
                    0.0,
                    crate::view::CornerClearance::Scaled(crate::dialog::SHEET_RADIUS),
                ),
            )
            .max_content_size(DIALOG_MOST),
    )
    .width(ABOUT_WIDTH)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{self, Role};
    use crate::tree::{Node, Place};
    use meridian_text::Typesetter;

    #[test]
    fn about_dialog_renders_comments_and_translators_when_present() {
        let info = About::default()
            .name("Demo")
            .version("2.0")
            .comments("A concise description of the app.")
            .translators("Ada Lovelace\nGrace Hopper");
        let mut view = about_dialog(&info, (), |_| ());
        view.in_style(&meridian_style::Style::new(
            meridian_style::Choices::default(),
        ));
        let mut node = Node::new(view);
        let mut typesetter = Typesetter::default();
        node.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 480.0,
                height: 600.0,
            },
            &mut typesetter,
        );
        crate::draw::unseen(&mut node, &mut typesetter, &mut crate::draw::Ids::default());
        let update = access::tree(&node, (Role::Window, ""), None, &[]);
        let texts: Vec<_> = update.nodes.iter().filter_map(|(_, n)| n.value()).collect();
        assert!(texts.contains(&"A concise description of the app."));
        assert!(texts.contains(&"Translators"));
        assert!(texts.contains(&"Ada Lovelace\nGrace Hopper"));
    }
}
