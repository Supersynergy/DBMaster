//! Colour marking: the [`MarkColor`] palette, the [`MarkKey`] target key, and
//! the [`DataTable`] methods that set/clear/query marks. Split out of
//! `data/mod.rs`; the mark-shifting logic that runs during structural row/column
//! edits stays with those methods in the core module.

use super::{DataTable, UndoAction};

/// Available highlight colors for marking cells, rows, and columns.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum MarkColor {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Pink,
    Teal,
    Lime,
    Indigo,
    Brown,
    Grey,
    Custom { fill: [u8; 3], text: [u8; 3] },
}

impl MarkColor {
    pub const ALL: &'static [MarkColor] = &[
        MarkColor::Red,
        MarkColor::Orange,
        MarkColor::Yellow,
        MarkColor::Green,
        MarkColor::Blue,
        MarkColor::Purple,
        MarkColor::Pink,
        MarkColor::Teal,
        MarkColor::Lime,
        MarkColor::Indigo,
        MarkColor::Brown,
        MarkColor::Grey,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            MarkColor::Red => "Red",
            MarkColor::Orange => "Orange",
            MarkColor::Yellow => "Yellow",
            MarkColor::Green => "Green",
            MarkColor::Blue => "Blue",
            MarkColor::Purple => "Purple",
            MarkColor::Pink => "Pink",
            MarkColor::Teal => "Teal",
            MarkColor::Lime => "Lime",
            MarkColor::Indigo => "Indigo",
            MarkColor::Brown => "Brown",
            MarkColor::Grey => "Grey",
            Self::Custom { .. } => "Custom",
        }
    }

    /// i18n key for this color's display name (`color.red`, ...). The English
    /// fallback in `label()` is kept for non-UI uses; UI call sites use
    /// [`label_t`](Self::label_t) so the name follows the chosen language.
    pub fn label_key(&self) -> &'static str {
        match self {
            MarkColor::Red => "color.red",
            MarkColor::Orange => "color.orange",
            MarkColor::Yellow => "color.yellow",
            MarkColor::Green => "color.green",
            MarkColor::Blue => "color.blue",
            MarkColor::Purple => "color.purple",
            MarkColor::Pink => "color.pink",
            MarkColor::Teal => "color.teal",
            MarkColor::Lime => "color.lime",
            MarkColor::Indigo => "color.indigo",
            MarkColor::Brown => "color.brown",
            MarkColor::Grey => "color.grey",
            Self::Custom { .. } => "tabgroup.colour",
        }
    }

    /// The colour as RGB: the one palette the screen fill, the swatch, the
    /// PDF and the Excel fill are all made from.
    pub fn rgb(self) -> (u8, u8, u8) {
        match self {
            MarkColor::Red => (220, 38, 38),
            MarkColor::Orange => (234, 88, 12),
            MarkColor::Yellow => (250, 204, 21),
            MarkColor::Green => (34, 197, 94),
            MarkColor::Blue => (59, 130, 246),
            MarkColor::Purple => (168, 85, 247),
            MarkColor::Pink => (236, 72, 153),
            MarkColor::Teal => (20, 184, 166),
            MarkColor::Lime => (132, 204, 22),
            MarkColor::Indigo => (99, 102, 241),
            MarkColor::Brown => (146, 64, 14),
            MarkColor::Grey => (107, 114, 128),
            Self::Custom { fill, .. } => fill.into(),
        }
    }

    /// The palette colour nearest in hue to a spreadsheet fill. `None` for
    /// white and the near-neutral light tints workbooks use for row banding,
    /// which would otherwise mark most of a sheet.
    pub fn nearest_fill(r: u8, g: u8, b: u8) -> Option<MarkColor> {
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        if max - min < 12 {
            return (max <= 224).then_some(MarkColor::Grey);
        }
        let hue = hue_of(r, g, b);
        let lightness = (f32::from(max) + f32::from(min)) / 510.0;
        let distance = |c: &MarkColor| {
            let (cr, cg, cb) = c.rgb();
            let d = (hue - hue_of(cr, cg, cb)).abs();
            d.min(360.0 - d)
        };
        let nearest = *MarkColor::ALL
            .iter()
            .filter(|c| !matches!(c, MarkColor::Grey | MarkColor::Brown))
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))?;
        let dark_warm = lightness < 0.4
            && matches!(
                nearest,
                MarkColor::Red | MarkColor::Orange | MarkColor::Yellow
            );
        Some(if dark_warm { MarkColor::Brown } else { nearest })
    }

    /// Translated display name for the active UI language.
    pub fn label_t(&self) -> String {
        if let Self::Custom {
            fill: [r, g, b],
            text: [x, y, z],
        } = self
        {
            return format!("#{r:02X}{g:02X}{b:02X} / #{x:02X}{y:02X}{z:02X}");
        }
        crate::i18n::t(self.label_key())
    }

    /// Whether this mark needs dark text on top to stay readable. Yellow's
    /// and lime's backgrounds are too pale for white text; the rest are saturated enough
    /// that white reads cleanly. Used in the rainbow easter-egg theme where
    /// the normal text colour cycles through hues and would otherwise crash
    /// into the mark fill at unpredictable moments.
    pub fn needs_dark_text(self) -> bool {
        matches!(self, MarkColor::Yellow | MarkColor::Lime)
    }
}

