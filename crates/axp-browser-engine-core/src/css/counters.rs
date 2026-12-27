//! CSS Lists and Counters Level 3 scope stack, formatting, and `content` evaluation.

use crate::dom::SlabDom;

use super::pseudo_props::{ContentItem, CounterOp, ListStyleType, QuotesSpec};
use super::style_map::FxHashMap;

const LOWER_ROMAN_TABLE: &[(u32, &str)] = &[
    (1000, "m"),
    (900, "cm"),
    (500, "d"),
    (400, "cd"),
    (100, "c"),
    (90, "xc"),
    (50, "l"),
    (40, "xl"),
    (10, "x"),
    (9, "ix"),
    (5, "v"),
    (4, "iv"),
    (1, "i"),
];

const UPPER_ROMAN_TABLE: &[(u32, &str)] = &[
    (1000, "M"),
    (900, "CM"),
    (500, "D"),
    (400, "CD"),
    (100, "C"),
    (90, "XC"),
    (50, "L"),
    (40, "XL"),
    (10, "X"),
    (9, "IX"),
    (5, "V"),
    (4, "IV"),
    (1, "I"),
];

/// Nested CSS counter scope stack tracking counter instances and quote depth.
///
/// Call [`Self::push_scope`] when entering an element scope and [`Self::pop_scope`]
/// when leaving it. Within a scope frame:
/// - [`Self::reset`] creates a new counter instance (replacing an existing instance
///   created in the exact same frame).
/// - [`Self::increment`] and [`Self::set`] mutate the innermost instance, or create
///   one in the current frame when absent.
#[derive(Debug, Clone)]
pub struct CounterScope {
    stacks: FxHashMap<String, Vec<i32>>,
    frames: Vec<Vec<String>>,
    quote_depth: usize,
}

impl Default for CounterScope {
    fn default() -> Self {
        Self::new()
    }
}

impl CounterScope {
    /// Create an empty counter scope with a root scope frame.
    #[must_use]
    pub fn new() -> Self {
        Self {
            stacks: FxHashMap::default(),
            frames: vec![Vec::new()],
            quote_depth: 0,
        }
    }

    /// Push a new nested scope frame.
    pub fn push_scope(&mut self) {
        self.frames.push(Vec::new());
    }

    /// Pop the innermost scope frame, removing counter instances created in it.
    ///
    /// Keeps the root frame intact if called at top level.
    pub fn pop_scope(&mut self) {
        if self.frames.len() <= 1 {
            return;
        }
        let Some(created) = self.frames.pop() else {
            return;
        };
        for name in created.into_iter().rev() {
            if let Some(stack) = self.stacks.get_mut(&name) {
                stack.pop();
                if stack.is_empty() {
                    self.stacks.remove(&name);
                }
            }
        }
    }

    /// Create a new counter instance initialized to `value` in the current scope frame.
    ///
    /// If the current frame already created a counter with `name`, updates that instance
    /// in place per CSS Lists Level 3 duplicate-name rules.
    pub fn reset(&mut self, name: &str, value: i32) {
        let already_created = self
            .frames
            .last()
            .is_some_and(|frame| frame.iter().any(|existing| existing == name));
        if already_created && let Some(top) = self.stacks.get_mut(name).and_then(|s| s.last_mut()) {
            *top = value;
            return;
        }
        self.stacks.entry(name.to_owned()).or_default().push(value);
        if let Some(frame) = self.frames.last_mut() {
            frame.push(name.to_owned());
        }
    }

    /// Add `delta` to the innermost instance of `name`, creating one from `0` if absent.
    pub fn increment(&mut self, name: &str, delta: i32) {
        if let Some(top) = self.stacks.get_mut(name).and_then(|s| s.last_mut()) {
            *top = top.saturating_add(delta);
            return;
        }
        self.reset(name, delta);
    }

    /// Set the innermost instance of `name` to `value`, creating one if absent.
    pub fn set(&mut self, name: &str, value: i32) {
        if let Some(top) = self.stacks.get_mut(name).and_then(|s| s.last_mut()) {
            *top = value;
            return;
        }
        self.reset(name, value);
    }

