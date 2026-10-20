//! The emoji there are to pick, as Unicode's emoji list has them: each one
//! fully qualified, in the list's groups, without the tones of skin, and
//! without what no font draws; and the emoji picked last, which the
//! shell's picker and the on-screen keyboard keep alike.

use gio::prelude::*;
use meridian_i18n::gettext_noop;

const SKIN_TONES: std::ops::RangeInclusive<u32> = 0x1F3FB..=0x1F3FF;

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

fn read(drawn: impl Fn(&str) -> bool) -> Vec<Group> {
    groups_of(
        emojis::iter().map(|emoji| (emoji.as_str(), emoji.name(), emoji.group())),
        drawn,
    )
}

/// The groups of the list, with what the session's fonts have for `font`,
/// as the session's settings describe fonts.
pub fn read_drawn_in(font: &str) -> Vec<Group> {
    let typesetter = std::cell::RefCell::new(meridian_text::Typesetter::default());
    let font = meridian_text::Font::from_description(font);
    read(|text| typesetter.borrow_mut().draws(text, &font))
}

/// The groups of the list, with what the fonts `widget` draws with have.
#[cfg(feature = "gtk")]
pub fn read_drawn(widget: &impl gtk::prelude::IsA<gtk::Widget>) -> Vec<Group> {
    use gtk::prelude::*;

    let context = widget.pango_context();
    let fontset = context
        .font_description()
        .and_then(|font| context.load_fontset(&font, &gtk::pango::Language::default()));
    read(|text| {
        text.chars().all(|point| {
            fontset
                .as_ref()
                .is_none_or(|fontset| fontset.font(u32::from(point)).has_char(point))
        })
    })
}

fn groups_of<'a>(
    list: impl IntoIterator<Item = (&'a str, &'a str, emojis::Group)>,
    drawn: impl Fn(&str) -> bool,
) -> Vec<Group> {
    let mut groups: Vec<(emojis::Group, Group)> = emojis::Group::iter()
        .map(|group| {
            let (name, icon) = described(group);
            let described = Group {
                name: name.to_owned(),
                icon,
                emoji: Vec::new(),
            };
            (group, described)
        })
        .collect();
    for (text, name, group) in list {
        let Some((_, group)) = groups.iter_mut().find(|(kind, _)| *kind == group) else {
            continue;
        };
        if shown(text, &drawn) {
            group.emoji.push(Emoji {
                text: text.to_owned(),
                name: name.to_lowercase(),
            });
        }
    }
    groups
        .into_iter()
        .map(|(_, group)| group)
        .filter(|group| !group.emoji.is_empty())
        .collect()
}

fn shown(text: &str, drawn: impl Fn(&str) -> bool) -> bool {
    !text
        .chars()
        .any(|point| SKIN_TONES.contains(&u32::from(point)))
        && drawn(text)
}

fn described(group: emojis::Group) -> (&'static str, &'static str) {
    match group {
        emojis::Group::SmileysAndEmotion => {
            (gettext_noop("Smileys & Emotion"), "emoji-people-symbolic")
        }
        emojis::Group::PeopleAndBody => (gettext_noop("People & Body"), "emoji-body-symbolic"),
        emojis::Group::AnimalsAndNature => {
            (gettext_noop("Animals & Nature"), "emoji-nature-symbolic")
        }
        emojis::Group::FoodAndDrink => (gettext_noop("Food & Drink"), "emoji-food-symbolic"),
        emojis::Group::TravelAndPlaces => {
            (gettext_noop("Travel & Places"), "emoji-travel-symbolic")
        }
        emojis::Group::Activities => (gettext_noop("Activities"), "emoji-activities-symbolic"),
        emojis::Group::Objects => (gettext_noop("Objects"), "emoji-objects-symbolic"),
        emojis::Group::Flags => (gettext_noop("Flags"), "emoji-flags-symbolic"),
        emojis::Group::Symbols => (gettext_noop("Symbols"), "emoji-symbols-symbolic"),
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

    use emojis::Group as Kind;

    fn groups() -> Vec<Group> {
        let list = [
            ("😀", "grinning face", Kind::SmileysAndEmotion),
            ("☺\u{fe0f}", "smiling face", Kind::SmileysAndEmotion),
            ("👋", "waving hand", Kind::PeopleAndBody),
            ("👋🏻", "waving hand: light skin tone", Kind::PeopleAndBody),
            ("✌\u{fe0f}", "victory hand", Kind::PeopleAndBody),
            ("\u{1FAEA}", "not in any font", Kind::PeopleAndBody),
            ("❄\u{fe0f}", "snowflake", Kind::TravelAndPlaces),
            ("⛄", "snowman without snow", Kind::TravelAndPlaces),
            ("☃\u{fe0f}", "snowman", Kind::TravelAndPlaces),
        ];
        groups_of(list, |text| !text.contains('\u{1FAEA}'))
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
    fn the_whole_list_is_read_in_its_groups_without_tones() {
        let groups = read(|_| true);
        let names: Vec<&str> = groups.iter().map(|group| group.name.as_str()).collect();
        assert_eq!(names[0], "Smileys & Emotion");
        assert_eq!(names.last(), Some(&"Flags"));
        assert_eq!(groups[0].emoji[0].text, "😀");
        let count: usize = groups.iter().map(|group| group.emoji.len()).sum();
        assert!(count > 1800, "{count}");
        assert!(groups.iter().flat_map(|group| &group.emoji).all(|emoji| {
            !emoji
                .text
                .chars()
                .any(|point| SKIN_TONES.contains(&u32::from(point)))
        }));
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
