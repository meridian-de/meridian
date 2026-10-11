//! The emoji there are to pick, as the Unicode emoji list the toolkit has
//! built in: each one fully qualified, in the list's groups, without the
//! tones of skin and the parts emoji are made of, and without what no font
//! draws; and the emoji picked last, which the shell's picker and the
//! on-screen keyboard keep alike.

use gtk::prelude::*;
use meridian_i18n::gettext_noop;

const LIST: &str = "/org/gtk/libgtk/emoji/en.data";
const LIST_TYPE: &str = "a(aussasasu)";
const PARTS: &str = "Component";
const GROUPS: [&str; 10] = [
    gettext_noop("Smileys & Emotion"),
    gettext_noop("People & Body"),
    PARTS,
    gettext_noop("Animals & Nature"),
    gettext_noop("Food & Drink"),
    gettext_noop("Travel & Places"),
    gettext_noop("Activities"),
    gettext_noop("Objects"),
    gettext_noop("Symbols"),
    gettext_noop("Flags"),
];
const SKIN_TONES: std::ops::RangeInclusive<u32> = 0x1F3FB..=0x1F3FF;
const TONE_PLACE: u32 = 0;
const EMOJI_FORM: u32 = 0xFE0F;

pub struct Emoji {
    pub text: String,
    /// In lower case.
    pub name: String,
}

pub struct Group {
    pub name: String,
    pub icon: &'static str,
    pub emoji: Vec<Emoji>,
}

/// How many of the emoji picked last are kept.
pub const RECENT: usize = 18;
const SETTINGS: &str = "org.meridian.behaviour";
const RECENT_KEY: &str = "emoji-recent";

/// The groups of the toolkit's list, with what the fonts `widget` draws
/// with have.
pub fn read_drawn(widget: &impl IsA<gtk::Widget>) -> Vec<Group> {
    let context = widget.pango_context();
    let fontset = context
        .font_description()
        .and_then(|font| context.load_fontset(&font, &gtk::pango::Language::default()));
    read(|point| {
        fontset
            .as_ref()
            .is_none_or(|fontset| fontset.font(u32::from(point)).has_char(point))
    })
}

fn read(drawn: impl Fn(char) -> bool) -> Vec<Group> {
    let Ok(bytes) = gio::resources_lookup_data(LIST, gio::ResourceLookupFlags::NONE) else {
        return Vec::new();
    };
    let list_type = glib::VariantTy::new(LIST_TYPE).expect("the list's type");
    groups_of(
        &glib::Variant::from_bytes_with_type(&bytes, list_type),
        drawn,
    )
}

fn groups_of(list: &glib::Variant, drawn: impl Fn(char) -> bool) -> Vec<Group> {
    let mut groups: Vec<Group> = GROUPS
        .iter()
        .map(|&name| Group {
            name: name.to_owned(),
            icon: icon_of(name),
            emoji: Vec::new(),
        })
        .collect();
    for entry in list.iter() {
        let Some((points, name, _, _, _, group)) =
            entry.get::<(Vec<u32>, String, String, Vec<String>, Vec<String>, u32)>()
        else {
            continue;
        };
        let Some(text) = points
            .into_iter()
            .map(|point| {
                char::from_u32(if point == TONE_PLACE {
                    EMOJI_FORM
                } else {
                    point
                })
            })
            .collect::<Option<String>>()
        else {
            continue;
        };
        let group = usize::try_from(group)
            .ok()
            .and_then(|group| groups.get_mut(group));
        if let Some(group) = group.filter(|group| group.name != PARTS)
            && shown(&text, &drawn)
        {
            group.emoji.push(Emoji {
                text,
                name: name.to_lowercase(),
            });
        }
    }
    groups.retain(|group| !group.emoji.is_empty());
    groups
}

fn shown(text: &str, drawn: impl Fn(char) -> bool) -> bool {
    text.chars().all(|point| {
        let code = u32::from(point);
        !SKIN_TONES.contains(&code) && (joins(code) || drawn(point))
    })
}

fn joins(code: u32) -> bool {
    matches!(code, 0x200D | 0xFE0E | 0xFE0F | 0x20E3 | 0xE0020..=0xE007F)
}

fn icon_of(group: &str) -> &'static str {
    match group {
        "Smileys & Emotion" => "emoji-people-symbolic",
        "People & Body" => "emoji-body-symbolic",
        "Animals & Nature" => "emoji-nature-symbolic",
        "Food & Drink" => "emoji-food-symbolic",
        "Travel & Places" => "emoji-travel-symbolic",
        "Activities" => "emoji-activities-symbolic",
        "Objects" => "emoji-objects-symbolic",
        "Flags" => "emoji-flags-symbolic",
        _ => "emoji-symbols-symbolic",
    }
}

