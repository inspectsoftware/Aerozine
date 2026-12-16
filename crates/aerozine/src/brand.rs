use std::sync::Arc;

pub use crate::card::path::{Pt, Shape};

pub struct Layer {
    pub shapes: &'static [Shape],
    pub color: u32,
    pub turn: Option<(f32, Pt)>,
}

#[derive(Clone)]
pub struct Brand {
    pub name: String,
    pub view: f32,
    pub mark: &'static [Layer],
    pub open: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub const AEROZINE_MARK: &[Layer] = &[
    Layer { shapes: &[Shape::Circle { cx: 8.6, cy: 12.0, r: 6.6 }], color: 0xf5f5f7, turn: None },
    Layer { shapes: &[Shape::Circle { cx: 15.4, cy: 12.0, r: 6.6 }], color: 0x8e8e93, turn: None },
    Layer { shapes: &[Shape::Path("M12 6.343 A6.6 6.6 0 0 1 12 17.657 A6.6 6.6 0 0 1 12 6.343 Z")], color: 0xff6a2b, turn: None },
];

impl Brand {
    pub fn aerozine() -> Self {
        Self { name: "Aerozine".into(), view: 24.0, mark: AEROZINE_MARK, open: None }
    }
}

impl std::fmt::Debug for Brand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Brand").field("name", &self.name).field("view", &self.view).field("layers", &self.mark.len()).finish_non_exhaustive()
    }
}
