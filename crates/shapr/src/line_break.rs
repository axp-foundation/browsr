//! UAX #14 line breaking for CJK ideographs, Southeast Asian scripts, soft hyphens, and `white-space`.

/// Line break opportunity classification attached to a byte offset in UTF-8 text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BreakOpportunity {
    /// No line break allowed.
    None,
    /// Optional break opportunity (whitespace, CJK boundary, Thai syllable, ZWSP).
    Allowed,
    /// Soft hyphen (`\u{00AD}`): optional break that renders a visible hyphen when taken.
    SoftHyphen,
    /// Mandatory line break (`\n`, `\r\n`, `\u{2028}`, `\u{2029}`, etc.).
    Mandatory,
}

/// CSS `white-space` handling mode for line breaking.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WhiteSpaceMode {
    /// Collapse/wrap normally at break opportunities.
    #[default]
    Normal,
    /// Preserve spaces and break only at mandatory newlines.
    Pre,
    /// Never wrap at soft opportunities; break only on mandatory newlines.
    NoWrap,
    /// Preserve spaces and wrap at both mandatory newlines and soft opportunities.
    PreWrap,
}

/// Return UAX #14 line break opportunities as `(byte_offset, BreakOpportunity)`.
///
/// Covers mandatory breaks (`\n`, `\r\n`, `\u{2028}`, `\u{2029}`), soft hyphens (`\u{00AD}`),
/// spaces, zero-width spaces, hard hyphens, CJK ideographs (with kinsoku line-start/line-end
/// prohibition sets), and dictionary-free Thai/Lao/Khmer/Myanmar word boundaries.
#[must_use]
pub fn find_line_breaks(text: &str) -> Vec<(usize, BreakOpportunity)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        let next_ch = chars.get(i + 1).map(|&(_, c)| c);
        let prev_ch = i.checked_sub(1).and_then(|p| chars.get(p).map(|&(_, c)| c));
        let end_idx = byte_idx + ch.len_utf8();

        if ch == '\r' && next_ch == Some('\n') {
            out.push((end_idx + 1, BreakOpportunity::Mandatory));
            i += 2;
            continue;
        }
        if is_mandatory_break(ch) {
            out.push((end_idx, BreakOpportunity::Mandatory));
            i += 1;
            continue;
        }
        if ch == '\u{00AD}' {
            out.push((end_idx, BreakOpportunity::SoftHyphen));
            i += 1;
            continue;
        }
        if let Some(opp) = classify_soft_break(ch, prev_ch, next_ch) {
            out.push((end_idx, opp));
        }
        i += 1;
    }
    out
}

/// Wrap `text` into borrowed line slices using UAX #14 break opportunities and `white_space`.
#[must_use]
pub fn wrap_with_uax14(
    text: &str,
    max_width: f32,
    white_space: WhiteSpaceMode,
    measure: impl Fn(&str) -> f32,
) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let breaks = find_line_breaks(text);
    let allow_soft_wrap = matches!(
        white_space,
        WhiteSpaceMode::Normal | WhiteSpaceMode::PreWrap
    ) && max_width.is_finite()
        && max_width > 0.0;
    let trim_ends = white_space == WhiteSpaceMode::Normal;

    let mut lines = Vec::new();
    let mut line_start = 0usize;
    let mut last_soft: Option<usize> = None;

    for &(break_pos, opp) in &breaks {
        if opp == BreakOpportunity::Mandatory {
            let content_end = trim_trailing_newline(text, line_start, break_pos);
            let slice = maybe_trim(&text[line_start..content_end], trim_ends);
            lines.push(slice);
            line_start = break_pos;
            last_soft = None;
            continue;
        }
        if !allow_soft_wrap {
            continue;
        }
        let candidate = &text[line_start..break_pos];
        if measure(candidate) > max_width {
            if let Some(soft_pos) = last_soft {
                let slice = maybe_trim(&text[line_start..soft_pos], trim_ends);
                if !slice.is_empty() {
                    lines.push(slice);
                }
                line_start = soft_pos;
                last_soft = None;
                if measure(&text[line_start..break_pos]) <= max_width {
                    last_soft = Some(break_pos);
                }
            } else {
                let slice = maybe_trim(candidate, trim_ends);
                if !slice.is_empty() {
                    lines.push(slice);
                }
                line_start = break_pos;
                last_soft = None;
            }
        } else {
            last_soft = Some(break_pos);
        }
    }

    if line_start < text.len() {
        let tail = maybe_trim(&text[line_start..], trim_ends);
        if !tail.is_empty() {
            lines.push(tail);
        }
    }
    lines
}