/// The emoji of `groups` whose name has, at the start of its words, each
/// word of `query`: those named so first, then those whose name starts
/// with it, then the rest, each in the list's order.
pub fn find<'a>(groups: &'a [Group], query: &str) -> Vec<&'a Emoji> {
    let query = query.trim().to_lowercase();
    let wanted: Vec<&str> = query.split_whitespace().collect();
    let mut found: Vec<(u8, &Emoji)> = groups
        .iter()
        .flat_map(|group| &group.emoji)
        .filter(|emoji| {
            let words: Vec<&str> = emoji
                .name
                .split(|letter: char| !letter.is_alphanumeric())
                .collect();
            wanted
                .iter()
                .all(|wanted| words.iter().any(|word| word.starts_with(wanted)))
        })
        .map(|emoji| {
            let rank = if emoji.name == query {
                0
            } else if emoji.name.starts_with(&query) {
                1
            } else {
                2
            };
            (rank, emoji)
        })
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, emoji)| emoji).collect()
}

fn settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?
        .lookup(SETTINGS, true)
        .filter(|schema| schema.has_key(RECENT_KEY))?;
    Some(gio::Settings::new(SETTINGS))
}

/// The emoji picked last, the latest first.
pub fn recent() -> Vec<String> {
    settings().map_or_else(Vec::new, |settings| {
        settings
            .strv(RECENT_KEY)
            .iter()
            .map(ToString::to_string)
            .collect()
    })
}

/// Keeps `text` first among the emoji picked last.
pub fn keep_picked(text: &str) {
    let Some(settings) = settings() else {
        return;
    };
    let mut recent = recent();
    recent.retain(|kept| kept != text);
    recent.insert(0, text.to_owned());
    recent.truncate(RECENT);
    let recent: Vec<&str> = recent.iter().map(String::as_str).collect();
    if let Err(error) = settings.set_strv(RECENT_KEY, recent) {
        tracing::warn!("cannot keep {text} as picked: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Entry = (Vec<u32>, String, String, Vec<String>, Vec<String>, u32);

    fn entry(points: &[u32], name: &str, group: u32) -> Entry {
        (
            points.to_vec(),
            name.to_owned(),
            String::new(),
            Vec::new(),
            Vec::new(),
            group,
        )
    }

    fn groups() -> Vec<Group> {
        let list = vec![
            entry(&[0x1F600], "grinning face", 0),
            entry(&[0x263A, 0xFE0F], "smiling face", 0),
            entry(&[0x1F44B], "waving hand", 1),
            entry(&[0x1F44B, 0x1F3FB], "waving hand: light skin tone", 1),
            entry(&[0x270C, 0], "victory hand", 1),
            entry(&[0x1FAEA], "not in any font", 1),
            entry(&[0x1F3FB], "light skin tone", 2),
            entry(&[0x2744, 0xFE0F], "snowflake", 5),
            entry(&[0x26C4], "snowman without snow", 5),
            entry(&[0x2603, 0xFE0F], "snowman", 5),
            entry(&[0x1F600], "in no group", 10),
        ];
        groups_of(&list.to_variant(), |point| point != '\u{1FAEA}')
    }

    fn texts(emoji: &[&Emoji]) -> Vec<String> {
        emoji.iter().map(|emoji| emoji.text.clone()).collect()
    }

    #[test]
    fn only_whole_emoji_a_font_draws_are_read_in_their_groups() {
        let groups = groups();
        let read: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|group| {
                (
                    group.name.as_str(),
                    group
                        .emoji
                        .iter()
                        .map(|emoji| emoji.text.as_str())
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                ("Smileys & Emotion", vec!["😀", "☺\u{fe0f}"]),
                ("People & Body", vec!["👋", "✌\u{fe0f}"]),
                ("Travel & Places", vec!["❄\u{fe0f}", "⛄", "☃\u{fe0f}"]),
            ]
        );
        assert_eq!(groups[0].emoji[0].name, "grinning face");
    }

    #[test]
    fn emoji_are_found_by_the_starts_of_the_words_of_their_names() {
        let groups = groups();
        assert_eq!(
            texts(&find(&groups, "snow")),
            ["❄\u{fe0f}", "⛄", "☃\u{fe0f}"]
        );
        assert_eq!(texts(&find(&groups, "Face SMIL")), ["☺\u{fe0f}"]);
        assert!(find(&groups, "now").is_empty());
    }

    #[test]
    fn an_emoji_named_as_typed_comes_first() {
        let groups = groups();
        assert_eq!(texts(&find(&groups, "snowman")), ["☃\u{fe0f}", "⛄"]);
        assert_eq!(
            texts(&find(&groups, "face")),
            ["😀", "☺\u{fe0f}"],
            "neither named so, in the list's order"
        );
    }
}
