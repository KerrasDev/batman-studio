//! SVG source sanitization for the frame editor (Phase P2 of
//! docs/svg-layer-editor-upgrade-plan.md §5.3).
//!
//! Policy (deliberate asymmetry, documented in the plan's risk table):
//!
//! - `<script>` elements are **stripped**: they carry no visual meaning,
//!   so removing them keeps hand-authored documents working while the
//!   exported/composed SVG stays inert. (usvg never executes scripts —
//!   this is defense in depth at the *source* level, so copies of the
//!   document are safe before they ever reach a parser.)
//! - event-handler attributes (`on*`) and external references
//!   (`href`/`xlink:href` to `http(s)`/`file` schemes) are **rejected**
//!   with a `file:line` diagnostic: unlike scripts they change element
//!   semantics, so a silent strip could alter what the author sees.
//!   `data:` URIs stay allowed (embedded raster images).
//!
//! All checks run on one tokenizer pass with precise byte spans, so a
//! document without unsafe content comes back byte-identical.

use xmlparser::{ElementEnd, Token, Tokenizer};

/// Rejected content: the unsafe construct, its 1-based line, and the
/// offending attribute/value when applicable.
#[derive(Debug)]
pub struct UnsafeContent {
    pub message: String,
    pub line: u32,
}

impl std::fmt::Display for UnsafeContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

/// 1-based line of a byte offset (same arithmetic as
/// `svgscene::validate::element_lines`).
fn line_of(src: &str, off: usize) -> u32 {
    1 + src[..off].bytes().filter(|b| *b == b'\n').count() as u32
}

fn is_external(value: &str) -> bool {
    let v = value.trim().to_ascii_lowercase();
    v.starts_with("http://") || v.starts_with("https://") || v.starts_with("file://")
}