fn classify_soft_break(
    ch: char,
    prev_ch: Option<char>,
    next_ch: Option<char>,
) -> Option<BreakOpportunity> {
    let next = next_ch?;
    if is_mandatory_break(next) {
        return None;
    }
    if ch == '\u{200B}' || ch == ' ' || ch == '\t' {
        return Some(BreakOpportunity::Allowed);
    }
    if ch == '-' && !matches!(next, '-' | ' ' | '\t') {
        return Some(BreakOpportunity::Allowed);
    }
    if is_ba_break_after(ch) && !is_no_break_before(next) && !is_glue_or_wj(next) {
        return Some(BreakOpportunity::Allowed);
    }
    if is_cjk_breakable(ch) && !is_no_break_before(next) && !is_no_break_after(ch) {
        return Some(BreakOpportunity::Allowed);
    }
    if is_cjk_breakable(next) && !is_no_break_after(ch) && !is_no_break_before(next) {
        return Some(BreakOpportunity::Allowed);
    }
    if is_sea_syllable_break(ch, prev_ch, next) {
        return Some(BreakOpportunity::Allowed);
    }
    None
}

fn is_mandatory_break(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

fn is_cjk_breakable(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{309F}'
            | '\u{30A0}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
    )
}

/// Return `true` when a line break between `prev` and `next` is prohibited by
/// UAX #14 / CSS Text 3 `line-break: strict` start-of-line or end-of-line rules.
pub fn is_prohibited_break(prev: char, next: char) -> bool {
    is_no_break_after(prev)
        || is_no_break_before(next)
        || is_glue_or_wj(prev)
        || is_glue_or_wj(next)
}

/// Characters with UAX #14 `BA` (Break After) property (breaking spaces, dashes,
/// visible word dividers, historic word separators, dandas, and terminating punctuation).
fn is_ba_break_after(ch: char) -> bool {
    matches!(
        ch,
        // Breaking spaces
        '\u{1680}'
            | '\u{2000}'..='\u{2006}'
            | '\u{2008}'..='\u{200A}'
            | '\u{205F}'
            // Hyphens and dashes
            | '\u{058A}'
            | '\u{2010}'
            | '\u{2012}'
            | '\u{2013}'
            | '\u{2E17}'
            // Visible word dividers
            | '\u{05BE}'
            | '\u{0F0B}'
            | '\u{1361}'
            | '\u{17D8}'
            | '\u{17DA}'
            | '\u{2027}'
            // Historic word separators
            | '\u{16EB}'..='\u{16ED}'
            | '\u{2056}'
            | '\u{2058}'..='\u{205B}'
            | '\u{205D}'..='\u{205E}'
            | '\u{2E19}'
            | '\u{2E2A}'..='\u{2E2D}'
            | '\u{2E30}'
            | '\u{10100}'..='\u{10102}'
            | '\u{1039F}'
            | '\u{103D0}'
            | '\u{1091F}'
            | '\u{12470}'
            // Dandas
            | '\u{0964}'..='\u{0965}'
            | '\u{0E5A}'..='\u{0E5B}'
            | '\u{104A}'..='\u{104B}'
            | '\u{1735}'..='\u{1736}'
            | '\u{17D4}'..='\u{17D5}'
            | '\u{1B5E}'..='\u{1B5F}'
            | '\u{A8CE}'..='\u{A8CF}'
            | '\u{AA5D}'..='\u{AA5F}'
            | '\u{10A56}'..='\u{10A57}'
            // Tibetan and other terminating punctuation
            | '\u{0F34}'
            | '\u{0F7F}'
            | '\u{0F85}'
            | '\u{0FBE}'..='\u{0FBF}'
            | '\u{0FD2}'
            | '\u{1804}'..='\u{1805}'
            | '\u{1B5A}'..='\u{1B5B}'
            | '\u{1B5D}'
            | '\u{1B60}'
            | '\u{1C3B}'..='\u{1C3F}'
            | '\u{1C7E}'..='\u{1C7F}'
            | '\u{2CFA}'..='\u{2CFC}'
            | '\u{2CFF}'
            | '\u{A60D}'
            | '\u{A60F}'
            | '\u{A92E}'..='\u{A92F}'
            | '\u{10A50}'..='\u{10A55}'
    )
}

/// Characters with UAX #14 `GL`/`WJ` (Glue / Word Joiner) non-breaking property.
fn is_glue_or_wj(ch: char) -> bool {
    matches!(
        ch,
        '\u{00A0}'
            | '\u{034F}'
            | '\u{0F08}'
            | '\u{0F0C}'
            | '\u{0F12}'
            | '\u{180E}'
            | '\u{2007}'
            | '\u{2011}'
            | '\u{202F}'
            | '\u{2060}'
            | '\u{FEFF}'
    )
}