/// Hue in degrees, 0..360.
fn hue_of(r: u8, g: u8, b: u8) -> f32 {
    let (r, g, b) = (f32::from(r), f32::from(g), f32::from(b));
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let c = max - min;
    if c == 0.0 {
        return 0.0;
    }
    let h = if max == r {
        (g - b) / c
    } else if max == g {
        (b - r) / c + 2.0
    } else {
        (r - g) / c + 4.0
    };
    (h * 60.0).rem_euclid(360.0)
}

/// Key identifying what is marked (cell, row, or column).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MarkKey {
    Cell(usize, usize),
    Row(usize),
    Column(usize),
}

impl DataTable {
    /// Set a color mark on a cell, row, or column.
    pub fn set_mark(&mut self, key: MarkKey, color: MarkColor) {
        let old_color = self.marks.get(&key).copied();
        self.undo_stack.push(UndoAction::SetMark {
            key: key.clone(),
            old_color,
            new_color: Some(color),
        });
        self.redo_stack.clear();
        self.marks.insert(key, color);
    }

    /// Mark several keys at once, as one undo step: a block coloured with
    /// one click goes away with one Ctrl+Z, not one per cell.
    pub fn set_marks(&mut self, keys: impl IntoIterator<Item = MarkKey>, color: MarkColor) {
        let actions: Vec<UndoAction> = keys
            .into_iter()
            .map(|key| {
                let old_color = self.marks.insert(key.clone(), color);
                UndoAction::SetMark {
                    key,
                    old_color,
                    new_color: Some(color),
                }
            })
            .collect();
        self.push_mark_actions(actions);
    }

    /// Remove the marks of several keys as one undo step. Keys without a
    /// mark are skipped.
    pub fn clear_marks(&mut self, keys: impl IntoIterator<Item = MarkKey>) {
        let actions: Vec<UndoAction> = keys
            .into_iter()
            .filter_map(|key| {
                let old_color = self.marks.remove(&key)?;
                Some(UndoAction::SetMark {
                    key,
                    old_color: Some(old_color),
                    new_color: None,
                })
            })
            .collect();
        self.push_mark_actions(actions);
    }

    fn push_mark_actions(&mut self, mut actions: Vec<UndoAction>) {
        let action = match actions.len() {
            0 => return,
            1 => actions.remove(0),
            _ => UndoAction::Batch(actions),
        };
        self.undo_stack.push(action);
        self.redo_stack.clear();
    }

    /// Remove a color mark.
    pub fn clear_mark(&mut self, key: MarkKey) {
        let old_color = self.marks.get(&key).copied();
        if old_color.is_some() {
            self.undo_stack.push(UndoAction::SetMark {
                key: key.clone(),
                old_color,
                new_color: None,
            });
            self.redo_stack.clear();
            self.marks.remove(&key);
        }
    }

    /// Remove every color mark on the table. Pushes one `SetMark` undo
    /// entry per cleared key so the operation is undoable one mark at a
    /// time - that matches the granularity of the per-key clear path
    /// without bloating the `UndoAction` enum with a new variant.
    pub fn clear_all_marks(&mut self) {
        if self.marks.is_empty() {
            return;
        }
        let entries: Vec<(MarkKey, MarkColor)> = self.marks.drain().collect();
        for (key, old_color) in entries {
            self.undo_stack.push(UndoAction::SetMark {
                key,
                old_color: Some(old_color),
                new_color: None,
            });
        }
        self.redo_stack.clear();
    }

    /// Get the effective mark color for a cell (cell mark > row mark > column mark).
    pub fn get_mark_color(&self, row: usize, col: usize) -> Option<MarkColor> {
        if let Some(&c) = self.marks.get(&MarkKey::Cell(row, col)) {
            return Some(c);
        }
        if let Some(&c) = self.marks.get(&MarkKey::Row(row)) {
            return Some(c);
        }
        if let Some(&c) = self.marks.get(&MarkKey::Column(col)) {
            return Some(c);
        }
        None
    }
}

#[cfg(test)]
#[path = "marks_tests.rs"]
mod tests;
