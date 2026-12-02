//! Emoji-presentation run detection (Unicode UTS #51) so emoji sequences try
//! the emoji font family ahead of monochrome text outlines.

use std::ops::Range;

const VS15_TEXT: char = '\u{FE0E}';
const VS16_EMOJI: char = '\u{FE0F}';
const ZWJ: char = '\u{200D}';
const KEYCAP_END: char = '\u{20E3}';

pub(crate) fn presentation_ranges(text: &str) -> Vec<Range<usize>> {
    if text.is_ascii() {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let (next, emoji) = cluster(&chars, at);
        if emoji {
            let start = chars[at].0;
            let end = chars.get(next).map_or(text.len(), |&(byte, _)| byte);
            if let Some(last) = ranges.last_mut()
                && last.end == start
            {
                last.end = end;
            } else {
                ranges.push(start..end);
            }
        }
        at = next;
    }
    ranges
}

fn cluster(chars: &[(usize, char)], start: usize) -> (usize, bool) {
    let ch = chars[start].1;
    let next = chars.get(start + 1).map(|&(_, c)| c);
    if is_regional_indicator(ch) && next.is_some_and(is_regional_indicator) {
        return (start + 2, true);
    }
    if is_keycap_base(ch) {
        if next == Some(VS16_EMOJI) && chars.get(start + 2).map(|&(_, c)| c) == Some(KEYCAP_END) {
            return (start + 3, true);
        }
        if next == Some(KEYCAP_END) {
            return (start + 2, true);
        }
        return (start + 1, false);
    }
    if next == Some(VS15_TEXT) {
        return (start + 2, false);
    }
    let base = is_emoji_base(ch);
    let explicit = base && next == Some(VS16_EMOJI);
    let modified = base && next.is_some_and(is_skin_tone);
    let mut emoji = explicit || modified || is_default_emoji(ch);
    let mut at = if emoji || base {
        consume_modifiers(chars, start + 1)
    } else {
        start + 1
    };
    while chars.get(at).map(|&(_, c)| c) == Some(ZWJ)
        && let Some(&(_, joined)) = chars.get(at + 1)
        && is_emoji_base(joined)
        && (emoji || base)
    {
        emoji = true;
        at = consume_modifiers(chars, at + 2);
    }
    (at, emoji)
}

const fn is_emoji_base(c: char) -> bool {
    is_default_emoji(c)
        || matches!(
            c as u32,
            0x00A9
                | 0x00AE
                | 0x203C
                | 0x2049
                | 0x2122
                | 0x2139
                | 0x2194..=0x2199
                | 0x21A9..=0x21AA
                | 0x2328
                | 0x23CF
                | 0x23ED..=0x23EF
                | 0x23F1..=0x23F2
                | 0x23F8..=0x23FA
                | 0x24C2
                | 0x25AA..=0x25AB
                | 0x25B6
                | 0x25C0
                | 0x25FB..=0x25FC
                | 0x2600..=0x27BF
                | 0x2934..=0x2935
                | 0x2B05..=0x2B07
                | 0x3030
                | 0x303D
                | 0x3297
                | 0x3299
                | 0x1F000..=0x1FAFF
        )
}

fn consume_modifiers(chars: &[(usize, char)], mut at: usize) -> usize {
    while let Some(&(_, c)) = chars.get(at) {
        if c == VS16_EMOJI || is_skin_tone(c) || is_tag_spec(c) {
            at += 1;
        } else {
            break;
        }
    }
    at
}

const fn is_regional_indicator(c: char) -> bool {
    matches!(c, '\u{1F1E6}'..='\u{1F1FF}')
}

const fn is_keycap_base(c: char) -> bool {
    matches!(c, '0'..='9' | '#' | '*')
}

const fn is_skin_tone(c: char) -> bool {
    matches!(c, '\u{1F3FB}'..='\u{1F3FF}')
}

const fn is_tag_spec(c: char) -> bool {
    matches!(c, '\u{E0020}'..='\u{E007F}')
}

const fn is_default_emoji(c: char) -> bool {
    matches!(
        c as u32,
        0x231A..=0x231B
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD..=0x25FE
            | 0x2614..=0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2..=0x26F3
            | 0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A..=0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x1F004
            | 0x1F0CF
            | 0x1F18E
            | 0x1F191..=0x1F19A
            | 0x1F201
            | 0x1F21A
            | 0x1F22F
            | 0x1F232..=0x1F236
            | 0x1F238..=0x1F23A
            | 0x1F250..=0x1F251
            | 0x1F300..=0x1F320
            | 0x1F32D..=0x1F335
            | 0x1F337..=0x1F37C
            | 0x1F37E..=0x1F393
            | 0x1F3A0..=0x1F3CA
            | 0x1F3CF..=0x1F3D3
            | 0x1F3E0..=0x1F3F0
            | 0x1F3F4
            | 0x1F3F8..=0x1F43E
            | 0x1F440
            | 0x1F442..=0x1F4FC
            | 0x1F4FF..=0x1F53D
            | 0x1F54B..=0x1F54E
            | 0x1F550..=0x1F567
            | 0x1F57A
            | 0x1F595..=0x1F596
            | 0x1F5A4
            | 0x1F5FB..=0x1F64F
            | 0x1F680..=0x1F6C5
            | 0x1F6CC
            | 0x1F6D0..=0x1F6D2
            | 0x1F6D5..=0x1F6D7
            | 0x1F6DC..=0x1F6DF
            | 0x1F6EB..=0x1F6EC
            | 0x1F6F4..=0x1F6FC
            | 0x1F7E0..=0x1F7EB
            | 0x1F7F0
            | 0x1F90C..=0x1F93A
            | 0x1F93C..=0x1F945
            | 0x1F947..=0x1F9FF
            | 0x1FA70..=0x1FA7C
            | 0x1FA80..=0x1FA89
            | 0x1FA8F..=0x1FAC6
            | 0x1FACE..=0x1FADC
            | 0x1FADF..=0x1FAE9
            | 0x1FAF0..=0x1FAF8
    )
}

#[cfg(test)]
mod tests {
    use super::presentation_ranges;

    fn slices(text: &str) -> Vec<&str> {
        presentation_ranges(text)
            .into_iter()
            .map(|r| &text[r])
            .collect()
    }

    #[test]
    fn detects_emoji_sequences_without_swallowing_plain_text() {
        assert_eq!(slices("hi \u{1F600} ok"), vec!["\u{1F600}"]);
        assert_eq!(slices("\u{2764}\u{FE0F}"), vec!["\u{2764}\u{FE0F}"]);
        assert!(slices("\u{2764}\u{FE0E}").is_empty());
        assert_eq!(
            slices("1\u{FE0F}\u{20E3} #\u{20E3}"),
            vec!["1\u{FE0F}\u{20E3}", "#\u{20E3}"]
        );
        assert_eq!(slices("\u{1F1FA}\u{1F1F8}"), vec!["\u{1F1FA}\u{1F1F8}"]);
        assert_eq!(
            slices("\u{2764}\u{200D}\u{1F525}"),
            vec!["\u{2764}\u{200D}\u{1F525}"]
        );
        assert_eq!(
            slices("\u{1F469}\u{200D}\u{2695}\u{FE0F}"),
            vec!["\u{1F469}\u{200D}\u{2695}\u{FE0F}"]
        );
        assert_eq!(slices("\u{1F600}\u{200D}abc"), vec!["\u{1F600}"]);
        assert!(slices("a\u{FE0F}").is_empty());
        assert_eq!(slices("b\u{1F3FB}"), vec!["\u{1F3FB}"]);
        assert!(slices("12345 # *").is_empty());
    }
}
