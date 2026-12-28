//! White space around the caret, so that typed spaces stay visible.

use super::tree::is_space;

const NBSP: char = '\u{a0}';

/// Return the spaces that the page shows for `run`, which holds only white space.
fn visible_spaces(run: &str) -> Vec<char> {
    let mut shown = Vec::new();
    let mut after_space = false;
    for ch in run.chars() {
        if ch == NBSP || !after_space {
            shown.push(' ');
        }
        after_space = ch != NBSP;
    }
    shown
}

/// Put `insert` between `before` and `after`. Return the text and the byte of the caret in it.
///
/// The page shows a run of plain spaces as one space, and none at the end of a line. So some
/// spaces become no-break spaces, and white space that the page does not show goes away.
pub(super) fn join(
    before: &str,
    insert: &str,
    after: &str,
    at_start: bool,
    at_end: bool,
) -> (String, usize) {
    let is_blank = |ch: char| is_space(ch) || ch == NBSP;
    let head = before.trim_end_matches(is_blank);
    let tail = after.trim_start_matches(is_blank);
    let mut run_before = &before[head.len()..];
    if head.is_empty() && at_start {
        run_before = run_before.trim_start_matches(is_space);
    }
    let mut run_after = &after[..after.len() - tail.len()];
    if tail.is_empty() && at_end {
        run_after = run_after.trim_end_matches(is_space);
    }
    let mut middle = visible_spaces(run_before);
    middle.extend(insert.chars());
    let caret = middle.len();
    middle.extend(visible_spaces(run_after));

    let mut text = String::with_capacity(head.len() + tail.len() + middle.len() * 2);
    text.push_str(head);
    let is_line_start = head.is_empty() && at_start;
    let is_line_end = tail.is_empty() && at_end;
    let mut after_space = false;
    let mut caret_byte = text.len();
    for (index, &ch) in middle.iter().enumerate() {
        if index == caret {
            caret_byte = text.len();
        }
        if ch != ' ' && ch != NBSP {
            after_space = is_space(ch);
            text.push(ch);
            continue;
        }
        let is_edge = (index == 0 && is_line_start) || (index + 1 == middle.len() && is_line_end);
        if is_edge || after_space {
            text.push(NBSP);
            after_space = false;
        } else {
            text.push(' ');
            after_space = true;
        }
    }
    if caret == middle.len() {
        caret_byte = text.len();
    }
    text.push_str(tail);
    (text, caret_byte)
}

#[cfg(test)]
mod tests {
    use super::join;

    fn shown(before: &str, insert: &str, after: &str) -> String {
        let (mut text, caret) = join(before, insert, after, true, true);
        text.insert(caret, '|');
        text.replace('\u{a0}', "_")
    }

    #[test]
    fn typed_spaces_stay_visible() {
        assert_eq!(shown("a", " ", ""), "a_|");
        assert_eq!(shown("a\u{a0}", "b", ""), "a b|");
        assert_eq!(shown("a\u{a0}", " ", ""), "a _|");
        assert_eq!(shown("a \u{a0}", " ", ""), "a __|");
        assert_eq!(shown("a", " ", "b"), "a |b");
        assert_eq!(shown("a ", " ", "b"), "a _|b");
        assert_eq!(shown("", " ", "b"), "_|b");
    }

    #[test]
    fn hidden_white_space_does_not_become_visible() {
        assert_eq!(shown("\n   ", "x", "\n  "), "x|");
        assert_eq!(shown("a\n   ", "x", "b"), "a x|b");
        assert_eq!(shown("a", "x", "\n  "), "ax|");
        assert_eq!(shown("a ", "", ""), "a_|");
    }
}
