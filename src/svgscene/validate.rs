//! Scene contract validation (Phase S1 of docs/SVG_EDITING_PLAN.md §4.1).
//!
//! Runs on the raw (template-substituted) source before the usvg parse,
//! so contract errors carry a clear message instead of a silent
//! fallback. usvg itself strips unknown attributes (including all
//! `data-*`), which is why the contract is checked here and layer
//! metadata is re-extracted from the XML tree.

use crate::svgscene::{AnimKind, LayerSlot, SvgError};

pub const REQUIRED_VIEWBOX: &str = "0 0 720 1280";

/// Known `data-animate` values. S1 only parses them (S2 evaluates).
pub const KNOWN_ANIMATIONS: [&str; 6] = ["none", "fade", "slide-up", "flash", "blink", "pulse"];

/// 1-based source line of every element, indexed by document order
/// (Phase S3: the GUI error panel shows file:line + message, so
/// contract errors embed this prefix). roxmltree has no node-position
/// API, but its tokens' `ElementStart` order matches `descendants()`
/// element order 1:1, so the two iterators can be zipped by index.
fn element_lines(src: &str) -> Vec<u32> {
    use xmlparser::{Token, Tokenizer};
    Tokenizer::from(src)
        .filter_map(|t| t.ok())
        .filter(|t| matches!(t, Token::ElementStart { .. }))
        .map(|t| {
            let off = t.span().start();
            // Row = 1 + number of newlines before the tag opening.
            1 + src[..off].bytes().filter(|b| *b == b'\n').count() as u32
        })
        .collect()
}

/// Validate the contract of a substituted SVG source.
///
/// Checks, in order of severity:
/// 1. XML well-formedness (via roxmltree).
/// 2. `viewBox="0 0 720 1280"` present on the root (plan §4.1).
/// 3. No `<text>` elements — Arabic text must keep the shaped legacy
///    subtitle pipeline until SVG text-to-path lands (risk register).
/// 4. `data-layer` values are `background` | `mid` | `fx`.
/// 5. `data-animate` values are known (S2 set).
/// 6. `data-in` / `data-out` are non-negative numbers.
/// 7. No `{{...}}` placeholders survived substitution.
/// 8. Every top-level element is a `<g data-layer=...>` (or `<defs>`) —
///    Phase S2 composites layer by layer, so the parsed metadata must
///    map 1:1 onto the usvg tree children.
pub fn validate(src: &str) -> Result<(), SvgError> {
    let doc = match roxmltree::Document::parse(src) {
        Ok(d) => d,
        Err(e) => return Err(SvgError::Contract(format!("XML parse error: {}", e))),
    };
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err(SvgError::Contract(
            "root element must be <svg>".to_string(),
        ));
    }

    let mut errors: Vec<String> = Vec::new();

    let lines = element_lines(src);

    match root.attribute("viewBox") {
        Some(vb) if vb.split_whitespace().eq(["0", "0", "720", "1280"]) => {}
        Some(vb) => errors.push(format!(
            "viewBox must be \"{}\", found \"{}\"",
            REQUIRED_VIEWBOX, vb
        )),
        None => errors.push(format!("missing viewBox=\"{}\"", REQUIRED_VIEWBOX)),
    }

    // Single element walk in document order, zipped with the line map.
    for (i, node) in doc.descendants().filter(|n| n.is_element()).enumerate() {
        let line = lines.get(i).copied().unwrap_or(0);
        let tag = node.tag_name().name();
        if tag == "text" || tag == "textPath" || tag == "tspan" {
            errors.push(format!(
                "line {}: <{}> is not allowed in scene SVGs (Arabic text must go through the shaped subtitle pipeline)",
                line,
                tag
            ));
        }
        // Direct child of <svg>: the per-layer metadata must map 1:1
        // onto the usvg tree children (Phase S2 composites per <g>).
        if node.parent_element().map_or(false, |p| p == root) && tag != "g" && tag != "defs" {
            errors.push(format!(
                "line {}: top-level <{}> is not allowed: every top-level element must be a <g data-layer=...> (defs is fine)",
                line,
                tag
            ));
        }
        if tag != "g" {
            continue;
        }
        if let Some(layer) = node.attribute("data-layer") {
            if LayerSlot::parse(layer).is_none() {
                errors.push(format!(
                    "line {}: unknown data-layer \"{}\" (expected background|mid|fx)",
                    line,
                    layer
                ));
            }
        }
        if let Some(anim) = node.attribute("data-animate") {
            if !KNOWN_ANIMATIONS.contains(&anim) {
                errors.push(format!(
                    "line {}: unknown data-animate \"{}\" (expected one of: {})",
                    line,
                    anim,
                    KNOWN_ANIMATIONS.join(", ")
                ));
            }
        }
        for attr in ["data-in", "data-out"] {
            if let Some(v) = node.attribute(attr) {
                match v.parse::<f64>() {
                    Ok(secs) if secs >= 0.0 => {}
                    _ => errors.push(format!(
                        "line {}: {} must be a non-negative number, found \"{}\"",
                        line,
                        attr,
                        v
                    )),
                }
            }
        }
    }

    for var in crate::svgscene::template::unresolved_vars(src) {
        errors.push(format!("unresolved template variable {{{{{}}}}}", var));
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(SvgError::Contract(errors.join("; ")))
    }
}

