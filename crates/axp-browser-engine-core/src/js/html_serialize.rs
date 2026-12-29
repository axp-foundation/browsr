//! HTML text of nodes, as `innerHTML`, `outerHTML`, and `getHTML` return it.

use crate::dom::{NodeKind, NodeSlot, SlabDom};

/// Elements without content and without an end tag.
const VOID_TAGS: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "meta", "param", "source", "track", "wbr",
];

/// Elements whose text is code or markup, so nothing in it is escaped.
const RAW_TEXT_TAGS: &[&str] = &[
    "iframe",
    "noembed",
    "noframes",
    "noscript",
    "plaintext",
    "script",
    "style",
    "xmp",
];

/// SVG attributes with capital letters. The document keeps names in small letters.
const SVG_ATTRIBUTES: &[&str] = &[
    "attributeName",
    "attributeType",
    "baseFrequency",
    "baseProfile",
    "calcMode",
    "clipPathUnits",
    "diffuseConstant",
    "edgeMode",
    "filterUnits",
    "glyphRef",
    "gradientTransform",
    "gradientUnits",
    "kernelMatrix",
    "kernelUnitLength",
    "keyPoints",
    "keySplines",
    "keyTimes",
    "lengthAdjust",
    "limitingConeAngle",
    "markerHeight",
    "markerUnits",
    "markerWidth",
    "maskContentUnits",
    "maskUnits",
    "numOctaves",
    "pathLength",
    "patternContentUnits",
    "patternTransform",
    "patternUnits",
    "pointsAtX",
    "pointsAtY",
    "pointsAtZ",
    "preserveAlpha",
    "preserveAspectRatio",
    "primitiveUnits",
    "refX",
    "refY",
    "repeatCount",
    "repeatDur",
    "requiredExtensions",
    "requiredFeatures",
    "specularConstant",
    "specularExponent",
    "spreadMethod",
    "startOffset",
    "stdDeviation",
    "stitchTiles",
    "surfaceScale",
    "systemLanguage",
    "tableValues",
    "targetX",
    "targetY",
    "textLength",
    "viewBox",
    "viewTarget",
    "xChannelSelector",
    "yChannelSelector",
    "zoomAndPan",
];

/// SVG elements with capital letters.
const SVG_TAGS: &[&str] = &[
    "altGlyph",
    "altGlyphDef",
    "altGlyphItem",
    "animateColor",
    "animateMotion",
    "animateTransform",
    "clipPath",
    "feBlend",
    "feColorMatrix",
    "feComponentTransfer",
    "feComposite",
    "feConvolveMatrix",
    "feDiffuseLighting",
    "feDisplacementMap",
    "feDistantLight",
    "feDropShadow",
    "feFlood",
    "feFuncA",
    "feFuncB",
    "feFuncG",
    "feFuncR",
    "feGaussianBlur",
    "feImage",
    "feMerge",
    "feMergeNode",
    "feMorphology",
    "feOffset",
    "fePointLight",
    "feSpecularLighting",
    "feSpotLight",
    "feTile",
    "feTurbulence",
    "foreignObject",
    "glyphRef",
    "linearGradient",
    "radialGradient",
    "textPath",
];

fn known_case<'a>(name: &'a str, known: &[&'static str]) -> &'a str {
    let found = known.iter().find(|known| known.eq_ignore_ascii_case(name));
    found.map_or(name, |known| known)
}

/// Return the attribute `name` with the capital letters that SVG needs.
pub(crate) fn attribute_name(name: &str) -> &str {
    known_case(name, SVG_ATTRIBUTES)
}

/// Return the element name `tag` with the capital letters that SVG needs.
pub(crate) fn tag_name(tag: &str) -> &str {
    known_case(tag, SVG_TAGS)
}

enum Step<'a> {
    Node(u32, bool),
    EndTag(&'a str),
}

fn is_one_of(tag: &str, tags: &[&str]) -> bool {
    tags.iter().any(|known| tag.eq_ignore_ascii_case(known))
}

/// Append `text` with the characters escaped that the HTML parser reads as markup.
fn push_escaped(out: &mut String, text: &str, in_attribute: bool) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if in_attribute => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

fn push_start_tag(out: &mut String, tag: &str, node: &NodeSlot) {
    out.push('<');
    out.push_str(tag);
    for (name, value) in &node.attrs {
        out.push(' ');
        out.push_str(attribute_name(name));
        out.push_str("=\"");
        push_escaped(out, value, true);
        out.push('"');
    }
    out.push('>');
}

fn has_raw_text(node: &NodeSlot) -> bool {
    node.tag().is_some_and(|tag| is_one_of(tag, RAW_TEXT_TAGS))
}

fn push_children<'a>(node: &'a NodeSlot, steps: &mut Vec<Step<'a>>) {
    let is_raw = has_raw_text(node);
    let children = node.children.iter().rev();
    steps.extend(children.map(|&child| Step::Node(child, is_raw)));
}

