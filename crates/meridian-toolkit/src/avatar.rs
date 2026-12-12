//! Who someone is, as a round picture: theirs, or the initials of their
//! name on colors the name picks.

use std::{path::PathBuf, sync::Arc};

use icu_normalizer::ComposingNormalizerBorrowed;
use meridian_style::AVATARS;
use meridian_text::Font;

use crate::{
    Image, IntoView,
    view::{
        Align, Fill, Kind, Length, View, Widget, WidgetLayout, WidgetLook, icon, image, label,
        overlay, picture, picture_bytes,
    },
};

const INITIALS_FONT: Font = Font::HEADING.size(10.0);

enum AvatarSource {
    File(PathBuf),
    Image(Image),
    Bytes(Arc<[u8]>),
}

/// Someone as a round picture, from [`avatar`]: theirs, or the initials
/// of their name on colors the name picks.
#[must_use]
pub struct Avatar<M> {
    circle: View<M>,
    size: f32,
    name: String,
    source: Option<AvatarSource>,
}

/// Someone `size` across: the initials of `name`, or a figure without
/// any, on colors `name` picks.
#[track_caller]
pub fn avatar<M>(name: impl Into<String>, size: impl Into<Length>) -> Avatar<M> {
    let size = size.into().0;
    Avatar {
        circle: overlay(Vec::<View<M>>::new())
            .min_size(size, size)
            .align(Align::Center, Align::Center)
            .radius(meridian_style::control_radius(size))
            .clip()
            .into(),
        size,
        name: name.into(),
        source: None,
    }
}

impl<M> Avatar<M> {
    /// Their picture in the file at `picture` in place of the initials.
    pub fn picture(mut self, picture: impl Into<PathBuf>) -> Self {
        self.source = Some(AvatarSource::File(picture.into()));
        self
    }

    /// Their picture from an already-uploaded in-memory [`Image`] in place of
    /// the initials.
    pub fn image(mut self, image: Image) -> Self {
        self.source = Some(AvatarSource::Image(image));
        self
    }

    /// Their picture from encoded image bytes decoded in memory without
    /// writing a temporary file.
    pub fn picture_bytes(mut self, bytes: impl Into<Arc<[u8]>>) -> Self {
        self.source = Some(AvatarSource::Bytes(bytes.into()));
        self
    }
}

impl<M> From<Avatar<M>> for View<M> {
    fn from(avatar: Avatar<M>) -> Self {
        let Avatar {
            mut circle,
            size,
            name,
            source,
        } = avatar;
        if let Some(source) = source {
            circle.kind = match source {
                AvatarSource::File(path) => picture::<M>(path).kind,
                AvatarSource::Image(held) => image::<M>(&held).kind,
                AvatarSource::Bytes(bytes) => picture_bytes::<M>(bytes).kind,
            };
            return circle;
        }
        let colors = AVATARS[colored(&name)];
        let shown: View<M> = match initials(&name) {
            Some(initials) => label(initials)
                .font(INITIALS_FONT)
                .shrink_to_fit(initials_size(size))
                .into(),
            None => icon("avatar-default-symbolic", (size / 2.0).floor()).into(),
        };
        circle.kind = Kind::Overlay(vec![shown.align(Align::Center, Align::Center)]);
        circle
            .background(Fill::Gradient {
                top: colors.top,
                bottom: colors.bottom,
            })
            .foreground(colors.ink)
    }
}

impl<M> IntoView<M> for Avatar<M> {}

impl<M> Widget for Avatar<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            circle: change(self.circle),
            ..self
        }
    }
}

fn colored(name: &str) -> usize {
    let hash = name.bytes().fold(5381u32, |hash, byte| {
        hash.wrapping_mul(33)
            .wrapping_add_signed(i32::from(byte.cast_signed()))
    });
    hash as usize % AVATARS.len()
}

fn initials(name: &str) -> Option<String> {
    let upper = name.to_uppercase();
    let trimmed = upper.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r'));
    let composed = ComposingNormalizerBorrowed::new_nfc().normalize(trimmed);
    let first = composed.chars().next()?;
    let last = composed
        .rfind(' ')
        .and_then(|space| composed[space + 1..].chars().next());
    Some(last.map_or_else(|| first.to_string(), |last| format!("{first}{last}")))
}

fn initials_size(size: f32) -> f32 {
    size / std::f32::consts::SQRT_2 - (size * 0.4 - 5.0).max(0.0)
}

#[cfg(test)]
#[expect(
    clippy::allow_attributes,
    reason = "float_cmp in tests differs across clippy versions"
)]
#[allow(clippy::float_cmp, reason = "sizes are compared as they were given")]
mod tests {
    use std::path::Path;

