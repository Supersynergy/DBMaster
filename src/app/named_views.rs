//! Local, per-source snapshots of the grid. Opening one changes the display
//! only, not the source, the table's physical row order, or its undo history.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail, ensure};
use eframe::egui;
use serde::{Deserialize, Serialize};

use dbmaster::data::conditional_format::CondOp;
use dbmaster::data::predicate_filter::PredicateFilter;
use dbmaster::data::{DataTable, MarkColor, TextOrder, ViewMode};
use dbmaster::i18n::t;
use dbmaster::ui::control_row::{control_row, control_text_edit};
use dbmaster::ui::settings::{
    AppSettings, DialogSize, dialog_header, remember_dialog_rect, size_dialog_window,
};

use super::state::{OctaApp, TabState};
use super::tabs::TabId;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ViewSort {
    pub(crate) keys: Vec<(usize, bool)>,
    natural: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Source {
    file: PathBuf,
    sheet: Option<String>,
}

/// Snapshot only the matching row identities, not cell contents or styles.
/// Counts preserve the number of matching rows when values are identical.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SavedColour {
    colour: MarkColor,
    matching: HashMap<String, usize>,
}

fn row_identity(table: &DataTable, row: usize) -> blake3::Hash {
    struct HashWriter(blake3::Hasher);
    impl std::fmt::Write for HashWriter {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            self.0.update(s.as_bytes());
            Ok(())
        }
    }
    let mut writer = HashWriter(blake3::Hasher::new());
    // Original values remain stable across edit overlays and physical sorts.
    // Debug framing distinguishes cell types and quotes strings, including separators.
    for col in 0..table.col_count() {
        let _ = write!(writer, "{:?};", table.original_value(row, col));
    }
    writer.0.finalize()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct NamedView {
    name: String,
    source: Source,
    columns: Vec<String>,
    hidden: HashSet<usize>,
    colours: HashMap<usize, MarkColor>,
    #[serde(default)]
    colour_rows: HashMap<usize, SavedColour>,
    values: HashMap<usize, HashSet<String>>,
    predicates: Vec<(usize, String, String, bool)>,
    sort: ViewSort,
}

impl TabState {
    pub(crate) fn named_views_block(&self) -> Option<&'static str> {
        if self.view_mode != ViewMode::Table || self.table.col_count() == 0 {
            Some("greyed.need_table_view")
        } else if self.table.source_path.is_none()
            || self.db_origin.is_some()
            || self.api_origin.is_some()
            || self.cloud_origin.is_some()
            || self.protected_origin.is_some()
            || self.compressed_origin.is_some()
            || self.colour_filter_needs_full_table()
        {
            Some("greyed.named_views_local_only")
        } else {
            None
        }
    }

    fn view_source(&self) -> Result<Source> {
        if let Some(reason) = self.named_views_block() {
            bail!("{}", t(reason));
        }
        let path = Path::new(self.table.source_path.as_deref().unwrap_or_default());
        ensure!(path.is_file(), "{}", t("greyed.named_views_local_only"));
        Ok(Source {
            file: path.canonicalize()?,
            sheet: self.sheet_name.clone(),
        })
    }

    fn view_columns(&self) -> Vec<String> {
        self.table.columns.iter().map(|c| c.name.clone()).collect()
    }

    pub(crate) fn sort_named_view_rows(&mut self) {
        if let Some(s) = &self.named_view_sort
            && !s.keys.is_empty()
        {
            self.table.sort_row_indices(
                &mut self.filtered_rows,
                &s.keys,
                TextOrder::from_natural(s.natural),
            );
            self.named_view_row_positions = Some(
                self.filtered_rows
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(position, row)| (row, position))
                    .collect(),
            );
        } else {
            self.named_view_row_positions = None;
        }
    }

    pub(crate) fn visible_row_position(&self, row: usize) -> Option<usize> {
        if let Some(positions) = &self.named_view_row_positions {
            positions
                .get(&row)
                .copied()
                .filter(|&p| self.filtered_rows.get(p) == Some(&row))
        } else {
            self.filtered_rows.binary_search(&row).ok()
        }
    }

    /// File readers may not restore manual or conditional highlights. In that
    /// case reproduce each saved filter's matching rows without writing marks.
    pub(crate) fn saved_colour_matches(&self) -> Option<(HashSet<usize>, Vec<bool>)> {
        if !self.table.marks.is_empty() || !self.conditional_format_rules.is_empty() {
            return None;
        }
        let snapshots: Vec<_> = self
            .named_view_colour_rows
            .iter()
            .filter(|&(col, saved)| self.colour_filters.get(col) == Some(&saved.colour))
            .collect();
        if snapshots.is_empty() {
            return None;
        }
        let cols = snapshots.iter().map(|&(col, _)| *col).collect();
        let mut seen = HashMap::new();
        let matches = (0..self.table.row_count())
            .map(|row| {
                let key = row_identity(&self.table, row).to_hex();
                let occurrence = seen.entry(key).or_insert(0);
                *occurrence += 1;
                snapshots.iter().all(|(_, saved)| {
                    saved
                        .matching
                        .get(key.as_str())
                        .is_some_and(|&n| *occurrence <= n)
                })
            })
            .collect();
        Some((cols, matches))
    }

    fn capture_colour_rows(&self) -> HashMap<usize, SavedColour> {
        let mut saved = HashMap::new();
        for (&col, &colour) in &self.colour_filters {
            let prior = self.named_view_colour_rows.get(&col);
            if self.table.marks.is_empty()
                && self.conditional_format_rules.is_empty()
                && let Some(prior) = prior.filter(|p| p.colour == colour)
            {
                saved.insert(col, prior.clone());
            } else {
                saved.insert(
                    col,
                    SavedColour {
                        colour,
                        matching: HashMap::new(),
                    },
                );
            }
        }
        let keep_prior = self.table.marks.is_empty() && self.conditional_format_rules.is_empty();
        if saved.is_empty() || keep_prior {
            return saved;
        }
        use dbmaster::data::conditional_format::FormatRow;
        for row in 0..self.table.row_count() {
            let format = FormatRow::new(&self.conditional_format_rules, &self.table, row);
            let mut key = None;
            for (&col, entry) in &mut saved {
                if format.fill_colour(&self.table, row, col) == Some(entry.colour) {
                    let key = key
                        .get_or_insert_with(|| row_identity(&self.table, row).to_hex().to_string());
                    *entry.matching.entry(key.clone()).or_default() += 1;
                }
            }
        }
        saved
    }

    fn capture_view_sort(&self, natural: bool) -> ViewSort {
        if let Some(sort) = &self.named_view_sort {
            return sort.clone();
        }
        let Some(primary) = self.table.active_row_sort(None) else {
            return ViewSort::default();
        };
        let mark = self.table.undo_stack.iter().rposition(|a| {
            matches!(
                a,
                dbmaster::data::UndoAction::ReorderRows {
                    primary_sort: Some(_),
                    ..
                }
            )
        });
        for step in self.recipe.iter().rev() {
            if Some(step.undo_mark) == mark.map(|i| i + 1)
                && let dbmaster::data::recipe::RecipeStep::Sort(sort) = &step.step
            {
                let keys: Result<Vec<_>> = sort
                    .by
                    .iter()
                    .map(|key| Ok((self.table.column_index(&key.column)?, !key.descending)))
                    .collect();
                if let Ok(keys) = keys
                    && keys.first() == Some(&primary)
                {
                    return ViewSort {
                        keys,
                        natural: sort.natural,
                    };
                }
            }
        }
        ViewSort {
            keys: vec![primary],
            natural,
        }
    }
}