fn run<'a>(dom: &'a SlabDom, mut steps: Vec<Step<'a>>, out: &mut String) {
    while let Some(step) = steps.pop() {
        let (slot, is_raw) = match step {
            Step::Node(slot, is_raw) => (slot, is_raw),
            Step::EndTag(tag) => {
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
                continue;
            }
        };
        let Some(node) = dom.get(slot) else {
            continue;
        };
        match &node.kind {
            NodeKind::Text(text) if is_raw => out.push_str(text),
            NodeKind::Text(text) => push_escaped(out, text, false),
            NodeKind::CDataSection(text) => {
                out.push_str("<![CDATA[");
                out.push_str(text);
                out.push_str("]]>");
            }
            NodeKind::Comment(text) => {
                out.push_str("<!--");
                out.push_str(text);
                out.push_str("-->");
            }
            NodeKind::ProcessingInstruction { target, data } => {
                out.push_str("<?");
                out.push_str(target);
                out.push(' ');
                out.push_str(data);
                out.push('>');
            }
            NodeKind::Element { tag } if tag == "#doctype" => {
                out.push_str("<!DOCTYPE ");
                out.push_str(node.attr("name").unwrap_or("html"));
                out.push('>');
            }
            NodeKind::Element { tag } if !tag.starts_with('#') => {
                let tag = tag_name(tag);
                push_start_tag(out, tag, node);
                if !is_one_of(tag, VOID_TAGS) {
                    steps.push(Step::EndTag(tag));
                    push_children(node, &mut steps);
                }
            }
            NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_) => {
                push_children(node, &mut steps);
            }
        }
    }
}

/// Append the HTML of the node `slot`.
pub(crate) fn push_node_html(dom: &SlabDom, slot: u32, out: &mut String) {
    run(dom, vec![Step::Node(slot, false)], out);
}

/// Return the HTML of the children of `slot`.
pub(crate) fn children_html(dom: &SlabDom, slot: u32) -> String {
    let mut out = String::new();
    if let Some(node) = dom.get(slot) {
        let mut steps = Vec::new();
        push_children(node, &mut steps);
        run(dom, steps, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::children_html;
    use crate::dom::{NodeKind, parse_html_chunked};

    fn body(html: &str) -> String {
        let dom = parse_html_chunked(&format!("<!DOCTYPE html><body>{html}</body>"));
        let body = dom.iter_slots().find(|node| node.tag() == Some("body"));
        children_html(&dom, body.expect("body").slot_index)
    }

    #[test]
    fn parsed_html_comes_back_the_same() {
        for html in [
            "a<br>b<img src=\"x\"><input value=\"1\">",
            "&lt;b&gt; &amp;amp; &nbsp;\"q\"",
            "<p title=\"&quot;&amp;&lt;&gt;&nbsp;\">x</p>",
            "<!-- note --><p></p>",
            "<script>if (a < b && c) {}</script><style>a > b {}</style>",
            "<svg viewBox=\"0 0 1 1\"><path d=\"M0 0\"></path></svg>",
        ] {
            assert_eq!(body(html), html);
        }
    }

    #[test]
    fn deep_trees_are_complete() {
        let html = format!("{}x{}", "<div>".repeat(300), "</div>".repeat(300));
        assert_eq!(body(&html), html);
    }

    #[test]
    fn script_text_is_not_read_as_markup() {
        let mut dom = parse_html_chunked("<body></body>");
        let body = dom.iter_slots().find(|node| node.tag() == Some("body"));
        let body = body.expect("body").slot_index;
        let text = dom.alloc_slot(NodeKind::Text("<img onerror=x>".to_owned()), Vec::new());
        dom.append_child(body, text);
        assert_eq!(children_html(&dom, body), "&lt;img onerror=x&gt;");
    }
}
