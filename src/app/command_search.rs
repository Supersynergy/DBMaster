//! Find a command (Ctrl+K): a window searching every command. Picking one
//! queues it (`shortcuts::queue_command`) and it runs next frame as its shortcut
//! would, except that a focused text field does not hold it back
//! (`shortcuts::command_firing`): the user asked for it by name.

use eframe::egui;
use egui::text::{LayoutJob, TextFormat};
use strum::IntoEnumIterator;

use dbmaster::data::ViewMode;
use dbmaster::i18n::{t, t_english};
use dbmaster::ui::command_match::rank;
use dbmaster::ui::settings::{
    DialogSize, center_on_first_show, dialog_header, remember_dialog_rect, size_dialog_window,
};
use dbmaster::ui::shortcuts::{ShortcutAction as SA, queue_command};

use super::dialogs::add_column::FormulaExamples;
use super::state::OctaApp;

fn window_id() -> egui::Id {
    egui::Id::new("octa_command_search")
}

fn size_key() -> egui::Id {
    window_id().with("octa_dlg_size")
}

/// The search field. Its focus decides who gets the arrow keys, Enter and Escape.
fn field_id() -> egui::Id {
    window_id().with("query")
}

#[derive(Default)]
pub(crate) struct CommandSearchState {
    query: String,
    selected: usize,
    scroll_y: f32,
    prev_focus: Option<egui::Id>,
    focus_set: bool,
}

const GROUPED_RELATIONSHIP: &str = "related_group.command";
const DECIMAL_RELATIONSHIP: &str = "related_group.decimal_filter";
const DATE_RELATIONSHIP: &str = "related_group.date_filter";
const CLOCK_RELATIONSHIP: &str = "related_group.clock_filter";
const TIMESTAMP_RELATIONSHIP: &str = "related_group.timestamp_filter";

fn is_grouped_relationship(key: &str) -> bool {
    matches!(
        key,
        GROUPED_RELATIONSHIP
            | DECIMAL_RELATIONSHIP
            | DATE_RELATIONSHIP
            | CLOCK_RELATIONSHIP
            | TIMESTAMP_RELATIONSHIP
    )
}

