//! Scene span model: one scene with resolved start/end times.

use crate::project::model::Scene;

#[derive(Debug, Clone)]
pub struct SceneSpan {
    pub scene: Scene,
    pub start: f64,
    pub end: f64,
    pub dur: f64,
}
