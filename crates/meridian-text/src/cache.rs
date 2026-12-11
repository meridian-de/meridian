use std::collections::{HashMap, VecDeque};

use parley::{FontFamilyName, FontStyle, setting::Tag};

use crate::{Font, Set};

// Holds the full emoji catalog and typical UI labels/headers on a surface without unbounded growth.
pub(crate) const MAX_CACHED_SETS: usize = 2048;

// Keeps long paragraphs or pasted text out of the shaping cache.
pub(crate) const MAX_CACHED_TEXT_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StyleKey {
    Normal,
    Italic,
    Oblique(Option<u32>),
}

impl StyleKey {
    fn from_style(style: FontStyle) -> Self {
        match style {
            FontStyle::Normal => Self::Normal,
            FontStyle::Italic => Self::Italic,
            FontStyle::Oblique(angle) => Self::Oblique(angle.map(f32::to_bits)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FontKey {
    interface: bool,
    size: u32,
    weight: u32,
    style: StyleKey,
    width: u32,
    tabular: bool,
    overrides: u8,
    stack: Box<[FontFamilyName<'static>]>,
    variations: Box<[(Tag, u32)]>,
    features: Box<[(Tag, u16)]>,
}

impl FontKey {
    pub(crate) fn from_font(font: &Font) -> Self {
        Self {
            interface: font.interface,
            size: font.size.to_bits(),
            weight: font.weight.value().to_bits(),
            style: StyleKey::from_style(font.style),
            width: font.width.ratio().to_bits(),
            tabular: font.tabular,
            overrides: font.overrides,
            stack: font.stack.as_ref().into(),
            variations: font
                .variations
                .iter()
                .map(|variation| (variation.tag, variation.value.to_bits()))
                .collect(),
            features: font
                .features
                .iter()
                .map(|feature| (feature.tag, feature.value))
                .collect(),
        }
    }

    pub(crate) fn matches(&self, font: &Font) -> bool {
        self.interface == font.interface
            && self.size == font.size.to_bits()
            && self.weight == font.weight.value().to_bits()
            && self.style == StyleKey::from_style(font.style)
            && self.width == font.width.ratio().to_bits()
            && self.tabular == font.tabular
            && self.overrides == font.overrides
            && self.stack.as_ref() == font.stack.as_ref()
            && self.variations.len() == font.variations.len()
            && self
                .variations
                .iter()
                .zip(&font.variations)
                .all(|(&(tag, bits), variation)| {
                    tag == variation.tag && bits == variation.value.to_bits()
                })
            && self.features.len() == font.features.len()
            && self
                .features
                .iter()
                .zip(&font.features)
                .all(|(&(tag, value), feature)| tag == feature.tag && value == feature.value)
    }
}

#[derive(Default)]
pub(crate) struct SetCache {
    entries: HashMap<Box<str>, Vec<(FontKey, Set)>>,
    order: VecDeque<(Box<str>, FontKey)>,
}

impl SetCache {
    pub(crate) fn get(&self, text: &str, font: &Font) -> Option<&Set> {
        if text.len() > MAX_CACHED_TEXT_BYTES {
            return None;
        }
        self.entries
            .get(text)?
            .iter()
            .find_map(|(key, set)| key.matches(font).then_some(set))
    }

    pub(crate) fn insert(&mut self, text: &str, font: &Font, set: Set) {
        self.insert_with_limit(text, font, set, MAX_CACHED_SETS);
    }

    fn insert_with_limit(&mut self, text: &str, font: &Font, set: Set, limit: usize) {
        if text.len() > MAX_CACHED_TEXT_BYTES || limit == 0 {
            return;
        }
        if let Some(bucket) = self.entries.get_mut(text)
            && let Some((_, existing)) = bucket.iter_mut().find(|(key, _)| key.matches(font))
        {
            *existing = set;
            return;
        }
        while self.order.len() >= limit {
            self.evict_oldest();
        }
        let key = FontKey::from_font(font);
        let text_key: Box<str> = text.into();
        if let Some(bucket) = self.entries.get_mut(text) {
            bucket.push((key.clone(), set));
        } else {
            self.entries
                .insert(text_key.clone(), vec![(key.clone(), set)]);
        }
        self.order.push_back((text_key, key));
    }

    fn evict_oldest(&mut self) {
        let Some((text, key)) = self.order.pop_front() else {
            return;
        };
        let empty = self.entries.get_mut(text.as_ref()).is_some_and(|bucket| {
            if let Some(at) = bucket.iter().position(|(stored, _)| *stored == key) {
                bucket.swap_remove(at);
            }
            bucket.is_empty()
        });
        if empty {
            self.entries.remove(text.as_ref());
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

#[cfg(test)]
mod tests {
    use parley::FontStyle;

    use super::{FontKey, MAX_CACHED_TEXT_BYTES, SetCache};
    use crate::{Font, Set};

    fn set_with_width(width: f32) -> Set {
        Set {
            width,
            ..Set::default()
        }
    }

    #[test]
    fn set_cache_hits_evicts_fifo_drops_empty_buckets_and_skips_oversized() {
        let mut cache = SetCache::default();
        cache.insert_with_limit("a", &Font::BODY, set_with_width(10.0), 2);
        cache.insert_with_limit("a", &Font::HEADING, set_with_width(12.0), 2);
        assert_eq!(cache.get("a", &Font::BODY).map(|set| set.width), Some(10.0));
        assert_eq!(
            cache.get("a", &Font::HEADING).map(|set| set.width),
            Some(12.0)
        );

        cache.insert_with_limit("b", &Font::BODY, set_with_width(20.0), 2);
        assert!(cache.get("a", &Font::BODY).is_none());
        assert_eq!(
            cache.get("a", &Font::HEADING).map(|set| set.width),
            Some(12.0)
        );
        assert_eq!(cache.get("b", &Font::BODY).map(|set| set.width), Some(20.0));

        cache.insert_with_limit("c", &Font::BODY, set_with_width(30.0), 2);
        assert!(cache.get("a", &Font::HEADING).is_none());
        assert!(
            !cache.entries.contains_key("a"),
            "evicting the last font for a text key must drop its empty bucket"
        );
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(cache.order.len(), 2);

        let oversized = "x".repeat(MAX_CACHED_TEXT_BYTES + 1);
        cache.insert_with_limit(&oversized, &Font::BODY, set_with_width(99.0), 8);
        assert!(cache.get(&oversized, &Font::BODY).is_none());
        assert_eq!(cache.order.len(), 2);

        cache.clear();
        assert!(cache.entries.is_empty());
        assert_eq!(cache.order, []);
    }

    #[test]
    fn font_key_distinguishes_all_layout_fields() {
        let body = Font::BODY;
        let body_key = FontKey::from_font(&body);
        assert!(body_key.matches(&body));
        assert!(!body_key.matches(&body.clone().bold()));
        assert!(!body_key.matches(&body.clone().size(14.0)));
        assert!(!body_key.matches(&body.clone().italic()));
        assert!(!body_key.matches(&body.clone().tabular()));
        assert!(!body_key.matches(&body.clone().family("Inter")));
        assert!(!body_key.matches(&Font::MONOSPACE));

        let oblique = |angle| {
            let mut font = Font::BODY;
            font.style = FontStyle::Oblique(angle);
            font
        };
        let oblique_none = oblique(None);
        let oblique_12 = oblique(Some(12.0));
        let oblique_14 = oblique(Some(14.0));
        assert!(FontKey::from_font(&oblique_12).matches(&oblique_12));
        assert!(!FontKey::from_font(&oblique_12).matches(&oblique_14));
        assert!(!FontKey::from_font(&oblique_12).matches(&oblique_none));

        let regular = Font::from_description("Sans 11");
        let condensed = Font::from_description("Sans Condensed 11");
        assert!(!FontKey::from_font(&regular).matches(&condensed));

        let var_650 = Font::from_description("Sans 11 @wght=650");
        let var_700 = Font::from_description("Sans 11 @wght=700");
        assert!(FontKey::from_font(&var_650).matches(&var_650));
        assert!(!FontKey::from_font(&var_650).matches(&var_700));

        let feat_on = Font::from_description("Sans 11 #zero=1");
        let feat_off = Font::from_description("Sans 11 #zero=0");
        assert!(FontKey::from_font(&feat_on).matches(&feat_on));
        assert!(!FontKey::from_font(&feat_on).matches(&feat_off));
    }
}