/// Features that live inside a dialog and have no command of their own: the
/// name the dialog gives them, and the command that opens that dialog. Find a
/// command lists each under its own name. A new kind, method or option inside
/// a dialog gets a line here (CLAUDE.md, "Findable by name").
pub(crate) const INSIDE: &[(&str, SA)] = &[
    ("lead_contact.title", SA::OpenLeadBatch),
    ("lead_coverage.title", SA::OpenLeadBatch),
    ("lead_result_source.title", SA::OpenLeadBatch),
    ("lead_email_domain.title", SA::OpenLeadBatch),
    ("start.lead_lookup", SA::MultiSearch),
    ("lead_delimited.add_sources", SA::OpenLeadBatch),
    ("lead_catalogue.use_scope", SA::OpenLeadBatch),
    ("lead_catalogue.add_range", SA::OpenLeadBatch),
    ("lead_batch.more_names", SA::OpenLeadBatch),
    ("lead_batch.status_filter", SA::OpenLeadBatch),
    ("summary_stat.unique_count", SA::OpenFullTableFormula),
    ("lead_review.preview_filtered", SA::OpenLeadReview),
    ("lead_original.sqlite_title", SA::OpenLeadBatch),
    ("lead_parquet.title", SA::OpenLeadBatch),
    #[cfg(unix)]
    ("lead_delimited.title", SA::OpenLeadBatch),
    #[cfg(unix)]
    ("lead_xlsx_original.title", SA::OpenLeadBatch),
    ("lead_decisions.save", SA::OpenLeadCompare),
    ("lead_decisions.manage", SA::OpenLeadCompare),
    ("instant_search.placeholder", SA::FocusSearch),
    ("fake_kind.email", SA::OpenRowLinks),
    ("fake_kind.phone", SA::OpenRowLinks),
    ("report.open", SA::OpenRowLinks),
    ("chart.seasonality_to_table", SA::OpenChart),
    ("chart.target_line", SA::OpenChart),
    ("retype.zones_heading", SA::OpenRetypeColumn),
    ("enum2.scope_places", SA::MultiSearch),
    ("gui.kind_pareto", SA::OpenChart),
    ("dialog.tc_kind_working_days", SA::OpenTimeCalc),
    ("dialog.vf_count_words", SA::ColumnValueFrequency),
    ("dialog.vf_count_pairs", SA::ColumnValueFrequency),
    ("dialog.vf_result_tab", SA::ColumnValueFrequency),
    ("dialog.cnf_whole_row", SA::OpenConditionalFormat),
    ("dialog.cnf_load_rows", SA::OpenConditionalFormat),
    ("dialog.cnf_save_rows", SA::OpenConditionalFormat),
    ("dialog.cnf_priority", SA::OpenConditionalFormat),
    ("recipe.save_shared", SA::ToggleRecipePanel),
    ("settings.reduce_motion", SA::OpenSettings),
    ("ccol.add_condition", SA::OpenConditionalFormat),
    ("transform_op.split", SA::OpenTransform),
    ("outliers.method_neighbours", SA::OpenOutliers),
    ("calc.kind_previous", SA::OpenCalculatedColumn),
    ("calc.kind_next", SA::OpenCalculatedColumn),
    ("calc.kind_session", SA::OpenCalculatedColumn),
    ("calc.kind_abc", SA::OpenCalculatedColumn),
    ("graph.only_branch", SA::OpenJsonGraph),
    ("graph.hide_branch", SA::OpenJsonGraph),
    ("graph.area", SA::OpenJsonGraph),
    ("graph.reset", SA::OpenJsonGraph),
    ("refdata.mode_currency", SA::OpenReferenceData),
    ("refdata.mode_inflation", SA::OpenReferenceData),
    ("online.inflation", SA::OpenReferenceData),
    ("refdata.mode_places", SA::OpenReferenceData),
    ("refdata.key_postcode", SA::OpenReferenceData),
    ("refdata.key_kreis", SA::OpenReferenceData),
    ("facet.colour_overview", SA::OpenColumnFilter),
    ("join.preview", SA::OpenJoin),
    ("refint.compare", SA::OpenReferential),
    ("relmap.trail", SA::OpenRelMap),
    ("relmap_composite.command", SA::OpenRelMap),
    ("relmap_verified.show", SA::OpenRelMap),
    ("relmap_unassigned.inspect", SA::OpenRelMap),
    ("relmap_native.title", SA::OpenRelMap),
    ("relmap_binding.load", SA::OpenRelMap),
    ("relmap_uniq.measure", SA::OpenRelMap),
    ("relmap_binding.save", SA::OpenRelMap),
    ("relmap.trail_compare", SA::OpenRelMap),
    ("relmap.trail_compare", SA::OpenRelMap),
    (GROUPED_RELATIONSHIP, SA::OpenFormulaScope),
    (DECIMAL_RELATIONSHIP, SA::OpenFormulaScope),
    (DATE_RELATIONSHIP, SA::OpenFormulaScope),
    (CLOCK_RELATIONSHIP, SA::OpenFormulaScope),
    (TIMESTAMP_RELATIONSHIP, SA::OpenFormulaScope),
    ("related_refresh.lineage", SA::OpenRelatedRefresh),
    ("model_names.enable", SA::OpenModelPackage),
    ("refdata.key_nuts", SA::OpenReferenceData),
    // Cell right-click file actions on a path the cell text points at.
    ("context_menu.open_file", SA::OpenFile),
    ("context_menu.reveal_file", SA::OpenFile),
    ("context_menu.open_file_in_tab", SA::OpenFile),
    ("context_menu.copy_file_path", SA::OpenFile),
    ("sql.ask_history", SA::ToggleSqlPanel),
    // A new library, the workspace's button: opens the Libraries form.
    ("library.form_new", SA::Libraries),
    // A tab's or a sidebar row's right-click: the form, filled in.
    ("library.add_as", SA::Libraries),
    // The table picker a database or other multi-table file raises on open.
    ("table_picker.open_ticked", SA::OpenFile),
    ("table_picker.filter", SA::OpenFile),
    // The box on every connection form; the database one names them all.
    ("db.assistant_asks", SA::OpenSettings),
    ("ocr.settings_title", SA::OpenSettings),
    // The handle and arrows before every saved connection, endpoint,
    // library and chat profile in Settings.
    ("reorder.drag", SA::OpenSettings),
    // Table View: whether a copy takes hidden columns along.
    ("settings.copy_hidden_columns", SA::OpenSettings),
    // SQL > Editor: problems marked while writing.
    ("settings.sql_mark_problems", SA::OpenSettings),
    ("settings.sql_by_moment", SA::OpenSettings),
    ("settings.join_by_moment", SA::OpenSettings),
    // The Compare view's Ordered and Join results.
    ("compare.open_table", SA::CompareSelectedTabs),
    // The database and cloud connection forms' button.
    ("db.test_connection", SA::OpenSettings),
    // A folder library's choice in the Libraries form.
    ("library.subfolders", SA::Libraries),
    // SQL > Libraries: how far a cloud library with subfolders lists.
    ("settings.library_list_limit", SA::OpenSettings),
    // SQL > Libraries: the question, and how fetched tables are kept.
    ("settings.confirm_same_source_libraries", SA::OpenSettings),
    ("settings.library_reuse_minutes", SA::OpenSettings),
    ("settings.library_cache_limit", SA::OpenSettings),
    ("settings.library_cache_folder", SA::OpenSettings),
    ("settings.keep_library_tables", SA::OpenSettings),
    // Chat / Assistant: what the Ask boxes send and keep.
    ("chat.ask_sample_values", SA::OpenSettings),
    ("chat.ask_history_limit", SA::OpenSettings),
    // Classify with Jev answered by a server of the user's own.
    ("jev.server", SA::OpenSettings),
    // A Google Cloud connection's key for Delta and Iceberg tables.
    ("cloud.gcs_hmac_id", SA::OpenSettings),
    // The Pivot dialog's button that writes a native Excel pivot table.
    ("dialog.pv_excel", SA::OpenPivot),
    // The cloud connection form's Hugging Face kind.
    ("cloud.hf_dataset", SA::OpenSettings),
    // A file kind with no control of its own: an e-invoice opens as tables.
    ("file_menu.e_invoices", SA::OpenFile),
    ("file_menu.sheet_tables", SA::OpenFile),
    // A workbook opens as Excel shows it: hidden rows and columns, merges.
    ("inside.excel_hidden_merged", SA::OpenFile),
    ("dialog.msort_own_order", SA::OpenMultiSort),
    // Save to database: change the rows that are there, add the others.
    ("dialog.swb_mode_update", SA::SaveTableToDb),
    // The SQL editor's target: a server, in its own language (MongoDB too).
    ("sql.run_on", SA::ToggleSqlPanel),
    // The editor keeps the name SQL; NoSQL databases are queried there too.
    ("sql.other_languages_note", SA::ToggleSqlPanel),
    // Find duplicates: the Merge mode and its rules per column.
    ("merge.mode", SA::FindDuplicates),
    // Find near-duplicates: merge each group, after a confirm step.
    ("merge.out_merge", SA::OpenFuzzyDuplicates),
    // Save As: the character set of a CSV, TSV, text or fixed-width file.
    ("charset.label", SA::SaveFileAs),
    // Saving files: the question about time zones and its standing answer.
    ("settings.time_zones", SA::OpenSettings),
    // Save As: fixed-width text, with its Columns section.
    ("fmtname.fwf", SA::SaveFileAs),
    // Split into files: one workbook, a sheet per value.
    ("partwb.one_workbook", SA::OpenPartition),
    // A file kind with no control of its own: Word and Writer tables open.
    ("inside.word_writer_tables", SA::OpenFile),
    // Opening files: how many of them open at once.
    ("doctables.auto_open", SA::OpenSettings),
    // Right-click Hide on a connection or library in the side trees; the
    // tree's Hidden line shows them again.
    ("sidebar.hide", SA::ToggleDbBrowser),
    ("sidebar.hide", SA::ToggleCloudBrowser),
    ("sidebar.hide", SA::ToggleSqlPanel),
    // A BigQuery connection's project that runs and pays for the queries.
    ("db.bq_billing_project", SA::OpenSettings),
    // An Elasticsearch or OpenSearch connection on a trusted network.
    ("db.password_over_http", SA::OpenSettings),
];