impl NamedView {
    fn apply(&self, tab: &mut TabState) -> Result<()> {
        let n = tab.table.col_count();
        ensure!(
            self.source == tab.view_source()?
                && self.columns == tab.view_columns()
                && self.hidden.len() < n
                && self
                    .hidden
                    .iter()
                    .chain(self.colours.keys())
                    .chain(self.values.keys())
                    .all(|&c| c < n)
                && self.predicates.iter().all(|p| p.0 < n)
                && self.sort.keys.iter().all(|k| k.0 < n),
            "{}",
            t("named_views.changed")
        );
        let predicates = self
            .predicates
            .iter()
            .map(|(col, op, value, case_sensitive)| {
                let op = CondOp::ALL
                    .iter()
                    .copied()
                    .find(|p| p.label() == op.as_str())
                    .ok_or_else(|| anyhow::anyhow!("{}", t("named_views.changed")))?;
                Ok(PredicateFilter {
                    col: *col,
                    op,
                    value: value.clone(),
                    case_sensitive: *case_sensitive,
                })
            })
            .collect::<Result<_>>()?;
        tab.hidden_columns = self.hidden.clone();
        tab.colour_filters = self.colours.clone();
        tab.named_view_colour_rows = self.colour_rows.clone();
        tab.column_filters = self.values.clone();
        tab.predicate_filters = predicates;
        // Transient filters are not part of this snapshot and cannot mask it.
        tab.search_text.clear();
        tab.search_nav.reset();
        tab.mark_filter_active = false;
        tab.mark_filter_hidden_snapshot = None;
        tab.duplicate_filter = None;
        tab.duplicate_filter_cache = None;
        tab.named_view_sort = Some(self.sort.clone());
        tab.filter_dirty = true;
        Ok(())
    }
}