/// Characters prohibited at the start of a wrapped line (UAX #14 CL/CP/EX/IN/NS).
fn is_no_break_before(ch: char) -> bool {
    matches!(
        ch,
        '、' | '。'
            | '，'
            | '．'
            | '！'
            | '？'
            | '‼'
            | '⁇'
            | '⁈'
            | '⁉'
            | '・'
            | '･'
            | '）'
            | '】'
            | '』'
            | '」'
            | '》'
            | '〉'
            | '；'
            | '：'
            | '\u{2024}'
            | '\u{2025}'
            | '\u{2026}'
            | '\u{22EF}'
            | '\u{FE19}'
            | '\u{3005}'
            | '\u{303B}'
            | '\u{309D}'
            | '\u{309E}'
            | '\u{30FD}'
            | '\u{30FE}'
            | '.'
            | ','
            | '!'
            | '?'
            | ';'
            | ':'
            | ')'
            | ']'
            | '}'
    )
}

/// Characters prohibited at the end of a wrapped line (UAX #14 OP and PR AFW before ID).
fn is_no_break_after(ch: char) -> bool {
    matches!(
        ch,
        '（' | '【'
            | '『'
            | '「'
            | '《'
            | '〈'
            | '('
            | '['
            | '{'
            | '\u{00B1}'
            | '\u{20AC}'
            | '\u{2116}'
            | '\u{FE69}'
            | '\u{FF04}'
            | '\u{FFE1}'
            | '\u{FFE5}'
            | '\u{FFE6}'
    )
}

/// Dictionary-free Thai/Lao/Khmer/Myanmar syllable boundary heuristic.
fn is_sea_syllable_break(ch: char, _prev_ch: Option<char>, next: char) -> bool {
    // Allow breaks before a new base consonant when the previous char is a vowel/tone/final.
    if is_thai_char(ch) && is_thai_char(next) {
        let prev_ends_syllable = is_thai_trailing_vowel_or_mark(ch);
        let next_starts_syllable = is_thai_consonant(next) || is_thai_leading_vowel(next);
        return prev_ends_syllable && next_starts_syllable;
    }
    if is_sea_other(ch) && is_sea_other(next) {
        return ch.is_alphanumeric() && is_sea_consonant_other(next);
    }
    false
}

fn is_thai_char(ch: char) -> bool {
    matches!(ch, '\u{0E00}'..='\u{0E7F}')
}

fn is_thai_consonant(ch: char) -> bool {
    matches!(ch, '\u{0E01}'..='\u{0E2E}')
}

fn is_thai_leading_vowel(ch: char) -> bool {
    matches!(ch, '\u{0E40}'..='\u{0E44}')
}

fn is_thai_trailing_vowel_or_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{0E30}'..='\u{0E3A}' | '\u{0E45}'..='\u{0E4E}'
    )
}

fn is_sea_other(ch: char) -> bool {
    matches!(
        ch,
        '\u{0E80}'..='\u{0EFF}' | '\u{1000}'..='\u{109F}' | '\u{1780}'..='\u{17FF}'
    )
}

fn is_sea_consonant_other(ch: char) -> bool {
    matches!(
        ch,
        '\u{0E81}'..='\u{0EAE}' | '\u{1000}'..='\u{102A}' | '\u{1780}'..='\u{17A2}'
    )
}

fn trim_trailing_newline(text: &str, start: usize, end: usize) -> usize {
    let slice = &text[start..end];
    if let Some(stripped) = slice.strip_suffix("\r\n") {
        start + stripped.len()
    } else if let Some(stripped) = slice
        .strip_suffix('\n')
        .or_else(|| slice.strip_suffix('\r'))
        .or_else(|| slice.strip_suffix('\u{2028}'))
        .or_else(|| slice.strip_suffix('\u{2029}'))
        .or_else(|| slice.strip_suffix('\u{0085}'))
        .or_else(|| slice.strip_suffix('\u{000B}'))
        .or_else(|| slice.strip_suffix('\u{000C}'))
    {
        start + stripped.len()
    } else {
        end
    }
}

