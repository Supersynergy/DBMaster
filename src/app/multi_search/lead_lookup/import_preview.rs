//! An isolated, cancellable before/after run over a reviewed model's sources.

use super::*;

pub(super) struct Side {
    pub(super) mappings: mapping::Mappings,
    pub(super) targets: Vec<loaded::Target>,
    pub(super) delimited: Vec<loaded::Target>,
    pub(super) tables: loaded::FrozenTables,
}

#[derive(Clone)]
pub(super) struct FileSeal {
    asked: PathBuf,
    canonical: PathBuf,
    stamp: String,
}

impl FileSeal {
    pub(super) fn capture(asked: PathBuf, canonical: PathBuf) -> Result<Self> {
        let stamp = import_model::native_stamp(&canonical)?;
        let seal = Self {
            asked,
            canonical,
            stamp,
        };
        anyhow::ensure!(seal.current(), "Model preview source changed.");
        Ok(seal)
    }

    fn current(&self) -> bool {
        self.asked
            .canonicalize()
            .is_ok_and(|path| path == self.canonical)
            && import_model::native_stamp(&self.canonical).is_ok_and(|stamp| stamp == self.stamp)
    }
}

pub(crate) struct ModelScan {
    pub(super) native: NativeInputs,
    pub(super) files: Vec<FileSeal>,
    pub(super) before: Side,
    pub(super) after: Side,
    pub(super) fields: FieldScope,
    pub(super) query: String,
    pub(super) aliases: Option<aliases::Expansion>,
    pub(super) filter: ResultFilter,
    pub(super) order: presets::Order,
    pub(super) omitted_sources: Vec<String>,
    pub(super) source_slots: BTreeMap<SourceKey, u16>,
}

#[derive(Clone, Debug)]
pub(crate) enum ModelScanStatus {
    Before,
    After,
    Ready(Vec<String>),
    Incomplete,
    IncompleteSources(Vec<String>),
    Stale,
}

#[derive(Clone, Copy)]
pub(super) enum Gap {
    Rows,
    Check,
    Omitted,
}

pub(super) fn coverage_line(slot: Option<u16>, source: &str, gap: Gap) -> String {
    let de = dbmaster::i18n::current_language() == "de";
    let reason = match gap {
        Gap::Rows => label(de, "Zeilen nicht vollständig geprüft", "Rows not fully checked"),
        Gap::Check => label(de, "Quelle konnte nicht geprüft werden", "Source could not be checked"),
        Gap::Omitted => label(de, "Wegen Vorschaugrenze oder Formelausgabe ausgelassen",
            "Omitted because of preview limits or formula outputs"),
    };
    let source = display_value(source);
    if let Some(slot) = slot {
        format!("{} {slot} - {source}: {reason}", label(de, "Quelle", "Source"))
    } else {
        format!("{source}: {reason}")
    }
}

pub(super) fn coverage_lines(
    before: impl IntoIterator<Item = String>,
    after: impl IntoIterator<Item = String>,
    omitted: impl IntoIterator<Item = String>,
) -> Vec<String> {
    let de = dbmaster::i18n::current_language() == "de";
    let before_sources = before.into_iter().collect::<BTreeSet<_>>();
    let before = label(de, "Bisherige Zuordnung", "Current mapping");
    let after_title = label(de, "Geplante Zuordnung", "Planned mapping");
    let limit_title = label(de, "Nicht verglichen", "Not compared");
    // Only source labels and fixed reasons reach this list. Underlying
    // SQL errors may contain private values, and are deliberately omitted.
    let mut lines = Vec::new();
    let mut count = 0;
    for (phase, sources) in [
        (before, before_sources),
        (after_title, after.into_iter().collect::<BTreeSet<_>>()),
        (limit_title, omitted.into_iter().collect()),
    ] {
        count += sources.len();
        for source in sources.into_iter().take(12_usize.saturating_sub(lines.len())) {
            lines.push(format!("{phase} - {source}"));
        }
    }
    if count > lines.len() {
        lines.push(format!("{}: {}", label(de, "Weitere Quellhinweise", "Other source notices"), count - lines.len()));
    }
    lines
}