/// A Settings row's label without its closing colon (` :` in French), so
/// it reads as a name in the list.
fn unlabel(label: String) -> String {
    label.trim_end_matches([':', ' ']).to_string()
}

/// One listed command, in rank order.
struct Row {
    action: SA,
    example: Option<&'static str>,
    /// The catalogue key the hover text hangs off (`<key>_hint`).
    hint_of: &'static str,
    name: String,
    place: String,
    keys: String,
    why: Option<String>,
}

struct RowStyle {
    title: egui::FontId,
    context: egui::FontId,
    height: f32,
}

impl RowStyle {
    fn new(ui: &egui::Ui) -> Self {
        Self {
            title: egui::TextStyle::Button.resolve(ui.style()),
            context: egui::TextStyle::Small.resolve(ui.style()),
            // A long name may use both lines. Reserve two lines of the
            // larger font so wrapping never changes the virtual row pitch.
            height: (2.0
                * ui.text_style_height(&egui::TextStyle::Button)
                    .max(ui.text_style_height(&egui::TextStyle::Small))
                + 2.0 * ui.spacing().button_padding.y
                + 4.0)
                .ceil()
                .max(ui.spacing().interact_size.y),
        }
    }

    fn show(&self, ui: &mut egui::Ui, row: &Row, selected: bool) -> egui::Response {
        let weak = ui.visuals().weak_text_color();
        let key = (!row.keys.is_empty()).then(|| {
            ui.fonts_mut(|f| f.layout_no_wrap(row.keys.clone(), self.context.clone(), weak))
        });
        let gap = 12.0;
        // The shortcut adds both a growing spacer and the shortcut atom.
        let reserved = key.as_ref().map_or(0.0, |g| g.size().x + 2.0 * gap);
        let mut job = LayoutJob::default();
        job.wrap.max_width =
            (ui.available_width() - 2.0 * ui.spacing().button_padding.x - reserved - 4.0).max(1.0);
        job.wrap.max_rows = 2;
        let primary = TextFormat::simple(self.title.clone(), ui.visuals().strong_text_color());
        let secondary = TextFormat::simple(self.context.clone(), weak);
        job.append(&row.name, 0.0, primary);
        if !row.place.is_empty() {
            job.append("\n", 0.0, secondary.clone());
            job.append(&row.place, 0.0, secondary);
        }
        // Pre-layout so the button does not replace the two-line wrap limit.
        let text = ui.fonts_mut(|f| f.layout_job(job));
        let mut button = egui::Button::selectable(selected, egui::WidgetText::Galley(text))
            .min_size(egui::vec2(0.0, self.height))
            .gap(gap);
        if let Some(key) = key {
            button = button.shortcut_text(egui::WidgetText::Galley(key));
        }
        // A command keeps its UI identity if filtering moves it to another
        // position. A mouse-up cannot activate a new result in the old slot.
        let response = ui
            .push_id((row.action, row.hint_of, row.example), |ui| {
                ui.add_enabled(row.why.is_none(), button)
            })
            .inner;
        let hint_key = format!("{}_hint", row.hint_of);
        let hint = t(&hint_key);
        if let Some(why) = &row.why {
            response.on_disabled_hover_text(format!("{}\n{why}", row.name))
        } else if hint != hint_key {
            response.on_hover_text(format!("{}\n{hint}", row.name))
        } else {
            response.on_hover_text(&row.name)
        }
    }
}