    /// Apply a sequence of `counter-reset` operations in declaration order.
    pub fn reset_all(&mut self, ops: &[CounterOp]) {
        for op in ops {
            self.reset(&op.name, op.value);
        }
    }

    /// Apply a sequence of `counter-increment` operations in declaration order.
    pub fn increment_all(&mut self, ops: &[CounterOp]) {
        for op in ops {
            self.increment(&op.name, op.value);
        }
    }

    /// Apply a sequence of `counter-set` operations in declaration order.
    pub fn set_all(&mut self, ops: &[CounterOp]) {
        for op in ops {
            self.set(&op.name, op.value);
        }
    }

    /// Return the current innermost integer value for `name`, if instantiated.
    #[must_use]
    pub fn value(&self, name: &str) -> Option<i32> {
        self.stacks.get(name).and_then(|s| s.last()).copied()
    }

    /// Return the number of nested instances of `name` currently in scope.
    #[must_use]
    pub fn depth(&self, name: &str) -> usize {
        self.stacks.get(name).map_or(0, Vec::len)
    }

    /// Return the current quote nesting depth.
    #[must_use]
    pub const fn quote_depth(&self) -> usize {
        self.quote_depth
    }

    /// Increment quote nesting depth.
    pub fn open_quote(&mut self) {
        self.quote_depth = self.quote_depth.saturating_add(1);
    }

    /// Decrement quote nesting depth, clamping at `0`.
    pub fn close_quote(&mut self) {
        self.quote_depth = self.quote_depth.saturating_sub(1);
    }

    /// Evaluate `counter(name, style)` using `0` when `name` is not in scope.
    #[must_use]
    pub fn eval_counter(&self, name: &str, style: &ListStyleType) -> String {
        let val = self.value(name).unwrap_or(0);
        format_counter_value(val, style)
    }

    /// Evaluate `counters(name, sep, style)`, joining nested instances outermost-first.
    #[must_use]
    pub fn eval_counters(&self, name: &str, sep: &str, style: &ListStyleType) -> String {
        let Some(stack) = self.stacks.get(name) else {
            return format_counter_value(0, style);
        };
        if stack.is_empty() {
            return format_counter_value(0, style);
        }
        let mut out = String::new();
        for (idx, &val) in stack.iter().enumerate() {
            if idx > 0 {
                out.push_str(sep);
            }
            out.push_str(&format_counter_value(val, style));
        }
        out
    }
}

/// Format an integer counter value using the specified [`ListStyleType`].
#[must_use]
pub fn format_counter_value(n: i32, style: &ListStyleType) -> String {
    match style {
        ListStyleType::None => String::new(),
        ListStyleType::Disc => "\u{2022}".to_owned(),
        ListStyleType::Circle => "\u{25e6}".to_owned(),
        ListStyleType::Square => "\u{25aa}".to_owned(),
        ListStyleType::String(s) => s.clone(),
        ListStyleType::Decimal => n.to_string(),
        ListStyleType::DecimalLeadingZero => format_decimal_leading_zero(n),
        ListStyleType::LowerAlpha => format_alpha(n, false),
        ListStyleType::UpperAlpha => format_alpha(n, true),
        ListStyleType::LowerRoman => format_roman(n, LOWER_ROMAN_TABLE),
        ListStyleType::UpperRoman => format_roman(n, UPPER_ROMAN_TABLE),
        ListStyleType::Custom(name) => match name.to_ascii_lowercase().as_str() {
            "lower-latin" => format_alpha(n, false),
            "upper-latin" => format_alpha(n, true),
            "disclosure-open" => "\u{25be}".to_owned(),
            "disclosure-closed" => "\u{25b8}".to_owned(),
            _ => n.to_string(),
        },
        ListStyleType::Symbols(_) => n.to_string(),
    }
}

