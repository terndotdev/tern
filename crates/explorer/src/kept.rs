//! What the Files tab keeps between launches, as upstream keeps it in the
//! browser's storage: the folders each tree had open
//! (`fileTreeExpansion.ts`), whether the tree shows beside a file
//! (`FILE_EXPLORER_STORAGE_KEY`), and how wide it is there
//! (`FileExplorerPane`).

use serde_json::{Map, Value, json};

use crate::remembered::Remembered;

/// How wide the tree is beside a file at first, and how narrow and wide it
/// can be dragged, as upstream's `FileExplorerPane`.
pub const PANE_WIDTH: f32 = 256.;
pub const PANE_MIN_WIDTH: f32 = 160.;
pub const PANE_MAX_WIDTH: f32 = 560.;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    /// The folders each tree had open.
    pub remembered: Remembered,
    /// Whether the tree shows beside a file.
    pub explorer_open: bool,
    /// How wide the tree is beside a file, in whole pixels.
    pub pane_width: u16,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            remembered: Remembered::default(),
            explorer_open: true,
            pane_width: PANE_WIDTH as u16,
        }
    }
}

impl Kept {
    /// What `value` keeps. A part that is missing, or that tern cannot
    /// read, takes its default, and a width out of bounds is brought back
    /// within them.
    pub fn read(value: Option<&Value>) -> Self {
        let Some(value) = value.and_then(Value::as_object) else {
            return Self::default();
        };
        Self {
            remembered: Remembered::read_json(value.get("expanded")),
            explorer_open: value
                .get("explorerOpen")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            pane_width: value
                .get("paneWidth")
                .and_then(Value::as_f64)
                .filter(|width| width.is_finite())
                .map_or(PANE_WIDTH as u16, |width| pane_width(width as f32)),
        }
    }

    pub fn write(&self) -> Value {
        let mut object = Map::new();
        object.insert("expanded".to_owned(), self.remembered.write_json());
        object.insert("explorerOpen".to_owned(), json!(self.explorer_open));
        object.insert("paneWidth".to_owned(), json!(self.pane_width));
        Value::Object(object)
    }
}

/// `pixels` as a width the tree can take, in whole pixels.
pub fn pane_width(pixels: f32) -> u16 {
    pixels.round().clamp(PANE_MIN_WIDTH, PANE_MAX_WIDTH) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_kept_comes_back_and_a_bad_width_is_brought_in_bounds() {
        let mut kept = Kept::default();
        kept.remembered.write("/a", vec!["src".into()]);
        kept.remembered
            .write("/b", vec!["docs".into(), "docs/api".into()]);
        kept.explorer_open = false;
        kept.pane_width = 300;
        assert_eq!(Kept::read(Some(&kept.write())), kept);

        let wide = Kept::read(Some(&json!({ "paneWidth": 9000 })));
        assert_eq!(wide.pane_width, PANE_MAX_WIDTH as u16);
        assert!(wide.explorer_open);
        let narrow = Kept::read(Some(&json!({ "paneWidth": 3 })));
        assert_eq!(narrow.pane_width, PANE_MIN_WIDTH as u16);
        assert_eq!(Kept::read(Some(&json!("nonsense"))), Kept::default());
    }
}