impl OctaApp {
    pub(crate) fn open_command_search(&mut self, ctx: &egui::Context) {
        // Already open, perhaps minimised or with focus elsewhere: bring it back.
        if let Some(st) = &mut self.command_search {
            st.focus_set = false;
            if ctx.data(|d| d.get_temp::<DialogSize>(size_key())) == Some(DialogSize::Minimized) {
                ctx.data_mut(|d| d.insert_temp(size_key(), DialogSize::Normal));
            }
            return;
        }
        self.command_search = Some(CommandSearchState {
            prev_focus: ctx.memory(|m| m.focused()),
            ..Default::default()
        });
    }

    /// Why `a` cannot run now, in the menus' own words. The dispatch
    /// conditions in `shortcuts_dispatch.rs` stay authoritative; this only
    /// greys the row.
    pub(crate) fn command_unavailable(&self, a: SA) -> Option<String> {
        let tab = self.tabs.get(self.active_tab);
        let has_table = tab.is_some_and(|t| t.table.col_count() > 0);
        let need_table = || (!has_table).then(|| t("greyed.need_table"));
        let need_edit = || {
            need_table().or_else(|| {
                self.is_readonly()
                    .then(|| t("context_menu.header_row_readonly"))
            })
        };
        let need_db =
            || (!tab.is_some_and(|t| t.db_origin.is_some())).then(|| t("greyed.need_db_tab"));
        let need_file =
            || (!tab.is_some_and(|t| t.table.source_path.is_some())).then(|| t("greyed.need_file"));
        match a {
            SA::OpenNamedViews => need_table().or_else(|| tab?.named_views_block().map(t)),
            SA::OpenLeadReview => (!self
                .tabs
                .iter()
                .any(|t| t.protected_origin.is_none() && t.table.col_count() > 0))
            .then(|| t("lead_batch.need_sources")),
            SA::OpenFullTableFormula => self.full_table_formula_unavailable(),
            SA::OpenTemporalRelationship => self.temporal_relationship_unavailable(),
            SA::OpenFormulaVersions => (!self.tabs.iter().any(|t| !t.related_recipes.is_empty()))
                .then(|| t("formula_versions.need_recipe")),
            SA::OpenFormulaDependencies => tab
                .is_none_or(|t| t.related_recipes.is_empty())
                .then(|| t("formula_deps.need_recipe")),
            SA::OpenRelatedRefresh => need_table().or_else(|| {
                tab.is_none_or(|t| t.related_recipes.is_empty())
                    .then(|| t("related_refresh.need_recipe"))
            }),
            SA::ToggleFocusGuides => need_table().or_else(|| tab?.focus_guides_block().map(t)),
            SA::FillDown | SA::FillRight => {
                use super::fill_down::Direction;
                let direction = if a == SA::FillRight {
                    Direction::Right
                } else {
                    Direction::Down
                };
                need_edit().or_else(|| tab?.fill_block(direction).map(t))
            }
            SA::DeleteRow
            | SA::DuplicateRow
            | SA::InsertRowBelow
            | SA::EditCell
            | SA::LowercaseSelection
            | SA::UppercaseSelection
            | SA::Cut
            | SA::Paste
            | SA::OpenTransform
            | SA::OpenConditionalColumn
            | SA::OpenHashColumns
            | SA::OpenCalculatedColumn
            | SA::OpenFormulaExamples
            | SA::OpenFormulaScope
            | SA::OpenClassify
            | SA::OpenAnonymize
            | SA::OpenPseudonymise
            | SA::OpenRestoreValues
            | SA::OpenDedupe
            | SA::OpenImpute
            | SA::OpenRetypeColumn
            | SA::OpenRenameColumns
            | SA::OpenTidyUp
            | SA::OpenTimeCalc
            | SA::FillSeries
            | SA::ApplyRecipe => need_edit(),
            SA::OpenPivot
            | SA::OpenColumnFilter
            | SA::OpenConditionalFormat
            | SA::OpenValidation
            | SA::OpenMultiSort
            | SA::OpenNumberFormat
            | SA::OpenCleanupPanel
            | SA::OpenTimeseries
            | SA::OpenCorrelation
            | SA::OpenLookups
            | SA::OpenDistCompare
            | SA::OpenReferential
            | SA::OpenTranspose
            | SA::OpenRowCompare
            | SA::OpenRandomSample
            | SA::OpenChart
            | SA::OpenSummary
            | SA::OpenQualityReport
            | SA::ColumnValueFrequency
            | SA::FindDuplicates
            | SA::OpenFuzzyDuplicates
            | SA::OpenOutliers
            | SA::OpenPii
            | SA::ExportPdf
            | SA::SaveFileAs
            | SA::SaveTableToDb
            | SA::ExportSchema
            | SA::CopyAsMarkdown
            | SA::CopyAsInList
            | SA::CopyAsJson
            | SA::CopyAsInsert
            | SA::Copy
            | SA::Mark
            | SA::FilterToMarked
            | SA::FitAllColumns
            | SA::FitAllRows
            | SA::SelectAllRows
            | SA::GoToCell
            | SA::OpenPartition
            | SA::OpenTestData => need_table(),
            SA::SelectBlanks => need_table().or_else(|| {
                tab.and_then(|tab| {
                    if tab.view_mode != dbmaster::data::ViewMode::Table {
                        Some(t("greyed.need_table_view"))
                    } else {
                        tab.filtered_rows
                            .is_empty()
                            .then(|| t("search_menu.select_blanks_none"))
                    }
                })
            }),
            SA::OpenRowLinks => self.row_links_unavailable(),
            SA::FilterToCellValue => self.selected_cell_filter().err().map(t),
            SA::FilterByCellColour => self.selected_cell_colour_filter().err().map(t),
            SA::ShowPivotSource => self.selected_pivot_source().err().map(t),
            SA::FillSelectedValue => self.fill_value_unavailable(),

            SA::ShowRowsBehind => tab
                .is_none_or(|t| t.drill.is_none())
                .then(|| t("greyed.not_an_analysis")),
            SA::OpenJsonGraph => tab
                .is_none_or(|t| !t.available_view_modes().contains(&ViewMode::Graph))
                .then(|| t("greyed.view_graph")),
            SA::SaveDbSql | SA::RunSqlOnServer => need_db(),
            SA::ToggleFollow
            | SA::OpenFileVersions
            | SA::OpenTableFolder
            | SA::OpenGitCompare
            | SA::OpenFileInternals => need_file(),
            SA::OpenDbOverview => self
                .settings
                .db_connections
                .is_empty()
                .then(|| t("greyed.need_db_connection")),
            _ => None,
        }
    }