impl ModelScanStatus {
    pub(crate) fn running(&self) -> bool {
        matches!(self, Self::Before | Self::After)
    }
}

pub(crate) struct ModelScanJob {
    state: Arc<Mutex<ModelScanStatus>>,
    control: Arc<Control>,
    files: Vec<FileSeal>,
}

impl ModelScanJob {
    pub(crate) fn status(&self) -> ModelScanStatus {
        let state = match self.state.lock() {
            Ok(state) => state.clone(),
            Err(_) => ModelScanStatus::Incomplete,
        };
        if !state.running() && !self.files.iter().all(FileSeal::current) {
            ModelScanStatus::Stale
        } else {
            state
        }
    }

    pub(crate) fn cancel(&self) {
        self.control.stop();
    }

    #[cfg(test)]
    pub(crate) fn pending_for_test() -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(ModelScanStatus::Before)),
            control: Arc::new(Control::default()),
            files: Vec::new(),
        })
    }

    #[cfg(test)]
    pub(crate) fn stopped(&self) -> bool {
        self.control.stopped()
    }
}

impl Drop for ModelScanJob {
    fn drop(&mut self) {
        self.control.stop();
    }
}

impl ModelScan {
    pub(crate) fn start(
        self,
        ctx: egui::Context,
        long_tasks: &crate::app::notify_watch::LongTasks,
    ) -> Result<Arc<ModelScanJob>> {
        let state = Arc::new(Mutex::new(ModelScanStatus::Before));
        let control = Arc::new(Control {
            company_aliases: self.aliases.clone(),
            // Private memoisation between the two runs, never in the app's cache.
            ..Control::reusing(Arc::new(Mutex::new(cache::Cache::default())))
        });
        let job = Arc::new(ModelScanJob {
            state: Arc::clone(&state),
            control: Arc::clone(&control),
            files: self.files.clone(),
        });
        let task = long_tasks.start(dbmaster::i18n::t("model_import.title"));
        std::thread::Builder::new()
            .name("model-source-preview".into())
            .spawn(move || {
                let _task = task;
                let emit = |status| {
                    if let Ok(mut state) = state.lock() {
                        *state = status;
                    }
                    ctx.request_repaint();
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.run(&control, || emit(ModelScanStatus::After))
                }));
                emit(
                    result
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or(ModelScanStatus::Incomplete),
                );
            })
            .context("starting model source preview")?;
        Ok(job)
    }

    fn run(self, control: &Control, after_started: impl FnOnce()) -> Result<ModelScanStatus> {
        let Self {
            native,
            files,
            before,
            after,
            fields,
            query,
            filter,
            order,
            omitted_sources,
            source_slots,
            ..
        } = self;
        let current = || files.iter().all(FileSeal::current);
        if !current() {
            return Ok(ModelScanStatus::Stale);
        }
        let scan = |native, side: Side| -> Result<_> {
            let input = (!side.targets.is_empty() || !side.delimited.is_empty())
                .then(|| loaded::FrozenInput::new(side.tables, side.targets, side.delimited))
                .transpose()?;
            let mut snapshot = run_scoped(
                native,
                &query,
                control,
                &fields,
                &side.mappings,
                input
                    .as_ref()
                    .map(|input| input as &dyn loaded::SearchInput),
                |_| {},
            )?;
            snapshot.deliver_native(None);
            if let Some(input) = &input {
                input.preview_context(&mut snapshot.hits, control);
            }
            let complete = snapshot.finished
                && snapshot.errors.is_empty()
                && snapshot.native_failed.is_empty()
                && snapshot.native_files_failed.is_empty()
                && input.as_ref().is_none_or(|input| !input.incomplete());
            let mut gaps = input.as_ref().map_or_else(Vec::new, loaded::FrozenInput::coverage_gaps)
                .into_iter().map(|(id, title, gap)| coverage_line(
                    source_slots.get(&SourceKey::Loaded(id)).copied(), &title, gap,
                )).collect::<Vec<_>>();
            gaps.extend(snapshot.native_files_failed.iter()
                .map(|path| coverage_line(source_slots.get(&SourceKey::Native(path.clone())).copied(), &file_label(path), Gap::Check)));
            gaps.extend(snapshot.native_failed.iter()
                .map(|(path, table)| coverage_line(source_slots.get(&SourceKey::Native(path.clone())).copied(),
                    &format!("{} / {}", file_label(path), display_value(table)), Gap::Check)));
            Ok((snapshot, complete, gaps))
        };
        let (before, before_complete, before_gaps) = scan(native.clone(), before)?;
        if control.stopped() {
            return Ok(ModelScanStatus::Incomplete);
        }
        if !current() {
            return Ok(ModelScanStatus::Stale);
        }
        if before_complete {
            control.publish_native(&before);
        }
        after_started();
        let (after, after_complete, after_gaps) = scan(native, after)?;
        if !current() {
            return Ok(ModelScanStatus::Stale);
        }
        if control.stopped() {
            return Ok(ModelScanStatus::Incomplete);
        }
        if !before_complete || !after_complete || !omitted_sources.is_empty() {
            let lines = coverage_lines(before_gaps, after_gaps, omitted_sources);
            return Ok(if lines.is_empty() {
                ModelScanStatus::Incomplete
            } else {
                ModelScanStatus::IncompleteSources(lines)
            });
        }
        let before = PreviewRows::from_hits(&before.hits, filter, order);
        let after = PreviewRows::from_hits(&after.hits, filter, order);
        Ok(ModelScanStatus::Ready(after.describe(
            Some(&before),
            true,
            |hit| {
                if let Some((_, row)) = hit.tab.zip(hit.scan_row) {
                    let de = dbmaster::i18n::current_language() == "de";
                    format!("{} · {} {}", hit.table, label(de, "Zeile", "row"), row + 1)
                } else if hit.path.as_os_str().is_empty() {
                    hit.table.clone()
                } else {
                    format!("{} · {}", file_label(&hit.path), hit.table)
                }
            },
        )))
    }
}