/// Evaluate a CSS `content` item list against a DOM slot using default `auto` quotes.
#[must_use]
pub fn evaluate_content(
    items: &[ContentItem],
    dom: &SlabDom,
    slot: u32,
    counters: &mut CounterScope,
) -> String {
    evaluate_content_with_quotes(items, dom, slot, counters, &QuotesSpec::Auto)
}

/// Evaluate a CSS `content` item list against a DOM slot with an explicit [`QuotesSpec`].
#[must_use]
pub fn evaluate_content_with_quotes(
    items: &[ContentItem],
    dom: &SlabDom,
    slot: u32,
    counters: &mut CounterScope,
    quotes: &QuotesSpec,
) -> String {
    let mut out = String::new();
    for item in items {
        match item {
            ContentItem::String(s) => out.push_str(s),
            ContentItem::Attr(name) => {
                if let Some(val) = dom.get(slot).and_then(|node| node.attr(name)) {
                    out.push_str(val);
                }
            }
            ContentItem::Counter { name, style } => {
                out.push_str(&counters.eval_counter(name, style));
            }
            ContentItem::Counters {
                name,
                separator,
                style,
            } => {
                out.push_str(&counters.eval_counters(name, separator, style));
            }
            ContentItem::OpenQuote => {
                let (open, _) = quotes.pair_for_depth(counters.quote_depth());
                out.push_str(open);
                counters.open_quote();
            }
            ContentItem::CloseQuote => {
                if counters.quote_depth() > 0 {
                    counters.close_quote();
                    let (_, close) = quotes.pair_for_depth(counters.quote_depth());
                    out.push_str(close);
                }
            }
            ContentItem::NoOpenQuote => counters.open_quote(),
            ContentItem::NoCloseQuote => counters.close_quote(),
        }
    }
    out
}

fn format_decimal_leading_zero(n: i32) -> String {
    let mag = n.unsigned_abs();
    if n < 0 {
        format!("-{mag:02}")
    } else {
        format!("{mag:02}")
    }
}

fn format_alpha(n: i32, uppercase: bool) -> String {
    if n <= 0 {
        return n.to_string();
    }
    let base = if uppercase { b'A' } else { b'a' };
    let mut rem = u64::from(n.unsigned_abs());
    let mut buf = Vec::new();
    while rem > 0 {
        rem -= 1;
        buf.push(char::from(base + (rem % 26) as u8));
        rem /= 26;
    }
    buf.reverse();
    buf.into_iter().collect()
}

