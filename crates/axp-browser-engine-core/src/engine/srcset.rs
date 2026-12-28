//! Choice of an image address from `srcset` and `sizes`.

/// Select the best candidate URL from an HTML `srcset` attribute using `sizes`, viewport width,
/// and device pixel ratio.
pub(super) fn select_srcset_url(
    srcset: &str,
    sizes: Option<&str>,
    viewport_w: f32,
    dpr: f32,
) -> Option<String> {
    let mut width_cands: Vec<(f32, &str)> = Vec::new();
    let mut density_cands: Vec<(f32, &str)> = Vec::new();
    let mut rest = srcset.trim();
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            break;
        }
        let url_end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let raw_url = rest[..url_end].trim_end_matches(',');
        let had_trailing_comma = rest[..url_end].ends_with(',');
        rest = &rest[url_end..];
        if raw_url.is_empty() {
            continue;
        }
        if had_trailing_comma {
            density_cands.push((1.0, raw_url));
            continue;
        }
        let desc_end = rest.find(',').unwrap_or(rest.len());
        let desc = rest[..desc_end].trim();
        rest = &rest[desc_end..];
        if let Some(w_str) = desc.strip_suffix('w')
            && let Ok(w) = w_str.trim().parse::<f32>()
            && w > 0.0
        {
            width_cands.push((w, raw_url));
        } else if let Some(x_str) = desc.strip_suffix('x')
            && let Ok(x) = x_str.trim().parse::<f32>()
            && x > 0.0
        {
            density_cands.push((x, raw_url));
        } else if desc.is_empty() {
            density_cands.push((1.0, raw_url));
        }
    }
    if !width_cands.is_empty() {
        let target_w = parse_sizes_fallback_px(sizes, viewport_w) * dpr.max(1.0);
        return pick_best_candidate(&width_cands, target_w);
    }
    pick_best_candidate(&density_cands, dpr.max(1.0))
}

fn parse_sizes_fallback_px(sizes: Option<&str>, viewport_w: f32) -> f32 {
    let Some(raw) = sizes else {
        return viewport_w;
    };
    for part in raw.split(',') {
        let tok = part.split_ascii_whitespace().last().unwrap_or("").trim();
        if let Some(px) = tok.strip_suffix("px").and_then(|v| v.parse::<f32>().ok())
            && px.is_finite()
            && px > 0.0
        {
            return px;
        }
        if let Some(vw) = tok.strip_suffix("vw").and_then(|v| v.parse::<f32>().ok())
            && vw.is_finite()
            && vw > 0.0
        {
            return viewport_w * vw / 100.0;
        }
    }
    viewport_w
}

fn pick_best_candidate(cands: &[(f32, &str)], target: f32) -> Option<String> {
    cands
        .iter()
        .filter(|(val, _)| *val >= target)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .or_else(|| cands.iter().max_by(|a, b| a.0.total_cmp(&b.0)))
        .map(|(_, url)| (*url).to_owned())
}