/// The same grouped, filtered and capped row cards as the normal lead view.
/// No row action or navigation bookmark leaves this read-only projection.
pub(super) struct PreviewRows<'a>(Vec<Vec<&'a Hit>>);

type EvidenceKey = (
    Option<u64>,
    PathBuf,
    String,
    String,
    Option<usize>,
    Option<i64>,
    String,
    Role,
    u32,
    u32,
    bool,
    u64,
);

fn evidence_key(hit: &Hit) -> EvidenceKey {
    let rowid = match &hit.origin {
        Some(origin::Anchor::Native { rowid, .. } | origin::Anchor::NestedNative { rowid, .. }) => {
            Some(*rowid)
        }
        _ => None,
    };
    (
        hit.tab,
        hit.path.clone(),
        hit.table.clone(),
        hit.column.clone(),
        hit.scan_row,
        rowid,
        hit.value.clone(),
        hit.role,
        hit.distance,
        hit.quality,
        hit.alias_match,
        hit.rule_mask,
    )
}

type ContextFields<'a> = BTreeSet<&'a (String, String)>;

fn card_context<'a>(hits: &[&'a Hit]) -> (ContextFields<'a>, ContextFields<'a>) {
    (
        hits.iter()
            .filter_map(|hit| hit.context.company.as_ref())
            .collect(),
        hits.iter()
            .filter_map(|hit| hit.context.city.as_ref())
            .collect(),
    )
}