    /// The commands matching the query, best first: names starting with it,
    /// then the rest, each in the order the actions are declared.
    fn command_rows(&self, query: &str) -> Vec<Row> {
        let shortcuts = &self.settings.shortcuts;
        // (action, key of the name, name, where it lives, English name)
        let commands = SA::iter().filter(|a| a.in_command_search()).map(|a| {
            let place = t(a.place_key());
            (
                a,
                a.name_key(),
                a.display_name(),
                place,
                a.label().to_string(),
            )
        });
        let inside = INSIDE.iter().map(|&(key, a)| {
            let place = if is_grouped_relationship(key) {
                t("dialog.add_column_title")
            } else {
                a.display_name()
            };
            (a, key, unlabel(t(key)), place, t_english(key))
        });
        // Every engine the connection form's picker offers, under the name the
        // picker shows (a proper noun, the same in every language), so typing
        // "MongoDB" finds where such a connection is made.
        let engines = dbmaster::db::DbEngine::ALL.iter().map(|e| {
            let a = SA::OpenSettings;
            (
                a,
                "db.engine",
                e.label().to_string(),
                a.display_name(),
                e.label().to_string(),
            )
        });
        let mut rows: Vec<(u8, usize, Row)> = commands
            .chain(inside)
            .chain(engines)
            .enumerate()
            .filter_map(|(i, (a, hint_of, name, place, english))| {
                let r = rank(query, &name, &place, &english)?;
                let combo = shortcuts.combo(a);
                let keys = if combo.key.is_some()
                    && !is_grouped_relationship(hint_of)
                    && !matches!(
                        hint_of,
                        "lead_catalogue.use_scope"
                            | "lead_catalogue.add_range"
                            | "lead_result_source.title"
                            | "lead_email_domain.title"
                            | "start.lead_lookup"
                    ) {
                    combo.label()
                } else {
                    String::new()
                };
                let why = if is_grouped_relationship(hint_of) {
                    self.grouped_relationship_unavailable()
                } else if matches!(
                    hint_of,
                    "lead_catalogue.use_scope" | "lead_catalogue.add_range"
                ) {
                    self.lead_catalogue_unavailable()
                } else if hint_of == "lead_result_source.title" {
                    self.lead_result_sources_unavailable()
                } else if hint_of == "lead_email_domain.title" {
                    self.lead_email_domain_unavailable()
                } else if hint_of == "start.lead_lookup" {
                    self.lead_search_unavailable()
                } else {
                    self.command_unavailable(a)
                };
                Some((
                    r,
                    i,
                    Row {
                        action: a,
                        example: None,
                        hint_of,
                        name,
                        place,
                        keys,
                        why,
                    },
                ))
            })
            .collect();
        rows.sort_by_key(|r| (r.0, r.1));
        let mut rows: Vec<_> = rows.into_iter().map(|(_, _, row)| row).collect();
        if let Some((example, name)) = FormulaExamples::command_example(query) {
            let action = SA::OpenFormulaExamples;
            rows.insert(
                0,
                Row {
                    action,
                    example: Some(example),
                    hint_of: action.name_key(),
                    name,
                    place: action.display_name(),
                    keys: String::new(),
                    why: self.command_unavailable(action),
                },
            );
        }
        rows
    }