    use meridian_canvas::{Edit, NodeData};
    use meridian_style::AVATARS;

    use super::{avatar, colored, initials, initials_size};
    use crate::draw::drawn_edits;

    fn nodes(edits: &[Edit]) -> Vec<&NodeData> {
        edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Node { node, .. } => Some(node),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_avatar_shows_initials_in_the_ink_of_the_colours_its_name_picks() {
        let colors = AVATARS[colored("Ada Lovelace")];
        let edits = drawn_edits::<()>(avatar("Ada Lovelace", 108.0), 300.0, 300.0);
        let nodes = nodes(&edits);
        let filled = nodes.iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle),
            _ => None,
        });
        let filled = filled.expect("its fill");
        assert_eq!((filled.rect.width, filled.rect.height), (108.0, 108.0));
        let expected_radius = (meridian_style::control_radius(108.0)
            * meridian_style::Choices::default().corner_scale)
            .min(108.0 / (2.0 * meridian_style::CONTINUOUS));
        assert_eq!(filled.radii, [expected_radius; 4]);
        assert_eq!(
            (filled.color, filled.bottom),
            (colors.top, Some(colors.bottom))
        );
        let text = nodes.iter().find_map(|node| match node {
            NodeData::Text(text) => Some(text),
            _ => None,
        });
        let text = text.expect("its initials");
        assert_eq!((text.glyphs.len(), text.color), (2, colors.ink));
        assert!(
            text.size > 20.0 && text.size <= initials_size(108.0),
            "{}",
            text.size
        );
    }

    #[test]
    fn an_avatar_without_a_name_shows_a_figure_and_one_with_a_picture_only_that() {
        let edits = drawn_edits::<()>(avatar(" ", 64.0), 64.0, 64.0);
        assert!(
            nodes(&edits).iter().any(|node| matches!(node,
                NodeData::Icon(icon) if icon.names == ["avatar-default-symbolic"]
                    && icon.rect.width == 32.0)),
            "{edits:?}"
        );
        let edits = drawn_edits::<()>(
            avatar("Ada", 64.0).picture(Path::new("/ada.png")),
            64.0,
            64.0,
        );
        let nodes = nodes(&edits);
        assert!(nodes.iter().any(|node| matches!(node, NodeData::Image(_))));
        assert!(
            !nodes
                .iter()
                .any(|node| matches!(node, NodeData::Rectangle(_) | NodeData::Text(_)))
        );

        let bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(&b"fake-png-bytes"[..]);
        let edits = drawn_edits::<()>(avatar("Ada", 64.0).picture_bytes(bytes), 64.0, 64.0);
        let bytes_nodes = self::nodes(&edits);
        let expected_radius = (meridian_style::control_radius(64.0)
            * meridian_style::Choices::default().corner_scale)
            .min(64.0 / (2.0 * meridian_style::CONTINUOUS));
        assert!(bytes_nodes.iter().any(|node| matches!(
            node,
            NodeData::Image(img) if img.radii == [expected_radius; 4]
        )));
        assert!(
            !bytes_nodes
                .iter()
                .any(|node| matches!(node, NodeData::Rectangle(_) | NodeData::Text(_)))
        );
    }

    #[test]
    fn initials_are_the_first_letters_of_the_first_and_last_words_in_capitals() {
        assert_eq!(initials("ada lovelace").as_deref(), Some("AL"));
        assert_eq!(initials("  Grace Brewster Hopper ").as_deref(), Some("GH"));
        assert_eq!(initials("single").as_deref(), Some("S"));
        assert_eq!(initials("e\u{301}mile zola").as_deref(), Some("\u{c9}Z"));
        assert_eq!(initials("trailing ").as_deref(), Some("T"));
        assert_eq!(initials("   "), None);
    }

    #[test]
    fn a_name_picks_its_colour_by_the_hash_of_its_signed_bytes() {
        // 5381 is the hash of nothing.
        assert_eq!(colored(""), 5381 % 14);
        // "a": 5381 * 33 + 97.
        assert_eq!(colored("a"), (5381 * 33 + 97) % 14);
        // A byte past ASCII counts as negative.
        assert_eq!(colored("\u{e9}"), {
            let hash = (5381u32 * 33).wrapping_sub(61) * 33 - 87;
            hash as usize % 14
        });
    }

    #[test]
    fn initials_are_smaller_than_the_square_inside_the_circle() {
        assert!((initials_size(108.0) - (76.367 - 38.2)).abs() < 0.01);
        assert!((initials_size(10.0) - 7.071).abs() < 0.01);
    }
}