impl<'a> PreviewRows<'a> {
    pub(super) fn from_hits(hits: &'a [Hit], filter: ResultFilter, order: presets::Order) -> Self {
        let view = groups::View::from_hits(hits);
        Self(
            view.ordered(hits, filter, None, order)
                .into_iter()
                .take(MAX_HITS)
                .map(|(_, proofs)| proofs)
                .collect(),
        )
    }

    pub(super) fn ordered_evidence(&self) -> Vec<Vec<EvidenceKey>> {
        // The first proof is displayed, so the preview seal retains proof order.
        self.0
            .iter()
            .map(|hits| hits.iter().map(|hit| evidence_key(hit)).collect())
            .collect()
    }

    pub(super) fn contextual_evidence(&self) -> Vec<(ContextFields<'_>, ContextFields<'_>)> {
        self.0.iter().map(|hits| card_context(hits)).collect()
    }

    fn card_keys(&self) -> Vec<Vec<EvidenceKey>> {
        let mut cards = self.ordered_evidence();
        for proofs in &mut cards {
            // A different first proof does not make this a different card.
            proofs.sort_unstable();
        }
        cards
    }

    fn evidence_counts(cards: &[Vec<EvidenceKey>]) -> BTreeMap<&EvidenceKey, usize> {
        // Preserve the multiplicity of visible evidence without inventing
        // a physical row identity where there is none.
        let mut counts = BTreeMap::new();
        for key in cards.iter().flatten() {
            *counts.entry(key).or_default() += 1;
        }
        counts
    }

    fn matched_cards(before: &[Vec<EvidenceKey>], after: &[Vec<EvidenceKey>]) -> Vec<(usize, usize)> {
        fn unique_positions(cards: &[Vec<EvidenceKey>]) -> BTreeMap<&[EvidenceKey], Option<usize>> {
            let mut positions = BTreeMap::new();
            for (index, key) in cards.iter().enumerate() {
                positions
                    .entry(key.as_slice())
                    .and_modify(|rank| *rank = None)
                    .or_insert(Some(index));
            }
            positions
        }
        let prior = unique_positions(before);
        let next = unique_positions(after);
        after
            .iter()
            .enumerate()
            .filter_map(|(index, key)| {
                let old = prior.get(key.as_slice()).copied().flatten()?;
                (next.get(key.as_slice()) == Some(&Some(index))).then_some((old, index))
            })
            .collect()
    }

    fn position_changes(matched: &[(usize, usize)]) -> Vec<(usize, usize)> {
        matched
            .iter()
            .copied()
            .filter(|(old, new)| old != new)
            .collect()
    }

