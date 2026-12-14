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

    match root.attribute("viewBox") {
        Some(vb) if vb.split_whitespace().eq(["0", "0", "720", "1280"]) => {}
        Some(vb) => errors.push(format!(
            "viewBox must be \"{}\", found \"{}\"",
            REQUIRED_VIEWBOX, vb
        )),
        None => errors.push(format!("missing viewBox=\"{}\"", REQUIRED_VIEWBOX)),
    }

    for node in doc.descendants() {
        if !node.is_element() {
            continue;
        }
        let tag = node.tag_name().name();
        if tag == "text" || tag == "textPath" || tag == "tspan" {
            errors.push(format!(
                "<{}> is not allowed in scene SVGs (Arabic text must go through the shaped subtitle pipeline)",
                tag
            ));
        }
    }

    for node in doc.root_element().children().filter(|n| n.is_element()) {
        let tag = node.tag_name().name();
        if tag != "g" && tag != "defs" {
            errors.push(format!(
                "top-level <{}> is not allowed: every top-level element must be a <g data-layer=...> (defs is fine)",
                tag
            ));
        }
    }

    for node in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "g") {
        if let Some(layer) = node.attribute("data-layer") {
            if LayerSlot::parse(layer).is_none() {
                errors.push(format!(
                    "unknown data-layer \"{}\" (expected background|mid|fx)",
                    layer
                ));
            }
        }
        if let Some(anim) = node.attribute("data-animate") {
            if !KNOWN_ANIMATIONS.contains(&anim) {
                errors.push(format!(
                    "unknown data-animate \"{}\" (expected one of: {})",
                    anim,
                    KNOWN_ANIMATIONS.join(", ")
                ));
            }
        }
        for attr in ["data-in", "data-out"] {
            if let Some(v) = node.attribute(attr) {
                match v.parse::<f64>() {
                    Ok(secs) if secs >= 0.0 => {}
                    _ => errors.push(format!("{} must be a non-negative number, found \"{}\"", attr, v)),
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