//! Template variable substitution for SVG scene sources.
//!
//! Substitution happens on the raw text *before* XML parsing (Phase S1
//! of docs/SVG_EDITING_PLAN.md). A scene may therefore embed project
//! data — scene id, card, subtitle, title, darkness — as `{{var}}`
//! placeholders, exactly like the declarative scene formats EffectCraft
//! keeps as text-editable source.
//!
//! Unknown variables are never silently dropped: `apply()` replaces
//! known ones and `unresolved_vars()` lists whatever is left, so the
//! validation layer can reject a scene that still contains `{{...}}`.

/// Project data exposed to SVG scenes.
pub struct SceneParams {
    /// Scene id, e.g. "01_tired" (available as `{{scene}}`).
    pub scene_id: String,
    /// Project title, e.g. "تذكير من غوثام" (as `{{title}}`).
    pub title: String,
    /// Scene subtitle text (as `{{subtitle}}`).
    pub subtitle: String,
    /// Scene card headline (as `{{card}}`).
    pub card: String,
    /// Scene darkness 0.0-1.0, formatted "0.35" (as `{{darkness}}`).
    pub darkness: f32,
}

impl SceneParams {
    /// Project-driven parameters for one scene (Phase S3): the same
    /// substitution contract as file-based scenes, fed from the project
    /// model instead of test fixtures.
    pub fn for_scene(project: &crate::project::model::Project, scene: &crate::project::model::Scene) -> Self {
        SceneParams {
            scene_id: scene.id.clone(),
            title: project.meta.title.clone(),
            subtitle: scene.text.clone(),
            card: scene.card.clone(),
            darkness: scene.darkness,
        }
    }

    /// Ordered (name, value) pairs.
    fn vars(&self) -> Vec<(String, String)> {
        vec![
            ("scene".to_string(), self.scene_id.clone()),
            ("title".to_string(), self.title.clone()),
            ("subtitle".to_string(), self.subtitle.clone()),
            ("card".to_string(), self.card.clone()),
            ("darkness".to_string(), format!("{:.2}", self.darkness)),
        ]
    }
}

/// Replace every `{{name}}` matching `params`; unknown names survive.
pub fn apply(src: &str, params: &SceneParams) -> String {
    let mut out = src.to_string();
    for (name, value) in params.vars() {
        let needle = format!("{{{{{}}}}}", name);
        if out.contains(&needle) {
            out = out.replace(&needle, &value);
        }
    }
    out
}

/// Names of `{{...}}` placeholders still present after substitution.
pub fn unresolved_vars(src: &str) -> Vec<String> {
    let mut found = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            if let Some(end) = src[i + 2..].find("}}") {
                let name = src[i + 2..i + 2 + end].trim();
                // Skip degenerate spans ("{{}}" or nested "{{{{…}}"):
                // a real placeholder name contains only non-brace chars.
                if !name.is_empty() && !name.contains('{') && !found.iter().any(|f: &String| f == name)
                {
                    found.push(name.to_string());
                }
                i = i + 2 + end + 2;
                continue;
            }
        }
        i += 1;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> SceneParams {
        SceneParams {
            scene_id: "01_tired".into(),
            title: "تذكير من غوثام".into(),
            subtitle: "أعلم أنك متعب...".into(),
            card: "لست وحدك".into(),
            darkness: 0.35,
        }
    }

    #[test]
    fn substitution_replaces_known_vars() {
        let src = r#"<g id="{{scene}}" data-card="{{card}}" opacity="{{darkness}}"/>"#;
        let out = apply(src, &params());
        assert!(out.contains(r#"id="01_tired""#));
        assert!(out.contains(r#"data-card="لست وحدك""#));
        assert!(out.contains(r#"opacity="0.35""#));
    }

    #[test]
    fn substitution_is_idempotent_on_plain_sources() {
        let src = r##"<svg viewBox="0 0 720 1280"><rect width="720" height="1280"/></svg>"##;
        assert_eq!(apply(src, &params()), src);
    }

    #[test]
    fn unresolved_vars_are_listed_once_each() {
        // After apply() the known vars are gone; whatever remains is
        // reported once per name (this is what validate() consumes).
        let src = "{{card}} {{nobody}} {{nobody}} {{ subtitle }} no-close {{open";
        let v = unresolved_vars(&apply(src, &params()));
        assert_eq!(v, vec!["nobody".to_string(), "subtitle".to_string()]);
    }

    #[test]
    fn unresolved_empty_braces_are_ignored() {
        assert!(unresolved_vars("{{}} {{{{}}}}").is_empty());
    }
}