    pub(super) fn describe(
        &self,
        before: Option<&Self>,
        all_sources: bool,
        source: impl Fn(&Hit) -> String,
    ) -> Vec<String> {
        let de = dbmaster::i18n::current_language() == "de";
        let title = if all_sources {
            label(
                de,
                "Ergebniszeilen in der Vorschau aller Quellen",
                "Result rows in preview across all sources",
            )
        } else {
            label(
                de,
                "Ergebniszeilen in der Vorschau",
                "Result rows in preview",
            )
        };
        let mut lines = vec![format!("{title}: {}", self.0.len())];
        if let Some(before) = before {
            let prior_cards = before.card_keys();
            let next_cards = self.card_keys();
            let prior = Self::evidence_counts(&prior_cards);
            let next = Self::evidence_counts(&next_cards);
            let added = next
                .iter()
                .map(|(key, n)| n.saturating_sub(*prior.get(key).unwrap_or(&0)))
                .sum::<usize>();
            let removed = prior
                .iter()
                .map(|(key, n)| n.saturating_sub(*next.get(key).unwrap_or(&0)))
                .sum::<usize>();
            let delta = label(de, "Geänderte sichtbare Belege", "Visible evidence change");
            lines.push(format!("{delta}: +{added} / -{removed}"));
            let matched = Self::matched_cards(&prior_cards, &next_cards);
            let moves = Self::position_changes(&matched);
            if !moves.is_empty() {
                let title = label(
                    de,
                    "Trefferkarten auf anderem Platz",
                    "Result cards in a different position",
                );
                lines.push(format!("{title}: {}", moves.len()));
                for (prior, next) in moves.into_iter().take(3) {
                    let hit = self.0[next][0];
                    let change = if de {
                        format!("Platz {} statt {}", next + 1, prior + 1)
                    } else {
                        format!("Position {} instead of {}", next + 1, prior + 1)
                    };
                    lines.push(format!("{change}: {} / {}", source(hit), hit.column));
                }
            }
            let prior_context = before.contextual_evidence();
            let next_context = self.contextual_evidence();
            let changed: Vec<_> = matched
                .into_iter()
                .filter_map(|(old, new)| {
                    let company = prior_context[old].0 != next_context[new].0;
                    let city = prior_context[old].1 != next_context[new].1;
                    (company || city).then_some((new, company, city))
                })
                .collect();
            if !changed.is_empty() {
                let title = label(
                    de,
                    "Trefferkarten mit anderem Kontext",
                    "Result cards with changed context",
                );
                lines.push(format!("{title}: {}", changed.len()));
                for (index, company, city) in changed.into_iter().take(3) {
                    let fields = match (company, city) {
                        (true, true) => label(de, "Firma und Ort", "Company and city"),
                        (true, false) => label(de, "Firma", "Company"),
                        (false, true) => label(de, "Ort", "City"),
                        (false, false) => unreachable!(),
                    };
                    let hit = self.0[index][0];
                    let position = label(de, "Platz", "Position");
                    lines.push(format!(
                        "{position} {}: {fields} / {} / {}",
                        index + 1,
                        source(hit),
                        hit.column
                    ));
                }
            }
        }
        for hit in self.0.iter().take(3).map(|row| row[0]) {
            let exact = if hit.distance == 0 {
                label(de, "exakt", "exact")
            } else {
                label(de, "ähnlich", "similar")
            };
            lines.push(format!("{} · {} · {exact}", source(hit), hit.column));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmaster::data::{CellValue, ColumnInfo, DataTable};

    fn db(path: &Path, statements: &str) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(statements).unwrap();
    }

    #[test]
    fn model_preview_keeps_two_same_named_source_slots_separate() {
        let first = coverage_line(Some(1), "leads.csv", Gap::Rows);
        let second = coverage_line(Some(2), "leads.csv", Gap::Rows);
        let lines = coverage_lines(vec![first.clone(), first, second], vec![], vec![]);
        assert_eq!(lines.len(), 2);
        for slot in [1, 2] {
            assert!(lines.iter().any(|line| line.contains(&format!(" {slot} - leads.csv"))));
        }
    }

    fn empty_side() -> Side {
        Side {
            mappings: Default::default(),
            targets: vec![],
            delimited: vec![],
            tables: BTreeMap::new(),
        }
    }

    fn scan(paths: Vec<PathBuf>, query: String) -> ModelScan {
        let files = paths
            .iter()
            .map(|p| FileSeal::capture(p.clone(), p.canonicalize().unwrap()).unwrap())
            .collect();
        ModelScan {
            native: paths.into(),
            files,
            before: empty_side(),
            after: empty_side(),
            fields: FieldScope::default(),
            query,
            aliases: None,
            filter: ResultFilter::All,
            order: presets::Order::Rank,
            omitted_sources: vec![],
            source_slots: BTreeMap::new(),
        }
    }

    #[test]
    fn model_scan_ranks_two_files_and_formula_outputs_together() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("first.duckdb");
        let b = d.path().join("second.duckdb");
        db(&a, "CREATE TABLE a AS SELECT 'Martha' AS id");
        db(&b, "CREATE TABLE b AS SELECT 'Marhta' AS business");

        let tab = TabState::new(Default::default());
        let mut tab = tab;
        tab.table = DataTable {
            columns: vec![ColumnInfo {
                name: "raw".into(),
                data_type: "Utf8".into(),
            }],
            rows: vec![vec![CellValue::String("ignored".into())]],
            ..DataTable::empty()
        };
        let projected = Arc::new(DataTable {
            columns: vec![ColumnInfo {
                name: "derived_company".into(),
                data_type: "Utf8".into(),
            }],
            rows: vec![vec![CellValue::String("Martha".into())]],
            ..DataTable::empty()
        });

        let mut plan = scan(vec![b.clone(), a], "Martha".into());
        plan.before
            .targets
            .push(loaded::Target::from_tab(&tab, &plan.before.mappings));
        plan.before
            .tables
            .insert(tab.id.0, Arc::new(tab.table.clone()));
        plan.after.mappings.import_native(
            mapping::TableKey::native(&b.canonicalize().unwrap(), "main", "b"),
            BTreeMap::from([("business".into(), mapping::Rule::Company)]),
            BTreeMap::new(),
        );
        plan.after.mappings.import_tab(
            tab.id.0,
            BTreeMap::from([("derived_company".into(), mapping::Rule::Company)]),
            BTreeMap::new(),
        );
        plan.after.targets.push(loaded::Target::from_model_tab(
            &tab,
            &projected,
            &plan.after.mappings,
        ));
        plan.after.tables.insert(tab.id.0, projected);
        let ModelScanStatus::Ready(lines) = plan.run(&Control::default(), || {}).unwrap() else {
            panic!("expected full preview");
        };
        assert!(lines[0].ends_with(": 3"), "{lines:?}");
        assert!(lines[1].ends_with(": +2 / -0"), "{lines:?}");
        assert!(lines[2].starts_with("first.duckdb") && lines[2].contains(" · id · "));
        assert!(lines[3].contains(" · derived_company · "));
        assert!(lines[4].starts_with("second.duckdb") && lines[4].contains(" · business · "));
    }