fn read_views(path: &Path) -> Result<Vec<NamedView>> {
    match std::fs::read(path) {
        Ok(raw) => Ok(serde_json::from_slice(&raw)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn save_view(path: &Path, tab: &TabState, name: &str, natural: bool) -> Result<()> {
    let name = name.trim();
    ensure!(!name.is_empty(), "{}", t("named_views.name_hint"));
    let source = tab.view_source()?;
    let mut views = read_views(path)?;
    ensure!(
        !views.iter().any(|v| v.source == source && v.name == name),
        "{}",
        t("named_views.duplicate")
    );
    views.push(NamedView {
        name: name.into(),
        source,
        columns: tab.view_columns(),
        hidden: tab.hidden_columns.clone(),
        colours: tab.colour_filters.clone(),
        colour_rows: tab.capture_colour_rows(),
        values: tab.column_filters.clone(),
        predicates: tab
            .predicate_filters
            .iter()
            .map(|p| {
                (
                    p.col,
                    p.op.label().into(),
                    p.value.clone(),
                    p.case_sensitive,
                )
            })
            .collect(),
        sort: tab.capture_view_sort(natural),
    });
    let dir = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("{}", t("named_views.storage")))?;
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(temp.as_file_mut(), &views)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

#[derive(Clone)]
struct Dialog {
    tab: TabId,
    path: PathBuf,
    source: Source,
    name: String,
    views: Vec<NamedView>,
    error: Option<String>,
    size: DialogSize,
}

const DIALOG_ID: &str = "octa_named_views_dialog";

impl OctaApp {
    pub(crate) fn open_named_views(&mut self, ctx: &egui::Context) {
        let result = (|| -> Result<Dialog> {
            let tab = &self.tabs[self.active_tab];
            let source = tab.view_source()?;
            let path = AppSettings::config_dir()
                .ok_or_else(|| anyhow::anyhow!("{}", t("named_views.storage")))?
                .join("named-views.json");
            let views = read_views(&path)?;
            Ok(Dialog {
                tab: tab.id,
                path,
                source,
                name: String::new(),
                views,
                error: None,
                size: DialogSize::default(),
            })
        })();
        match result {
            Ok(dialog) => {
                ctx.data_mut(|d| d.insert_temp(egui::Id::new(DIALOG_ID), Some(dialog)));
            }
            Err(e) => self.status_message = Some((format!("{e:#}"), std::time::Instant::now())),
        }
    }

    pub(crate) fn render_named_views(&mut self, ctx: &egui::Context) {
        let id = egui::Id::new(DIALOG_ID);
        let Some(mut dialog) = ctx
            .data_mut(|d| d.remove_temp::<Option<Dialog>>(id))
            .flatten()
        else {
            return;
        };
        let tab = &mut self.tabs[self.active_tab];
        if tab.id != dialog.tab || tab.named_views_block().is_some() {
            return;
        }
        let mut open = true;
        let window = egui::Window::new(DIALOG_ID)
            .title_bar(false)
            .collapsible(false);
        let window = size_dialog_window(ctx, id, dialog.size, window, |w| w.default_width(380.0));
        let inner = window.show(ctx, |ui| {
            open = !dialog_header(
                ui,
                id.with("header"),
                egui::RichText::new(t("named_views.title").trim_end_matches('.')),
                &mut dialog.size,
            );
            if !open || dialog.size == DialogSize::Minimized {
                return;
            }
            ui.label(t("named_views.title_hint"));
            egui::ScrollArea::vertical()
                .max_height(230.0)
                .show(ui, |ui| {
                    for (idx, view) in dialog
                        .views
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| v.source == dialog.source)
                    {
                        if ui
                            .push_id(idx, |ui| {
                                ui.button(view.name.as_str())
                                    .on_hover_text(t("named_views.open_hint"))
                            })
                            .inner
                            .clicked()
                        {
                            dialog.error = view.apply(tab).err().map(|e| format!("{e:#}"));
                        }
                    }
                });
            ui.separator();
            control_row(ui, |ui| {
                let hint = t("named_views.name_hint");
                control_text_edit(
                    ui,
                    ui.available_width().min(200.0),
                    egui::TextEdit::singleline(&mut dialog.name)
                        .hint_text(hint.as_str())
                        .char_limit(120),
                )
                .on_hover_text(hint.as_str());
                let can_save = !dialog.name.trim().is_empty();
                if ui
                    .add_enabled(can_save, egui::Button::new(t("common.save")))
                    .on_hover_text(t("named_views.save_hint"))
                    .on_disabled_hover_text(hint)
                    .clicked()
                {
                    match save_view(&dialog.path, tab, &dialog.name, self.settings.natural_sort)
                        .and_then(|()| read_views(&dialog.path))
                    {
                        Ok(views) => {
                            dialog.views = views;
                            dialog.name.clear();
                            dialog.error = None;
                        }
                        Err(e) => dialog.error = Some(format!("{e:#}")),
                    }
                }
            });
            if let Some(error) = &dialog.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
        if let Some(inner) = inner {
            remember_dialog_rect(ctx, id, dialog.size, inner.response.rect);
        }
        if open {
            ctx.data_mut(|d| d.insert_temp(id, Some(dialog)));
        }
    }
}

#[cfg(test)]
#[path = "named_views_tests.rs"]
mod tests;