fn format_roman(n: i32, table: &[(u32, &str)]) -> String {
    if !(1..=3999).contains(&n) {
        return n.to_string();
    }
    let mut rem = n.unsigned_abs();
    let mut out = String::new();
    for &(value, symbol) in table {
        while rem >= value {
            out.push_str(symbol);
            rem -= value;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::dom::NodeKind;

    use super::super::pseudo_props::ContentValue;
    use super::*;

    #[test]
    fn counter_formatting_covers_all_styles() {
        assert_eq!(format_counter_value(42, &ListStyleType::Decimal), "42");
        assert_eq!(format_counter_value(-3, &ListStyleType::Decimal), "-3");
        assert_eq!(
            format_counter_value(0, &ListStyleType::DecimalLeadingZero),
            "00"
        );
        assert_eq!(
            format_counter_value(5, &ListStyleType::DecimalLeadingZero),
            "05"
        );
        assert_eq!(
            format_counter_value(12, &ListStyleType::DecimalLeadingZero),
            "12"
        );
        assert_eq!(
            format_counter_value(-5, &ListStyleType::DecimalLeadingZero),
            "-05"
        );

        assert_eq!(format_counter_value(1, &ListStyleType::LowerAlpha), "a");
        assert_eq!(format_counter_value(26, &ListStyleType::LowerAlpha), "z");
        assert_eq!(format_counter_value(27, &ListStyleType::LowerAlpha), "aa");
        assert_eq!(format_counter_value(52, &ListStyleType::UpperAlpha), "AZ");
        assert_eq!(format_counter_value(703, &ListStyleType::UpperAlpha), "AAA");
        assert_eq!(format_counter_value(0, &ListStyleType::LowerAlpha), "0");

        assert_eq!(format_counter_value(4, &ListStyleType::LowerRoman), "iv");
        assert_eq!(format_counter_value(14, &ListStyleType::LowerRoman), "xiv");
        assert_eq!(
            format_counter_value(1994, &ListStyleType::UpperRoman),
            "MCMXCIV"
        );
        assert_eq!(
            format_counter_value(3999, &ListStyleType::LowerRoman),
            "mmmcmxcix"
        );
        assert_eq!(format_counter_value(0, &ListStyleType::LowerRoman), "0");
        assert_eq!(
            format_counter_value(4000, &ListStyleType::UpperRoman),
            "4000"
        );

        assert_eq!(format_counter_value(1, &ListStyleType::Disc), "\u{2022}");
        assert_eq!(format_counter_value(1, &ListStyleType::Circle), "\u{25e6}");
        assert_eq!(format_counter_value(1, &ListStyleType::Square), "\u{25aa}");
        assert_eq!(format_counter_value(1, &ListStyleType::None), "");
        assert_eq!(
            format_counter_value(1, &ListStyleType::String("-> ".to_owned())),
            "-> "
        );
    }

    #[test]
    fn counter_scoping_and_nesting() {
        let mut cs = CounterScope::new();
        assert_eq!(cs.eval_counter("item", &ListStyleType::Decimal), "0");
        assert_eq!(cs.eval_counters("item", ".", &ListStyleType::Decimal), "0");

        cs.reset("item", 0);
        cs.increment("item", 1);
        assert_eq!(cs.eval_counter("item", &ListStyleType::Decimal), "1");

        // Nested scope creates a shadowed instance for `counters()`.
        cs.push_scope();
        cs.reset("item", 0);
        cs.increment("item", 1);
        assert_eq!(
            cs.eval_counters("item", ".", &ListStyleType::Decimal),
            "1.1"
        );
        cs.increment("item", 1);
        assert_eq!(
            cs.eval_counters("item", ".", &ListStyleType::Decimal),
            "1.2"
        );
        cs.set("item", 5);
        assert_eq!(
            cs.eval_counters("item", ".", &ListStyleType::Decimal),
            "1.5"
        );
        cs.pop_scope();

        // Outer instance survives popping the nested scope.
        assert_eq!(cs.depth("item"), 1);
        cs.increment("item", 1);
        assert_eq!(cs.eval_counter("item", &ListStyleType::Decimal), "2");

        // Duplicate reset inside the same frame replaces in place.
        cs.push_scope();
        cs.reset("dup", 1);
        cs.reset("dup", 4);
        assert_eq!(cs.depth("dup"), 1);
        assert_eq!(cs.eval_counter("dup", &ListStyleType::Decimal), "4");
        cs.pop_scope();
        assert_eq!(cs.value("dup"), None);
    }

    #[test]
    fn evaluates_content_with_counters_attr_and_quotes() {
        let mut dom = SlabDom::new();
        let slot = dom.alloc_slot(
            NodeKind::Element {
                tag: "h2".to_owned(),
            },
            vec![("data-label".to_owned(), "Overview".to_owned())],
        );
        let mut cs = CounterScope::new();
        cs.reset("section", 0);
        cs.increment("section", 3);

        let parsed = ContentValue::parse(r#"counter(section) ". " attr(data-label)"#).unwrap();
        let ContentValue::Items(items) = parsed else {
            panic!("expected items");
        };
        assert_eq!(evaluate_content(&items, &dom, slot, &mut cs), "3. Overview");

        let quotes = QuotesSpec::parse(r#""«" "»" "‹" "›""#).unwrap();
        let q_items = match ContentValue::parse(
            r#"open-quote "a" open-quote "b" close-quote close-quote close-quote"#,
        )
        .unwrap()
        {
            ContentValue::Items(v) => v,
            _ => panic!("expected items"),
        };
        assert_eq!(
            evaluate_content_with_quotes(&q_items, &dom, slot, &mut cs, &quotes),
            "«a‹b›»"
        );
        assert_eq!(cs.quote_depth(), 0);
    }
}