    #[test]
    fn model_scan_shows_changed_company_and_city_without_disclosing_values() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("prospects.duckdb");
        db(&path, "CREATE TABLE prospects AS SELECT 'Martha' AS full_name,
            'PRIVATE_PAST_COMPANY' AS company_name, 'PRIVATE_CURRENT_COMPANY' AS employer,
            'PRIVATE_PAST_CITY' AS city, 'PRIVATE_CURRENT_CITY' AS work_city");
        let before = std::fs::read(&path).unwrap();
        let mut plan = scan(vec![path.clone()], "Marhta".into());
        plan.fields.target = Some(details::Facet::Person);
        plan.after.mappings.import_native(
            mapping::TableKey::native(&path.canonicalize().unwrap(), "main", "prospects"),
            BTreeMap::from([
                ("company_name".into(), mapping::Rule::Ignore),
                ("city".into(), mapping::Rule::Ignore),
                ("employer".into(), mapping::Rule::Company),
                ("work_city".into(), mapping::Rule::City),
            ]),
            BTreeMap::new(),
        );
        let ModelScanStatus::Ready(lines) = plan.run(&Control::default(), || {}).unwrap() else {
            panic!("complete comparison required");
        };
        let de = dbmaster::i18n::current_language() == "de";
        assert!(lines[0].ends_with(": 1"), "{lines:?}");
        assert!(lines[1].ends_with(": +0 / -0"), "{lines:?}");
        assert_eq!(lines[2], format!("{}: 1", label(de, "Trefferkarten mit anderem Kontext", "Result cards with changed context")));
        assert!(lines[3].contains(label(de, "Firma und Ort", "Company and city")));
        assert!(lines[3].contains("prospects.duckdb") && lines[3].ends_with("/ full_name"));
        assert!(!lines.iter().any(|line| line.contains("PRIVATE_")));
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[test]
    fn model_scan_rejects_replaced_source_and_cancelled_comparison() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("prospects.duckdb");
        db(
            &path,
            "CREATE TABLE prospects AS SELECT 'Martha' AS company_name",
        );
        let plan = scan(vec![path.clone()], "Marhta".into());
        let out = plan
            .run(&Control::default(), || {
                let replacement = path.with_extension("replacement");
                db(
                    &replacement,
                    "CREATE TABLE prospects AS SELECT 'Another' AS company_name",
                );
                std::fs::rename(replacement, &path).unwrap();
            })
            .unwrap();
        assert!(matches!(out, ModelScanStatus::Stale));
        let control = Control::default();
        let out = scan(vec![path], "Marhta".into())
            .run(&control, || control.stop())
            .unwrap();
        assert!(matches!(out, ModelScanStatus::Incomplete));
    }

