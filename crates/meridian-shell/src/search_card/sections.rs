//! The sections the card's apps are browsed in, from each app's own
//! `Categories=` in its desktop entry: a few of Meridian's own, each taking
//! the categories it names, and Other for an app in none of them. An app in
//! several goes under the first section that takes one, in their order.

use meridian_desktop::DesktopEntry;
use meridian_locale::tr_noop;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Section {
    Web,
    Media,
    Creativity,
    Productivity,
    Games,
    Development,
    Utilities,
    Other,
}

impl Section {
    pub(super) const ALL: [Self; 8] = [
        Self::Web,
        Self::Media,
        Self::Creativity,
        Self::Productivity,
        Self::Games,
        Self::Development,
        Self::Utilities,
        Self::Other,
    ];

    fn categories(self) -> &'static [&'static str] {
        match self {
            Self::Web => &["Network"],
            Self::Media => &["AudioVideo", "Audio", "Video"],
            Self::Creativity => &["Graphics"],
            Self::Productivity => &["Office", "Education", "Science"],
            Self::Games => &["Game"],
            Self::Development => &["Development"],
            Self::Utilities => &["Utility", "System", "Settings"],
            Self::Other => &[],
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Web => tr_noop!("web-and-social"),
            Self::Media => tr_noop!("media"),
            Self::Creativity => tr_noop!("creativity"),
            Self::Productivity => tr_noop!("productivity"),
            Self::Games => tr_noop!("games"),
            Self::Development => tr_noop!("development"),
            Self::Utilities => tr_noop!("utilities"),
            Self::Other => tr_noop!("other"),
        }
    }

    fn of<S: AsRef<str>>(categories: &[S]) -> Self {
        Self::ALL
            .into_iter()
            .find(|section| {
                categories
                    .iter()
                    .any(|category| section.categories().contains(&category.as_ref()))
            })
            .unwrap_or(Self::Other)
    }
}

pub(super) struct Shelf {
    pub(super) section: Section,
    pub(super) apps: Vec<DesktopEntry>,
}

pub(super) fn shelved(apps: &[DesktopEntry]) -> Vec<Shelf> {
    let mut shelves: Vec<Shelf> = Section::ALL
        .into_iter()
        .map(|section| Shelf {
            section,
            apps: Vec::new(),
        })
        .collect();
    for app in apps {
        let section = Section::of(&app.categories());
        if let Some(shelf) = shelves.iter_mut().find(|shelf| shelf.section == section) {
            shelf.apps.push(app.clone());
        }
    }
    shelves.retain(|shelf| !shelf.apps.is_empty());
    for shelf in &mut shelves {
        shelf
            .apps
            .sort_by_cached_key(|app| app.name().to_lowercase());
    }
    shelves
}

#[cfg(test)]
mod tests {
    use super::Section;

    #[test]
    fn an_app_goes_under_the_first_section_taking_one_of_its_categories() {
        assert_eq!(Section::of(&["Game", "Network"]), Section::Web);
        assert_eq!(Section::of(&["Utility", "Graphics"]), Section::Creativity);
        assert_eq!(Section::of(&["GTK", "Science"]), Section::Productivity);
        assert_eq!(
            Section::of(&["System", "TerminalEmulator"]),
            Section::Utilities
        );
    }

    #[test]
    fn an_app_in_no_section_s_category_goes_under_other() {
        assert_eq!(Section::of(&["GTK", "Qt"]), Section::Other);
        assert_eq!(Section::of::<&str>(&[]), Section::Other);
    }
}