fn maybe_trim(s: &str, trim: bool) -> &str {
    if trim { s.trim_end() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cjk_soft_hyphen_and_mandatory_breaks() {
        let cjk = "日本語のテキスト。";
        let breaks = find_line_breaks(cjk);
        assert!(
            breaks
                .iter()
                .any(|&(_, opp)| opp == BreakOpportunity::Allowed)
        );
        // Must not break before Japanese full stop '。'.
        let period_pos = cjk.find('。').expect("period");
        assert!(!breaks.iter().any(|&(pos, _)| pos == period_pos));

        let shy = "super\u{00AD}cali";
        let shy_breaks = find_line_breaks(shy);
        assert!(
            shy_breaks
                .iter()
                .any(|&(_, opp)| opp == BreakOpportunity::SoftHyphen)
        );

        let lines = "a\nb\r\nc";
        let line_breaks: Vec<_> = find_line_breaks(lines)
            .into_iter()
            .filter(|&(_, opp)| opp == BreakOpportunity::Mandatory)
            .collect();
        assert_eq!(line_breaks.len(), 2);
    }

    #[test]
    fn finds_thai_syllable_break_opportunities() {
        // "สวัสดีครับ" -> contains Thai trailing vowel/mark before consonant.
        let thai = "ภาษาไทย";
        let breaks = find_line_breaks(thai);
        assert!(
            breaks
                .iter()
                .any(|&(_, opp)| opp == BreakOpportunity::Allowed)
        );
    }

    #[test]
    fn respects_white_space_modes() {
        let text = "one two three\nfour";
        let measure = |s: &str| s.chars().count() as f32 * 10.0;

        let nowrap = wrap_with_uax14(text, 50.0, WhiteSpaceMode::NoWrap, measure);
        assert_eq!(nowrap, vec!["one two three", "four"]);

        let pre = wrap_with_uax14("  a b  \nc", 30.0, WhiteSpaceMode::Pre, measure);
        assert_eq!(pre, vec!["  a b  ", "c"]);

        let wrapped = wrap_with_uax14("one two three", 75.0, WhiteSpaceMode::Normal, measure);
        assert_eq!(wrapped.len(), 2);
        assert_eq!(wrapped[0], "one");
    }

    #[test]
    fn prohibits_break_before_centred_punctuation_strict() {
        let chars = [
            '\u{30FB}', '\u{FF1A}', '\u{FF1B}', '\u{FF65}', '\u{203C}', '\u{2047}', '\u{2048}',
            '\u{2049}', '\u{FF01}', '\u{FF1F}',
        ];
        for ch in chars {
            let text = format!("文文文文文文{ch}字字");
            let punct_pos = text.find(ch).expect("punct");
            let breaks = find_line_breaks(&text);
            assert!(
                !breaks.iter().any(|&(pos, _)| pos == punct_pos),
                "must not break before U+{:04X}",
                ch as u32
            );
            assert!(is_prohibited_break('文', ch));
        }
    }

    #[test]
    fn allows_break_before_and_prohibits_after_pr_afw() {
        let chars = [
            '\u{00B1}', '\u{20AC}', '\u{2116}', '\u{FE69}', '\u{FF04}', '\u{FFE1}', '\u{FFE5}',
            '\u{FFE6}',
        ];
        for ch in chars {
            let text = format!("文文文文文文{ch}字字");
            let pr_pos = text.find(ch).expect("pr");
            let after_pr_pos = pr_pos + ch.len_utf8();
            let breaks = find_line_breaks(&text);
            assert!(
                breaks
                    .iter()
                    .any(|&(pos, opp)| pos == pr_pos && opp == BreakOpportunity::Allowed),
                "must allow break before U+{:04X}",
                ch as u32
            );
            assert!(
                !breaks.iter().any(|&(pos, _)| pos == after_pr_pos),
                "must not break after U+{:04X} before ideograph",
                ch as u32
            );
            assert!(is_prohibited_break(ch, '字'));
        }
    }

    #[test]
    fn prohibits_break_before_iteration_and_inseparable_marks_strict() {
        let chars = [
            '\u{3005}', '\u{303B}', '\u{309D}', '\u{309E}', '\u{30FD}', '\u{30FE}', '\u{2024}',
            '\u{2025}', '\u{2026}', '\u{22EF}', '\u{FE19}',
        ];
        for ch in chars {
            let text = format!("文文文文文文{ch}字字");
            let mark_pos = text.find(ch).expect("mark");
            let breaks = find_line_breaks(&text);
            assert!(
                !breaks.iter().any(|&(pos, _)| pos == mark_pos),
                "must not break before U+{:04X}",
                ch as u32
            );
            assert!(is_prohibited_break('文', ch));
        }
    }

    #[test]
    fn allows_break_after_uax14_ba_characters() {
        let chars = [
            '\u{2003}', '\u{05BE}', '\u{205D}', '\u{0964}', '\u{AA5E}', '\u{1B5D}', '\u{A92E}',
        ];
        for ch in chars {
            let text = format!("aaa{ch}bbb");
            let after_pos = text.find(ch).expect("ba") + ch.len_utf8();
            let breaks = find_line_breaks(&text);
            assert!(
                breaks
                    .iter()
                    .any(|&(pos, opp)| pos == after_pos && opp == BreakOpportunity::Allowed),
                "must allow break after U+{:04X}",
                ch as u32
            );
        }
        // Glue / Word Joiner must suppress break after BA.
        let glued = "aaa\u{2003}\u{2060}bbb";
        let after_space = glued.find('\u{2003}').expect("sp") + '\u{2003}'.len_utf8();
        assert!(
            !find_line_breaks(glued)
                .iter()
                .any(|&(pos, _)| pos == after_space)
        );
    }
}