    pub(crate) fn render_command_search(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.command_search.take() else {
            return;
        };
        // Read before the box draws, so its text field never sees them, and only
        // while that field has focus: the box can stay open beside other work,
        // and these are the table's keys too.
        let (down, up, enter, escape) = if ctx.memory(|m| m.has_focus(field_id())) {
            ctx.input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                )
            })
        } else {
            Default::default()
        };
        let mut run: Option<(SA, Option<&'static str>, &'static str)> = None;
        let mut close = escape;
        let mut size = ctx.data_mut(|d| d.get_temp::<DialogSize>(size_key()).unwrap_or_default());
        let minimized = size == DialogSize::Minimized;
        let max_content_width = (ctx.content_rect().width() - 24.0).max(120.0);
        let default_width = max_content_width.min(560.0);
        let center = center_on_first_show(ctx, egui::vec2(default_width, 440.0));
        let window = egui::Window::new("octa_command_search")
            .id(window_id())
            .title_bar(false)
            .collapsible(false)
            // Over every other dialog, so a command can be found whatever is open.
            .order(egui::Order::Foreground);
        let window = size_dialog_window(ctx, window_id(), size, window, |w| {
            w.resizable(true)
                .default_width(default_width)
                .default_height(440.0)
                .min_width(max_content_width.min(320.0))
                .max_width(max_content_width)
                .min_height(200.0)
                .default_pos(center)
        });
        let inner = window.show(ctx, |ui| {
            if dialog_header(
                ui,
                "octa_command_search_header",
                egui::RichText::new(t("command_search.title")),
                &mut size,
            ) {
                close = true;
            }
            if minimized {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let edit = ui
                    .add(
                        egui::TextEdit::singleline(&mut st.query)
                            .id(field_id())
                            // Claim Escape, or egui drops the focus at the start of
                            // the frame and the check above never sees the key.
                            .event_filter(egui::EventFilter {
                                horizontal_arrows: true,
                                vertical_arrows: true,
                                escape: true,
                                ..Default::default()
                            })
                            .hint_text(t("command_search.placeholder"))
                            .desired_width(f32::INFINITY),
                    )
                    .on_hover_text(t("command_search.box_hint"));
                if !st.focus_set {
                    edit.request_focus();
                    st.focus_set = true;
                }
                if edit.changed() {
                    st.selected = 0;
                    st.scroll_y = 0.0;
                }

                // TextEdit may receive text or a paste in the same frame as
                // Enter. Match the new text before drawing or running a row.
                let rows = self.command_rows(&st.query);
                let last = rows.len().saturating_sub(1);
                st.selected = st.selected.min(last);
                if down {
                    st.selected = (st.selected + 1).min(last);
                }
                if up {
                    st.selected = st.selected.saturating_sub(1);
                }
                if !close
                    && enter
                    && let Some(row) = rows.get(st.selected).filter(|r| r.why.is_none())
                {
                    run = Some((row.action, row.example, row.hint_of));
                }

                if rows.is_empty() {
                    ui.weak(t("command_search.none"));
                    return;
                }
                let style = RowStyle::new(ui);
                let pitch = style.height + ui.spacing().item_spacing.y;
                let height = ui.available_height();
                if up || down {
                    let top = st.selected as f32 * pitch;
                    let bottom = top + style.height;
                    if top < st.scroll_y {
                        st.scroll_y = top;
                    } else if bottom > st.scroll_y + height {
                        st.scroll_y = (bottom - height).max(0.0);
                    }
                }
                let list = egui::ScrollArea::vertical()
                    .id_salt("command_results")
                    .auto_shrink([false, false])
                    .animated(false)
                    .vertical_scroll_offset(st.scroll_y)
                    .show_rows(ui, style.height, rows.len(), |ui, visible| {
                        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                            for idx in visible {
                                let row = &rows[idx];
                                if style.show(ui, row, idx == st.selected).clicked() && !close {
                                    run = Some((row.action, row.example, row.hint_of));
                                }
                            }
                        });
                    });
                st.scroll_y = list.state.offset.y;
            });
        });
        if let Some(inner) = inner {
            remember_dialog_rect(ctx, window_id(), size, inner.response.rect);
        }
        if let Some((action, example, key)) = run {
            if is_grouped_relationship(key) {
                self.open_grouped_relationship(ctx);
            } else if matches!(key, "lead_catalogue.use_scope" | "lead_catalogue.add_range") {
                self.open_lead_catalogue(ctx);
            } else if key == "lead_result_source.title" {
                self.open_lead_result_sources(ctx);
            } else if key == "lead_email_domain.title" {
                self.open_lead_email_domain(ctx);
            } else if key == "start.lead_lookup" {
                self.open_lead_search(ctx);
            } else if let Some(example) = example {
                self.open_formula_examples_with_query(Some(example));
            } else {
                queue_command(action);
            }
            close = true;
            ctx.request_repaint();
        }
        ctx.data_mut(|d| d.insert_temp(size_key(), if close { DialogSize::Normal } else { size }));
        if close {
            if let Some(id) = st.prev_focus {
                ctx.memory_mut(|m| m.request_focus(id));
            } else {
                ctx.memory_mut(|m| m.stop_text_input());
            }
            return;
        }
        self.command_search = Some(st);
    }
}

#[cfg(test)]
#[path = "command_search_tests.rs"]
mod tests;
