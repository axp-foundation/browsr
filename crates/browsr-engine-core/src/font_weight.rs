//! Pure CSS `@font-face` `font-weight` range and single-value parser.

/// Parse a CSS `@font-face` `font-weight` descriptor (single value or two-value range).
///
/// Supports `normal`, `bold`, numeric values in `[1, 1000]`, and `calc(...)` expressions.
/// Rejects `NaN`, non-finite, and out-of-bounds results.
#[must_use]
pub(crate) fn parse_font_weight_range(val: &str) -> Option<(u16, u16)> {
    let tokens = split_top_level_ws(val)?;
    if tokens.is_empty() || tokens.len() > 2 {
        return None;
    }
    let first = parse_single_font_weight(tokens[0])?;
    if let Some(&second_raw) = tokens.get(1) {
        let second = parse_single_font_weight(second_raw)?;
        return Some((first.min(second), first.max(second)));
    }
    Some((first, first))
}

/// Parse a single CSS `@font-face` `font-weight` value (`normal`, `bold`, number, or `calc(...)`).
#[must_use]
pub(crate) fn parse_single_font_weight(tok: &str) -> Option<u16> {
    let t = tok.trim();
    if t.eq_ignore_ascii_case("normal") {
        return Some(400);
    }
    if t.eq_ignore_ascii_case("bold") {
        return Some(700);
    }
    let num = if t.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("calc(")) {
        let inner = t.strip_suffix(')')?.get(5..)?;
        eval_weight_math_expr(inner)?
    } else {
        t.parse::<f64>().ok()?
    };
    if !num.is_finite() || !(1.0..=1000.0).contains(&num) {
        return None;
    }
    Some(num.round() as u16)
}

fn split_top_level_ws(input: &str) -> Option<Vec<&str>> {
    let mut tokens = Vec::new();
    let mut depth = 0usize;
    let mut start: Option<usize> = None;
    for (idx, ch) in input.char_indices() {
        match ch {
            '(' => {
                if start.is_none() {
                    start = Some(idx);
                }
                depth += 1;
            }
            ')' => {
                depth = depth.checked_sub(1)?;
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    tokens.push(&input[s..idx]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(idx);
                }
            }
        }
    }
    if depth != 0 {
        return None;
    }
    if let Some(s) = start {
        tokens.push(&input[s..]);
    }
    Some(tokens)
}

struct WeightMathParser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> WeightMathParser<'a> {
    fn skip_ws(&mut self) {
        while let Some(b) = self.src.as_bytes().get(self.pos) {
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn parse_expr(&mut self, depth: usize) -> Option<f64> {
        if depth > 32 {
            return None;
        }
        let mut lhs = self.parse_term(depth + 1)?;
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    lhs += self.parse_term(depth + 1)?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    lhs -= self.parse_term(depth + 1)?;
                }
                _ => return Some(lhs),
            }
        }
    }

    fn parse_term(&mut self, depth: usize) -> Option<f64> {
        if depth > 32 {
            return None;
        }
        let mut lhs = self.parse_factor(depth + 1)?;
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    lhs *= self.parse_factor(depth + 1)?;
                }
                Some(b'/') => {
                    self.pos += 1;
                    lhs /= self.parse_factor(depth + 1)?;
                }
                _ => return Some(lhs),
            }
        }
    }

    fn parse_factor(&mut self, depth: usize) -> Option<f64> {
        if depth > 32 {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b'+' => {
                self.pos += 1;
                self.parse_factor(depth + 1)
            }
            b'-' => {
                self.pos += 1;
                Some(-self.parse_factor(depth + 1)?)
            }
            b'(' => {
                self.pos += 1;
                let val = self.parse_expr(depth + 1)?;
                self.skip_ws();
                if self.peek() != Some(b')') {
                    return None;
                }
                self.pos += 1;
                Some(val)
            }
            b'0'..=b'9' | b'.' => self.parse_number(),
            _ => self.parse_ident_or_fn(depth + 1),
        }
    }

    fn parse_number(&mut self) -> Option<f64> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || b == b'.' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if let Some(b'e' | b'E') = self.peek() {
            let exp_start = self.pos;
            self.pos += 1;
            if let Some(b'+' | b'-') = self.peek() {
                self.pos += 1;
            }
            let digits_start = self.pos;
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.pos == digits_start {
                self.pos = exp_start;
            }
        }
        if let Some(b) = self.peek()
            && (b.is_ascii_alphabetic() || b == b'%' || b == b'_')
        {
            return None;
        }
        self.src.get(start..self.pos)?.parse::<f64>().ok()
    }

    fn parse_ident_or_fn(&mut self, depth: usize) -> Option<f64> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        let ident = self.src.get(start..self.pos)?;
        self.skip_ws();
        if self.peek() != Some(b'(') {
            return match ident.to_ascii_lowercase().as_str() {
                "nan" => Some(f64::NAN),
                "infinity" => Some(f64::INFINITY),
                _ => None,
            };
        }
        self.pos += 1;
        let mut args = Vec::new();
        loop {
            args.push(self.parse_expr(depth + 1)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b')') => {
                    self.pos += 1;
                    break;
                }
                _ => return None,
            }
        }
        match ident.to_ascii_lowercase().as_str() {
            "calc" if args.len() == 1 => Some(args[0]),
            "min" if !args.is_empty() => args.into_iter().reduce(f64::min),
            "max" if !args.is_empty() => args.into_iter().reduce(f64::max),
            "clamp" if args.len() == 3 => Some(args[1].min(args[2]).max(args[0])),
            _ => None,
        }
    }
}

fn eval_weight_math_expr(expr: &str) -> Option<f64> {
    let mut parser = WeightMathParser { src: expr, pos: 0 };
    let val = parser.parse_expr(0)?;
    parser.skip_ws();
    (parser.pos == expr.len()).then_some(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_font_weight_range_evaluates_calc_and_rejects_invalid() {
        assert_eq!(parse_font_weight_range("normal"), Some((400, 400)));
        assert_eq!(parse_font_weight_range("bold"), Some((700, 700)));
        assert_eq!(parse_font_weight_range("calc(400 + 500)"), Some((900, 900)));
        assert_eq!(
            parse_font_weight_range("calc(200 + 100) calc(700 + 200)"),
            Some((300, 900))
        );
        assert_eq!(parse_font_weight_range("calc(900)"), Some((900, 900)));
        assert_eq!(
            parse_font_weight_range("calc(min(1000, 950) - 50)"),
            Some((900, 900))
        );
        assert_eq!(parse_font_weight_range("calc(0 / 0)"), None);
        assert_eq!(parse_font_weight_range("calc(1 / 0)"), None);
        assert_eq!(parse_font_weight_range("calc(NaN)"), None);
        assert_eq!(parse_font_weight_range("calc(infinity)"), None);
        assert_eq!(parse_font_weight_range("calc(0)"), None);
        assert_eq!(parse_font_weight_range("calc(1001)"), None);
        assert_eq!(parse_font_weight_range("calc(400px)"), None);
        assert_eq!(parse_font_weight_range("400 700 900"), None);
    }
}