/// Parse the `data-*` layer metadata of top-level groups out of the raw
/// source. Only called after `validate()` succeeded, so attribute
/// values are already known-good.
pub fn layer_specs(src: &str) -> Vec<crate::svgscene::LayerSpec> {
    let doc = match roxmltree::Document::parse(src) {
        Ok(d) => d,
        Err(_) => return Vec::new(),
    };
    doc.root_element()
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "g")
        .map(|g| {
            let slot = g
                .attribute("data-layer")
                .and_then(LayerSlot::parse)
                .unwrap_or(LayerSlot::Background);
            let animate = g
                .attribute("data-animate")
                .map(|a| match a {
                    "fade" => AnimKind::Fade,
                    "slide-up" => AnimKind::SlideUp,
                    "flash" => AnimKind::Flash,
                    "blink" => AnimKind::Blink,
                    "pulse" => AnimKind::Pulse,
                    _ => AnimKind::None,
                });
            let in_t = g.attribute("data-in").and_then(|v| v.parse().ok());
            let out_t = g.attribute("data-out").and_then(|v| v.parse().ok());
            crate::svgscene::LayerSpec {
                slot,
                animate,
                in_t,
                out_t,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 720 1280">
        <g data-layer="background" data-span="scene"><rect width="720" height="1280" fill="#000"/></g>
        <g data-animate="fade" data-in="0.5" data-out="4.0"><rect width="10" height="10"/></g>
    </svg>"##;

    #[test]
    fn valid_scene_passes() {
        assert_eq!(validate(OK_SVG), Ok(()));
    }

    #[test]
    fn wrong_viewbox_is_rejected() {
        let src = r#"<svg xmlns="x" viewBox="0 0 800 600"></svg>"#;
        let e = validate(src).unwrap_err().to_string();
        assert!(e.contains("viewBox"), "got: {}", e);
    }

    #[test]
    fn missing_viewbox_is_rejected() {
        let src = r#"<svg xmlns="x"></svg>"#;
        assert!(validate(src).is_err());
    }

    #[test]
    fn text_elements_are_rejected() {
        let src = r##"<svg xmlns="x" viewBox="0 0 720 1280"><text>مرحبا</text></svg>"##;
        let e = validate(src).unwrap_err().to_string();
        assert!(e.contains("shaped subtitle pipeline"), "got: {}", e);
    }

    #[test]
    fn unknown_layer_and_animation_are_rejected() {
        let src = r##"<svg xmlns="x" viewBox="0 0 720 1280">
            <g data-layer="sky"> </g>
            <g data-animate="explode"> </g>
            <g data-in="-3"> </g>
        </svg>"##;
        let e = validate(src).unwrap_err().to_string();
        assert!(e.contains("data-layer \"sky\""), "got: {}", e);
        assert!(e.contains("data-animate \"explode\""), "got: {}", e);
        assert!(e.contains("data-in"), "got: {}", e);
    }

    #[test]
    fn contract_errors_carry_line_numbers() {
        // Phase S3: the error panel shows file:line + message.
        let src = r##"<svg xmlns="x" viewBox="0 0 720 1280">
            <g data-layer="sky"> </g>
        </svg>"##;
        let e = validate(src).unwrap_err().to_string();
        assert!(e.contains("line 2"), "got: {}", e);
        let e = validate(r#"<svg xmlns="x" viewBox="0 0 720 1280"><text>x</text></svg>"#)
            .unwrap_err()
            .to_string();
        assert!(e.contains("line 1"), "got: {}", e);
    }

    #[test]
    fn leftover_template_vars_are_rejected() {
        let src = r##"<svg xmlns="x" viewBox="0 0 720 1280">{{nobody}}</svg>"##;
        let e = validate(src).unwrap_err().to_string();
        assert!(e.contains("{{nobody}}"), "got: {}", e);
    }

    #[test]
    fn malformed_xml_is_rejected() {
        assert!(validate("<svg><unclosed>").is_err());
    }

    #[test]
    fn top_level_non_group_is_rejected() {
        // Phase S2 composites per top-level <g>; loose content at the
        // root would break the metadata-to-tree 1:1 mapping.
        let src = r##"<svg xmlns="x" viewBox="0 0 720 1280"><rect width="10"/></svg>"##;
        let e = validate(src).unwrap_err().to_string();
        assert!(e.contains("top-level <rect>"), "got: {}", e);
        // defs is explicitly allowed (scene01 uses gradient defs).
        let ok = r##"<svg xmlns="x" viewBox="0 0 720 1280">
            <defs><linearGradient id="g"/></defs>
            <g data-layer="background"><rect width="720" height="1280"/></g>
        </svg>"##;
        assert_eq!(validate(ok), Ok(()));
    }

    #[test]
    fn layer_specs_default_to_background() {
        let specs = layer_specs(
            r##"<svg xmlns="x" viewBox="0 0 720 1280">
                <g data-layer="fx" data-animate="flash" data-in="1.5"><rect/></g>
                <g><rect/></g>
            </svg>"##,
        );
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].slot, LayerSlot::Fx);
        assert_eq!(specs[0].animate, Some(AnimKind::Flash));
        assert_eq!(specs[0].in_t, Some(1.5));
        assert_eq!(specs[1].slot, LayerSlot::Background);
        assert_eq!(specs[1].animate, None);
    }
}