/// Sanitize one SVG document.
///
/// Returns the (possibly script-stripped) source, or the first
/// rejected construct. Malformed XML is *not* an error here — it
/// surfaces at the usvg parse with its own message.
pub fn sanitize(src: &str) -> Result<String, UnsafeContent> {
    let mut drop: Vec<(usize, usize)> = Vec::new();
    // `Some(start)` while inside a `<script>` element: the offset of its
    // ElementStart span; `depth` counts nested elements inside it.
    let mut script_start: Option<usize> = None;
    let mut script_depth: usize = 0;

    let mut tokens = Tokenizer::from(src);
    loop {
        let token = match tokens.next() {
            Some(Ok(t)) => t,
            Some(Err(_)) | None => break,
        };
        match token {
            Token::ElementStart { local, span, .. } => {
                if script_start.is_some() {
                    script_depth += 1;
                } else if local.as_str() == "script" {
                    script_start = Some(span.start());
                }
            }
            Token::Attribute { prefix, local, value, span } => {
                // Attributes inside a stripped script disappear with it.
                if script_start.is_some() {
                    continue;
                }
                let name = local.as_str();
                if name.to_ascii_lowercase().starts_with("on") {
                    return Err(UnsafeContent {
                        message: format!(
                            "event handler attribute \"{}\" is not allowed",
                            if prefix.is_empty() {
                                name.to_string()
                            } else {
                                format!("{}:{}", prefix.as_str(), name)
                            }
                        ),
                        line: line_of(src, span.start()),
                    });
                }
                if name == "href" && is_external(value.as_str()) {
                    return Err(UnsafeContent {
                        message: format!(
                            "external reference in \"{}:{}\" is not allowed",
                            prefix.as_str(),
                            name
                        ),
                        line: line_of(src, span.start()),
                    });
                }
            }
            Token::ElementEnd { end, span } => match end {
                ElementEnd::Open => {}
                ElementEnd::Close(_, local) => {
                    if let Some(s) = script_start {
                        if script_depth == 0 && local.as_str() == "script" {
                            drop.push((s, span.end()));
                            script_start = None;
                        } else if script_depth > 0 {
                            script_depth -= 1;
                        }
                    }
                }
                ElementEnd::Empty => {
                    if let Some(s) = script_start {
                        if script_depth > 0 {
                            // A self-closing child closes its own element.
                            script_depth -= 1;
                        } else {
                            // The script element itself is self-closing.
                            drop.push((s, span.end()));
                            script_start = None;
                        }
                    }
                }
            },
            _ => {}
        }
    }

    if drop.is_empty() {
        return Ok(src.to_string());
    }
    drop.sort_unstable();
    let mut out = String::with_capacity(src.len());
    let mut cursor = 0;
    for (start, end) in drop {
        out.push_str(&src[cursor..start]);
        cursor = end;
    }
    out.push_str(&src[cursor..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(body: &str) -> String {
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 720 1280\">\n{body}\n</svg>\n"
        )
    }

    #[test]
    fn clean_document_passes_through_byte_identical() {
        let src = doc("<rect width=\"720\" height=\"1280\" fill=\"#000\"/>");
        assert_eq!(sanitize(&src).unwrap(), src);
    }

    #[test]
    fn script_element_is_stripped() {
        let src = doc(
            "<rect width=\"10\" height=\"10\"/>\n<script>alert(1)</script><rect width=\"5\" height=\"5\"/>",
        );
        let out = sanitize(&src).unwrap();
        assert!(!out.contains("script"));
        assert!(!out.contains("alert"));
        // The surrounding content survives untouched.
        assert!(out.contains("<rect width=\"10\" height=\"10\"/>"));
        assert!(out.contains("<rect width=\"5\" height=\"5\"/>"));
    }

    #[test]
    fn nested_script_and_self_closing_are_stripped() {
        let src = doc("<script><foo/>alert(1)</script>");
        assert!(!sanitize(&src).unwrap().contains("alert"));

        let src2 = doc("A<script/>B");
        let out = sanitize(&src2).unwrap();
        assert!(out.contains("AB"));
        assert!(!out.contains("script"));
    }

    #[test]
    fn script_with_attributes_and_multiline_body_is_stripped() {
        let src = doc(
            "<script type=\"text/javascript\">\n  var x = 1;\n  document.write(x);\n</script>\n<rect width=\"1\" height=\"1\"/>",
        );
        let out = sanitize(&src).unwrap();
        assert!(!out.contains("var x"));
        assert!(out.contains("<rect width=\"1\" height=\"1\"/>"));
    }

    #[test]
    fn event_handler_attribute_is_rejected_with_line() {
        let src = doc("<rect width=\"1\" height=\"1\" onclick=\"steal()\"/>");
        let err = sanitize(&src).unwrap_err();
        assert_eq!(err.line, 2);
        assert!(err.message.contains("onclick"), "{}", err.message);
        // Prefixed form is caught too.
        let src2 = doc("<rect xlink:onclick=\"x\"/>");
        assert!(sanitize(&src2).is_err());
    }

    #[test]
    fn external_reference_is_rejected_with_line() {
        for value in ["http://evil/x.png", "https://evil/x.png", "FILE://x"] {
            let src = doc(&format!("<image href=\"{value}\"/>"));
            let err = sanitize(&src).unwrap_err();
            assert_eq!(err.line, 2, "{value}");
            assert!(err.message.contains("href"), "{}", err.message);
        }
        // xlink:href is covered by the prefix check.
        let src = doc("<image xmlns:xlink=\"x\" xlink:href=\"https://evil\"/>");
        assert!(sanitize(&src).is_err());
    }

    #[test]
    fn fragment_and_data_references_are_allowed() {
        let src = doc("<use href=\"#local\"/><image href=\"data:image/png;base64,AAA\"/>");
        assert_eq!(sanitize(&src).unwrap(), src);
    }

    /// An on* attribute *inside* a stripped script does not reject the
    /// document — it disappears with the script.
    #[test]
    fn unsafe_attributes_inside_script_vanish_with_it() {
        let src = doc("<script onload=\"x\">var y;</script><rect width=\"1\" height=\"1\"/>");
        let out = sanitize(&src).unwrap();
        assert!(!out.contains("onload"));
        assert!(!out.contains("var y"));
        assert!(out.contains("<rect width=\"1\" height=\"1\"/>"));
    }

    /// Malformed XML is not sanitize's job — it must pass through and
    /// fail later at the parse (last-valid-preview path).
    #[test]
    fn malformed_xml_passes_through() {
        let src = doc("<rect <broken");
        assert_eq!(sanitize(&src).unwrap(), src);
    }
}