    #[test]
    fn native_model_preview_uses_review_groups_and_the_selected_sort() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("first.duckdb");
        let z = d.path().join("second.duckdb");
        db(
            &a,
            "CREATE TABLE a AS SELECT 'Martha' AS full_name, 'Zulu' AS company_name
            UNION ALL SELECT 'Other', 'Marhta'",
        );
        db(
            &z,
            "CREATE TABLE z AS SELECT 'Martha' AS full_name, 'Alpha' AS company_name",
        );

        let run = |order| {
            let mut plan = scan(vec![a.clone(), z.clone()], "Martha".into());
            plan.filter = ResultFilter::Review;
            plan.order = order;
            let ModelScanStatus::Ready(lines) = plan.run(&Control::default(), || {}).unwrap()
            else {
                panic!("native review preview incomplete")
            };
            assert!(lines[0].ends_with(": 2"), "{lines:?}");
            assert!(lines[1].ends_with(": +0 / -0"), "{lines:?}");
            assert_eq!(lines.len(), 4);
            lines
        };
        let source = run(presets::Order::Source);
        assert!(source[2].starts_with("first.duckdb"));
        assert!(source[3].starts_with("second.duckdb"));
        let company = run(presets::Order::Company);
        assert!(company[2].starts_with("second.duckdb"), "{company:?}");
        assert!(company[3].starts_with("first.duckdb"));
    }

    #[test]
    #[ignore = "opt-in real DuckDB model preview benchmark, counts and timings only"]
    fn benchmark_real_native_model_preview() {
        let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
        let conn = open(&path).unwrap();
        let pattern: String = conn.query_row(
            "SELECT company_name FROM leads WHERE regexp_full_match(company_name, '[A-Za-z]{6,12}') LIMIT 1",
            [], |r| r.get(0),
        ).unwrap();
        let mut letters: Vec<_> = pattern.chars().collect();
        let i = (0..letters.len() - 1)
            .find(|&i| letters[i] != letters[i + 1])
            .unwrap();
        letters.swap(i, i + 1);
        drop(conn);
        let plan = scan(vec![path], letters.into_iter().collect());
        let control = Control::reusing(Arc::new(Mutex::new(cache::Cache::default())));
        let start = Instant::now();
        let mut baseline_ms = 0;
        let result = plan
            .run(&control, || baseline_ms = start.elapsed().as_millis())
            .unwrap();
        let ModelScanStatus::Ready(lines) = result else {
            panic!("real model preview incomplete");
        };
        assert!(lines[1].ends_with(": +0 / -0"));
        let hits: usize = lines[0].rsplit_once(": ").unwrap().1.parse().unwrap();
        assert!(hits > 0);
        println!(
            "native_model_preview baseline_ms={baseline_ms} total_ms={} hits={hits}",
            start.elapsed().as_millis()
        );
    }
}

#[cfg(test)]
#[path = "import_preview_order_tests.rs"]
mod order_tests;
