use super::super::model_package as package;
use super::*;
use dbmaster::data::{CellValue, ColumnInfo, DataTable};

fn workbook() -> OctaApp {
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let mode = app.settings.default_search_mode;
    app.tabs = (0..3)
        .map(|i| {
            let mut tab = TabState::new(mode);
            tab.custom_tab_label = Some("Same title".into());
            tab.table = DataTable {
                columns: vec![
                    ColumnInfo {
                        name: "key".into(),
                        data_type: "Int64".into(),
                    },
                    ColumnInfo {
                        name: "rating".into(),
                        data_type: "Int64".into(),
                    },
                    ColumnInfo {
                        name: "email".into(),
                        data_type: "Utf8".into(),
                    },
                ],
                rows: (0..3)
                    .map(|r| {
                        vec![
                            CellValue::Int(r),
                            CellValue::Int(i + r + 3),
                            CellValue::String(format!("example{r}@example.test")),
                        ]
                    })
                    .collect(),
                ..DataTable::empty()
            };
            tab
        })
        .collect();
    app
}

fn input(name: &str) -> Input {
    Input::Column {
        column: Column::typed(name, "Int64").unwrap(),
    }
}

fn model(app: &OctaApp) -> (Document, ImportBindings) {
    let mut doc = Document::default();
    doc.sources = vec![SourceKind::Table; 3];
    doc.parameters = vec![ParameterKind::Integer];
    doc.formulas = vec![
        package::Formula {
            id: 1,
            destination: 1,
            destination_key: input("external_id"),
            reference: 2,
            reference_key: input("external_id"),
            calculation: package::Calculation::Lookup {
                value: Input::Output {
                    formula: 2,
                    output: package::OutputSlot::Status,
                },
                leave_ambiguous_blank: false,
            },
            value_output: Column::typed("decision", "Utf8").unwrap(),
            status_output: Column::typed("decision_status", "Utf8").unwrap(),
            abort_missing: false,
        },
        package::Formula {
            id: 2,
            destination: 2,
            destination_key: input("external_id"),
            reference: 3,
            reference_key: input("external_id"),
            calculation: package::Calculation::Count {
                filter: Some(package::Filter {
                    column: input("external_rating"),
                    criterion: package::Criterion::Parameter { parameter: 1 },
                }),
            },
            value_output: Column::typed("count", "Int64").unwrap(),
            status_output: Column::typed("count_status", "Utf8").unwrap(),
            abort_missing: false,
        },
    ];
    let mut binds = ImportBindings::default();
    for role in 1..=3 {
        binds
            .sources
            .insert(role, app.tabs[usize::from(role) - 1].id.0);
        binds
            .columns
            .insert((role, "external_id".into()), "key".into());
    }
    binds
        .columns
        .insert((3, "external_rating".into()), "rating".into());
    binds.parameters.insert(1, "5".into());
    (doc, binds)
}

fn search_model(app: &OctaApp) -> (Document, ImportBindings) {
    let mut doc = Document::default();
    doc.sources = vec![SourceKind::Table];
    doc.parameters = vec![ParameterKind::IdentityOrName];
    doc.search = Some(package::Search {
        sources: vec![1],
        lookup: Some(1),
        target: None,
        details: vec![],
        rule: None,
        schema: None,
        table: None,
        column: None,
        results: package::Results::Exact,
        order: package::Order::Source,
        mappings: vec![],
        id_namespace_count: 0,
    });
    let mut binds = ImportBindings::default();
    binds.sources.insert(1, app.tabs[0].id.0);
    binds.parameters.insert(1, "example0@example.test".into());
    (doc, binds)
}

fn read(app: &OctaApp, tab: usize, row: usize, name: &str) -> Option<CellValue> {
    let table = &app.tabs[tab].table;
    let index = table.columns.iter().position(|c| c.name == name)?;
    table.get(row, index).cloned()
}

#[test]
fn model_import_formula_preview_matches_dependency_order_without_touching_data() {
    let mut app = workbook();
    let (doc, bindings) = model(&app);
    let before = review(&app, &doc, &bindings);
    assert!(
        before.report.conflicts.is_empty(),
        "{:?}",
        before.report.conflicts
    );
    assert_eq!(before.report.formulas.len(), 2);
    assert!(before.report.formulas[0].contains("count"));
    assert!(before.report.formulas[1].contains("decision"));
    assert_eq!(read(&app, 0, 0, "decision"), None);
    assert_eq!(read(&app, 1, 0, "count"), None);
    assert_eq!(app.tabs[0].table.undo_stack.len(), 0);
    apply(&mut app, &doc, &bindings, &before).unwrap();
    assert_eq!(read(&app, 1, 0, "count"), Some(CellValue::Int(1)));
    assert_eq!(
        read(&app, 1, 1, "count_status"),
        Some(CellValue::String("filtered_out".into()))
    );
    assert_eq!(
        read(&app, 0, 0, "decision"),
        Some(CellValue::String("value".into()))
    );
    assert_eq!(
        read(&app, 0, 1, "decision"),
        Some(CellValue::String("filtered_out".into()))
    );
    assert_eq!(read(&app, 0, 1, "key"), Some(CellValue::Int(1)));
    assert_eq!(app.tabs[2].table.undo_stack.len(), 0);
    let mut b = package::Builder::default();
    assert_eq!(app.portable_related_model(&mut b).unwrap().len(), 2);
}

#[test]
fn model_import_typed_formula_preview_and_apply_preserve_native_values() {
    use CellValue::{Bool, Date, DateTime, Int, Null, String as Text};
    let mut app = workbook();
    for (tab, end) in [(0, 6), (1, 5)] {
        for key in 3..end {
            app.tabs[tab]
                .table
                .rows
                .push(vec![Int(key), Int(3), Text("".into())]);
        }
    }
    let (mut doc, mut bindings) = model(&app);
    doc.parameters.clear();
    bindings.parameters.clear();
    doc.formulas.clear();
    let values = [
        (
            0,
            "founded",
            "Date32",
            Date("2026-04-04".into()),
            "2026-04-04 (Date)",
        ),
        (
            0,
            "seen",
            "Timestamp(Microsecond, None)",
            DateTime("2026-04-04T08:03:00.123456".into()),
            "2026-04-04T08:03:00.123456 (Timestamp)",
        ),
        (0, "verified", "Boolean", Bool(false), "false (Boolean)"),
        (
            4,
            "balance",
            "Decimal128(10, 2)",
            Text("0.00".into()),
            "5: 0.00 (Number stored as text)",
        ),
    ];
    for (i, (example_row, name, ty, value, _)) in values.iter().enumerate() {
        let out = format!("{name}_lookup");
        app.tabs[1].table.columns.push(ColumnInfo {
            name: (*name).into(),
            data_type: (*ty).into(),
        });
        for (row, cells) in app.tabs[1].table.rows.iter_mut().enumerate() {
            cells.push(if row == *example_row {
                value.clone()
            } else if *name == "balance" && row != 1 {
                Text("1.25".into())
            } else {
                Null
            });
        }
        bindings.columns.insert((2, (*name).into()), (*name).into());
        doc.formulas.push(package::Formula {
            id: u16::try_from(i + 1).unwrap(),
            destination: 1,
            destination_key: input("external_id"),
            reference: 2,
            reference_key: input("external_id"),
            calculation: package::Calculation::Lookup {
                value: Input::Column {
                    column: Column::typed(name, ty).unwrap(),
                },
                leave_ambiguous_blank: false,
            },
            value_output: Column::typed(&out, ty).unwrap(),
            status_output: Column::typed(&format!("{out}_status"), "Utf8").unwrap(),
            abort_missing: false,
        });
    }
    let before = review(&app, &doc, &bindings);
    assert!(
        before.report.conflicts.is_empty(),
        "{:?}",
        before.report.conflicts
    );
    assert_eq!(before.report.formulas.len(), values.len());
    assert_eq!(app.tabs[0].table.col_count(), 3);
    let reference = app.tabs[1].table.rows.clone();
    for (_, name, ty, _, label) in &values {
        let heading = format!("{name}_lookup ({ty})");
        let preview = before
            .report
            .formulas
            .iter()
            .find(|line| line.contains(&heading))
            .unwrap();
        assert!(preview.contains(label), "{preview}");
        assert!(preview.contains("NULL [null_value]"), "{preview}");
        assert!(
            preview.contains("No reference value [missing]"),
            "{preview}"
        );
    }
    apply(&mut app, &doc, &bindings, &before).unwrap();
    for (example_row, name, ty, value, _) in values {
        let out = format!("{name}_lookup");
        let column = app.tabs[0]
            .table
            .columns
            .iter()
            .find(|c| c.name == out)
            .unwrap();
        assert_eq!(column.data_type, ty);
        assert_eq!(read(&app, 0, example_row, &out), Some(value));
        assert_eq!(read(&app, 0, 1, &out), Some(Null));
    }
    assert_eq!(app.tabs[1].table.rows, reference);
}

#[test]
fn model_formula_reexports_verified_renamed_input_and_requires_fresh_import_binding() {
    let mut app = workbook();
    let (mut doc, mut bindings) = model(&app);
    doc.sources.truncate(2);
    doc.parameters.clear();
    bindings.parameters.clear();
    bindings.sources.remove(&3);
    bindings.columns.retain(|(source, _), _| *source != 3);
    doc.formulas.truncate(1);
    doc.formulas[0].calculation = package::Calculation::Lookup {
        value: input("external_rating"),
        leave_ambiguous_blank: false,
    };
    doc.formulas[0].value_output = Column::typed("decision", "Int64").unwrap();
    bindings
        .columns
        .insert((2, "external_rating".into()), "rating".into());
    let first = review(&app, &doc, &bindings);
    apply(&mut app, &doc, &bindings, &first).unwrap();
    app.tabs[1].table.rename_column(1, "reviewed_rating".into());
    app.tabs[1].table.move_column(1, 0);
    app.tabs[1]
        .table
        .insert_column(3, "rating".into(), "Int64".into());
    app.tabs[1].table.set(0, 3, CellValue::Int(999));

    let mut builder = package::Builder::default();
    let formulas = app.portable_related_model(&mut builder).unwrap();
    let package::Calculation::Lookup {
        value: Input::Column { column },
        ..
    } = &formulas[0].calculation
    else {
        panic!("portable lookup input");
    };
    assert_eq!(column.name, "reviewed_rating");
    assert_eq!(column.data_type.as_deref(), Some("Int64"));

    let mut fresh = workbook();
    fresh.tabs[1].table.rename_column(1, "local_rating".into());
    let mut exported = Document::default();
    exported.sources = vec![SourceKind::Table; 2];
    exported.formulas = formulas;
    let mut maps = ImportBindings::default();
    for role in 1..=2 {
        maps.sources
            .insert(role, fresh.tabs[usize::from(role) - 1].id.0);
        maps.columns.insert((role, "key".into()), "key".into());
    }
    maps.columns
        .insert((2, "reviewed_rating".into()), "local_rating".into());
    let preview = review(&fresh, &exported, &maps);
    assert!(
        preview.report.conflicts.is_empty(),
        "{:?}",
        preview.report.conflicts
    );
    fresh.tabs[1]
        .table
        .rename_column(1, "renamed_after_preview".into());
    assert!(apply(&mut fresh, &exported, &maps, &preview).is_err());
    assert_eq!(read(&fresh, 0, 0, "decision"), None);
    maps.columns.insert(
        (2, "reviewed_rating".into()),
        "renamed_after_preview".into(),
    );
    let preview = review(&fresh, &exported, &maps);
    apply(&mut fresh, &exported, &maps, &preview).unwrap();
    assert_eq!(read(&fresh, 0, 0, "decision"), Some(CellValue::Int(4)));
}

#[test]
fn model_import_rejects_stale_preview_and_existing_output_for_the_whole_model() {
    let mut app = workbook();
    let (mut doc, mut bindings) = model(&app);
    let (search, lead) = search_model(&app);
    doc.search = search.search.map(|mut search| {
        search.lookup = Some(2);
        search
    });
    doc.parameters.push(ParameterKind::IdentityOrName);
    bindings.parameters.insert(2, lead.parameters[&1].clone());
    let saved = review(&app, &doc, &bindings);
    assert!(
        saved.report.conflicts.is_empty(),
        "{:?}",
        saved.report.conflicts
    );
    // Change the effective input without a new Undo action: the calculated
    // digest, not only the main-grid history seal, must reject this plan.
    app.tabs[2].table.rows[0][1] = CellValue::Int(100);
    assert!(apply(&mut app, &doc, &bindings, &saved).is_err());
    assert_eq!(read(&app, 0, 0, "decision"), None);
    assert!(app.multi_search.query.is_empty());
    app.tabs[0]
        .table
        .insert_column(3, "decision".into(), "Utf8".into());
    app.tabs[0]
        .table
        .set(0, 3, CellValue::String("keep".into()));
    let conflicting = review(&app, &doc, &bindings);
    assert!(!conflicting.report.conflicts.is_empty());
    assert!(apply(&mut app, &doc, &bindings, &conflicting).is_err());
    assert_eq!(
        read(&app, 0, 0, "decision"),
        Some(CellValue::String("keep".into()))
    );
    assert_eq!(read(&app, 1, 0, "count"), None);
    assert!(app.multi_search.query.is_empty());
}

#[test]
fn model_import_reports_bad_mappings_parameters_and_readonly_destinations() {
    let mut app = workbook();
    let (doc, bindings) = model(&app);
    let mut unbound = bindings.clone();
    unbound.sources.insert(2, bindings.sources[&1]);
    unbound
        .columns
        .insert((3, "external_rating".into()), "email".into());
    unbound.parameters.insert(1, "not an integer".into());
    let p = preflight(&app, &doc, &unbound);
    for key in [
        "model_import.bad_source",
        "model_import.bad_column",
        "model_import.bad_parameter",
    ] {
        assert!(p.iter().any(|entry| entry.contains(&t(key))), "{p:?}");
    }
    app.readonly_mode = true;
    let p = review(&app, &doc, &bindings);
    assert!(!p.report.conflicts.is_empty());
    assert!(apply(&mut app, &doc, &bindings, &p).is_err());
    assert!(app.tabs.iter().all(|tab| tab.related_recipes.is_empty()));
}

#[test]
fn model_import_rejects_invalid_and_oversized_documents() {
    let app = workbook();
    let (doc, _) = model(&app);
    let data = serde_json::to_vec(&doc).unwrap();
    assert_eq!(Document::decode(&data).unwrap(), doc);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("model.json");
    std::fs::write(&path, data).unwrap();
    assert_eq!(load(&path).unwrap(), doc);
    let mut value = serde_json::to_value(doc).unwrap();
    value["path"] = serde_json::json!("/must-not-be-read");
    assert!(Document::decode(&serde_json::to_vec(&value).unwrap()).is_err());
    value.as_object_mut().unwrap().remove("path");
    value["version"] = serde_json::json!(99);
    assert!(Document::decode(&serde_json::to_vec(&value).unwrap()).is_err());
    std::fs::write(&path, vec![b' '; 512 * 1024 + 1]).unwrap();
    assert!(load(&path).is_err());
}

#[test]
fn model_import_search_preview_and_apply_do_not_start_search_or_modify_tables() {
    let mut app = workbook();
    let (doc, bindings) = search_model(&app);
    let p = review(&app, &doc, &bindings);
    assert!(p.report.conflicts.is_empty(), "{:?}", p.report.conflicts);
    assert!(!p.report.search.is_empty());
    assert!(
        p.report
            .search
            .iter()
            .any(|line| line == "Result rows in preview: 1"
                || line == "Ergebniszeilen in der Vorschau: 1"),
        "{:?}",
        p.report.search
    );
    assert!(app.multi_search.query.is_empty());
    apply(&mut app, &doc, &bindings, &p).unwrap();
    assert_eq!(app.multi_search.query, "example0@example.test");
    assert!(app.tabs.iter().all(|tab| tab.table.undo_stack.is_empty()));
}

#[test]
fn model_import_keyboard_previews_and_accepts_explicitly() {
    use eframe::egui;
    use egui::accesskit::{Action, ActionRequest, TreeId};

    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 920.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_model_import(ui.ctx()),
        );
        out.textures_delta.clear();
        out
    }

    fn activate(app: &mut OctaApp, ctx: &egui::Context, label: &str) {
        let tree = frame(app, ctx, vec![])
            .platform_output
            .accesskit_update
            .unwrap();
        let wanted = t(label);
        let id = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(wanted.as_str()) && n.supports_action(Action::Focus))
            .expect("focusable confirmation control")
            .0;
        let out = frame(
            app,
            ctx,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: TreeId::ROOT,
                target_node: id,
                data: None,
            })],
        );
        assert_eq!(out.platform_output.accesskit_update.unwrap().focus, id);
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
    }

    let mut app = workbook();
    let (doc, bindings) = model(&app);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    ui::prime_keyboard_test(&ctx, doc, bindings);
    frame(&mut app, &ctx, vec![]);
    activate(&mut app, &ctx, "model_import.preview");
    assert_eq!(read(&app, 0, 0, "decision"), None);
    activate(&mut app, &ctx, "model_import.apply");
    assert_eq!(
        read(&app, 0, 0, "decision"),
        Some(CellValue::String("value".into()))
    );
}

#[test]
fn model_import_accepts_boolean_parameters_in_formula_filters() {
    let mut app = workbook();
    let (mut doc, mut bindings) = model(&app);
    doc.parameters[0] = ParameterKind::Boolean;
    bindings.parameters.insert(1, "true".into());
    app.tabs[2].table.columns[1].data_type = "Boolean".into();
    for (row, cells) in app.tabs[2].table.rows.iter_mut().enumerate() {
        cells[1] = CellValue::Bool(row == 0);
    }
    let package::Calculation::Count {
        filter: Some(filter),
    } = &mut doc.formulas[1].calculation
    else {
        panic!("count filter fixture")
    };
    filter.column = Input::Column {
        column: Column::typed("external_rating", "Boolean").unwrap(),
    };
    let p = review(&app, &doc, &bindings);
    assert!(p.report.conflicts.is_empty(), "{:?}", p.report.conflicts);
    apply(&mut app, &doc, &bindings, &p).unwrap();
    assert_eq!(read(&app, 1, 0, "count"), Some(CellValue::Int(1)));
    assert_eq!(read(&app, 1, 1, "count"), Some(CellValue::Int(0)));
}

#[test]
fn model_import_preview_matches_only_the_selected_search_category() {
    let mut app = workbook();
    let (mut doc, mut bindings) = search_model(&app);
    let id = app.tabs[0].id.0;
    let table = &mut app.tabs[0].table;
    table.columns = ["company", "person"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    table.rows = [("Acme", "Other"), ("Other", "Acme")]
        .map(|(company, person)| {
            vec![
                CellValue::String(company.into()),
                CellValue::String(person.into()),
            ]
        })
        .to_vec();
    bindings.parameters.insert(1, "Acme".into());
    let search = doc.search.as_mut().unwrap();
    search.target = Some(package::Facet::Company);
    search.results = package::Results::All;
    let plan = review(&app, &doc, &bindings);
    assert!(
        plan.report.conflicts.is_empty(),
        "{:?}",
        plan.report.conflicts
    );
    assert!(
        plan.report
            .search
            .iter()
            .any(|line| line.contains(" · company · "))
    );
    assert!(
        !plan
            .report
            .search
            .iter()
            .any(|line| line.contains(" · person · "))
    );
    assert!(
        plan.report
            .search
            .iter()
            .any(|line| line.starts_with("Search target:") || line.starts_with("Suchziel:"))
    );
    apply(&mut app, &doc, &bindings, &plan).unwrap();
    assert_eq!(app.tabs[0].id.0, id);
    let active = app
        .portable_lead_model(&mut package::Builder::default())
        .unwrap();
    assert_eq!(active.target, Some(package::Facet::Company));
}

#[test]
fn named_model_applies_two_same_type_parameters_by_exact_slot_after_preview() {
    let mut app = workbook();
    let (mut doc, mut bindings) = model(&app);
    let mut second = doc.formulas[1].clone();
    second.id = 3;
    second.value_output = Column::typed("other_count", "Int64").unwrap();
    second.status_output = Column::typed("other_status", "Utf8").unwrap();
    let package::Calculation::Count {
        filter: Some(filter),
    } = &mut second.calculation
    else {
        panic!("count fixture")
    };
    filter.criterion = package::Criterion::Parameter { parameter: 2 };
    doc.formulas.push(second);
    doc.parameters.push(ParameterKind::Integer);
    let mut raw = serde_json::to_value(doc).unwrap();
    raw["version"] = serde_json::json!(2);
    raw["parameter_names"] = serde_json::json!(["z_preferred", "a_secondary"]);
    let doc = Document::decode(&serde_json::to_vec(&raw).unwrap()).unwrap();
    let fields = doc.parameter_fields();
    assert!(
        fields[0].caption().contains("z_preferred") && fields[1].caption().contains("a_secondary")
    );
    let conflicts = preflight(&app, &doc, &bindings);
    assert!(
        conflicts
            .iter()
            .any(|message| message.contains("a_secondary")
                && message.contains(&t("model_import.bad_parameter")))
    );
    bindings.parameters.insert(2, "7".into());
    let checked = review(&app, &doc, &bindings);
    assert!(
        checked.report.conflicts.is_empty(),
        "{:?}",
        checked.report.conflicts
    );
    assert_eq!(read(&app, 1, 0, "count"), None);
    let mut changed = bindings.clone();
    changed.parameters.insert(2, "6".into());
    assert!(
        apply(&mut app, &doc, &changed, &checked).is_err(),
        "edited values require a fresh preview"
    );
    assert_eq!(read(&app, 1, 0, "other_count"), None);
    apply(&mut app, &doc, &bindings, &checked).unwrap();
    let ints = |column: &str| {
        (0..3)
            .map(|row| read(&app, 1, row, column))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ints("count"),
        [
            Some(CellValue::Int(1)),
            Some(CellValue::Int(0)),
            Some(CellValue::Int(0))
        ]
    );
    assert_eq!(
        ints("other_count"),
        [
            Some(CellValue::Int(0)),
            Some(CellValue::Int(0)),
            Some(CellValue::Int(1))
        ]
    );
}

#[test]
fn model_import_compares_same_lookup_with_staged_formula_without_editing_tabs() {
    let mut app = workbook();
    let (mut doc, mut bindings) = model(&app);
    let (search_doc, _) = search_model(&app);
    doc.parameters.push(ParameterKind::IdentityOrName);
    bindings
        .parameters
        .insert(2, "example0@example.test".into());
    bindings.columns.insert((2, "email".into()), "email".into());
    doc.formulas[0].calculation = package::Calculation::Lookup {
        value: Input::Column {
            column: Column::typed("email", "Utf8").unwrap(),
        },
        leave_ambiguous_blank: false,
    };
    let mut search = search_doc.search.unwrap();
    search.lookup = Some(2);
    search.mappings = vec![package::Mapping {
        source: 1,
        native_table: None,
        columns: vec![package::LeadColumn {
            column: doc.formulas[0].value_output.clone(),
            field: Some(package::LeadField::Email),
            id_namespace: None,
        }],
    }];
    doc.search = Some(search);
    app.multi_search.query = "unrelated search".into();

    let preview = review(&app, &doc, &bindings);
    assert!(
        preview.report.conflicts.is_empty(),
        "{:?}",
        preview.report.conflicts
    );
    assert!(
        preview
            .report
            .search
            .iter()
            .any(|line| line.ends_with(": +1 / -0")),
        "{:?}",
        preview.report.search
    );
    assert!(
        preview
            .report
            .search
            .iter()
            .any(|line| line.contains(" · decision · "))
    );
    assert!(read(&app, 0, 0, "decision").is_none());
    assert_eq!(app.multi_search.query, "unrelated search");

    app.multi_search.query = "a different unrelated search".into();
    assert_eq!(preview.report, review(&app, &doc, &bindings).report);
    apply(&mut app, &doc, &bindings, &preview).unwrap();
    assert_eq!(
        read(&app, 0, 0, "decision"),
        Some(CellValue::String("example0@example.test".into()))
    );
    assert_eq!(app.multi_search.query, "example0@example.test");
}

#[test]
fn model_import_withholds_delta_for_partially_loaded_tabs() {
    let mut app = workbook();
    let (doc, bindings) = search_model(&app);
    app.tabs[0].table.total_rows = Some(50);
    app.tabs[0].custom_tab_label = Some("Partial prospects".into());
    let preview = review(&app, &doc, &bindings);
    assert!(preview.report.conflicts.is_empty());
    assert!(
        preview.report.search.iter().any(|line| {
            line.starts_with("No comparison:") || line.starts_with("Kein Vergleich:")
        })
    );
    assert!(
        !preview
            .report
            .search
            .iter()
            .any(|line| line.contains(" / -"))
    );
    for phase in ["Current mapping", "Planned mapping"] {
        let alternative = if phase == "Current mapping" {"Bisherige Zuordnung"} else {"Geplante Zuordnung"};
        assert!(preview.report.search.iter().any(|line|
            (line.starts_with(phase) || line.starts_with(alternative))
            && line.contains("Partial prospects")));
    }
}

#[test]
fn model_import_names_the_malformed_file_only_for_the_mapping_that_needs_it() {
    let dir = tempfile::tempdir().unwrap();
    let broken = dir.path().join("broken.csv");
    let clean = dir.path().join("clean.tsv");
    let prefix = concat!("contact_key,note", "\n", "skip,example", "\n");
    std::fs::write(&broken, format!("{prefix}before,ignored\n")).unwrap();
    std::fs::write(&clean, "contact_key\tnote\nskip\texample\n00077\tother\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let mut ids = Vec::new();
    for path in [&broken, &clean] {
        app.load_file(path.clone());
        let tab = &mut app.tabs[app.active_tab];
        tab.table.total_rows = Some(2);
        tab.table.rows.truncate(1);
        tab.bg_can_load_more = true;
        ids.push(tab.id.0);
    }
    // Bind the unchanged first page to a file whose first unread record is
    // malformed. The generic file-opening UI need not repair that record.
    let malformed = format!("{prefix}00077,PRIVATE_UNREAD,unexpected\n");
    std::fs::write(&broken, &malformed).unwrap();
    let tab = app.tabs.iter_mut().find(|t| t.id.0 == ids[0]).unwrap();
    tab.file_stamp = crate::app::file_io::file_stamp(&broken);
    tab.lead_file_binding = crate::app::file_io::lead_file_binding(&broken);
    let (mut doc, mut bindings) = search_model(&app);
    doc.sources = vec![SourceKind::Table, SourceKind::Table];
    doc.search.as_mut().unwrap().sources = vec![1, 2];
    bindings.sources = [(1, ids[0]), (2, ids[1])].into();
    bindings.parameters.insert(1, "00077".into());
    for slot in [1, 2] {
        bind_model_id(&mut doc, &mut bindings, slot, "contact_key");
    }
    let (preview, scan) = review_with_scan(&app, &doc, &bindings, true);
    assert!(
        preview.report.conflicts.is_empty(),
        "{:?}",
        preview.report.conflicts
    );
    let job = scan
        .expect("background comparison")
        .start(Default::default(), &app.long_tasks)
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let lines = loop {
        match job.status() {
            ModelScanStatus::IncompleteSources(lines) => break lines,
            ModelScanStatus::Before | ModelScanStatus::After => {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            other => panic!("unexpected preview outcome: {other:?}"),
        }
    };
    assert_eq!(lines.len(), 1);
    let line = &lines[0];
    assert!(line.starts_with("Planned mapping") || line.starts_with("Geplante Zuordnung"));
    assert!(line.contains("broken.csv"));
    assert!(!line.contains("clean.tsv") && !line.contains("PRIVATE_UNREAD"));
    assert!(!line.contains(&broken.to_string_lossy()[..]));
    assert!(!line.contains(" / -"));
    assert_eq!(std::fs::read_to_string(broken).unwrap(), malformed);
    assert!(app.multi_search.query.is_empty());
}

#[test]
fn model_import_escape_cancels_pending_preview_and_keeps_model_unapplied() {
    use eframe::egui;
    let mut app = workbook();
    let (doc, bindings) = model(&app);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let job = ui::prime_running_test(&app, &ctx, doc, bindings);
    let frame = |app: &mut OctaApp, events| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_model_import(ui.ctx()),
        );
        out.textures_delta.clear();
        out
    };
    let assert_disabled = |out: egui::FullOutput| {
        let tree = out.platform_output.accesskit_update.unwrap();
        let name = t("model_import.apply");
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.label() == Some(name.as_str()) && node.is_disabled())
        );
    };
    // Two frames allow the floating window to finish its initial layout.
    frame(&mut app, vec![]);
    assert_disabled(frame(&mut app, vec![]));
    assert!(!job.stopped());
    assert_disabled(frame(
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    ));
    assert!(job.stopped());
    assert!(read(&app, 0, 0, "decision").is_none());
}

fn bind_model_id(doc: &mut Document, bindings: &mut ImportBindings, slot: Slot, field: &str) {
    doc.search
        .as_mut()
        .unwrap()
        .mappings
        .push(package::Mapping {
            source: slot,
            native_table: None,
            columns: vec![package::LeadColumn {
                column: Column::typed(field, "Utf8").unwrap(),
                field: Some(package::LeadField::Id),
                id_namespace: None,
            }],
        });
    bindings.columns.insert((slot, field.into()), field.into());
}

fn wait_model_delta(job: &ModelScanJob) -> Vec<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match job.status() {
            ModelScanStatus::Ready(lines) => return lines,
            ModelScanStatus::Before | ModelScanStatus::After => {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            other => panic!("unexpected preview outcome {other:?}"),
        }
    }
}

#[test]
fn model_import_previews_clean_delimited_files_beyond_pages_and_fences_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("prospects.csv");
    let tsv = dir.path().join("prospects.tsv");
    let csv_raw = "id,contact_key,company_name,city
A,skip,Other,Paris
B,00077,Company One,Bonn
";
    let tsv_raw = "id	contact_key	company_name	city
C	skip	Other	Paris
D	00077	Company Two	Berlin
";
    std::fs::write(&csv, csv_raw).unwrap();
    std::fs::write(&tsv, tsv_raw).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let mut ids = Vec::new();
    for path in [&csv, &tsv] {
        app.load_file(path.clone());
        let tab = &mut app.tabs[app.active_tab];
        assert_eq!(tab.table.row_count(), 2);
        tab.table.total_rows = Some(2);
        tab.table.rows.truncate(1);
        tab.bg_can_load_more = true;
        ids.push(tab.id.0);
    }
    let (mut doc, mut bindings) = search_model(&app);
    doc.sources = vec![SourceKind::Table, SourceKind::Table];
    doc.search.as_mut().unwrap().sources = vec![1, 2];
    bindings.sources = [(1, ids[0]), (2, ids[1])].into();
    bindings.parameters.insert(1, "00077".into());
    for slot in [1, 2] {
        bind_model_id(&mut doc, &mut bindings, slot, "contact_key");
    }
    let (preview, scan) = review_with_scan(&app, &doc, &bindings, true);
    assert!(
        preview.report.conflicts.is_empty(),
        "{:?}",
        preview.report.conflicts
    );
    let ctx = eframe::egui::Context::default();
    let job = scan
        .expect("paged files need the background comparison")
        .start(ctx, &app.long_tasks)
        .unwrap();
    let delta = wait_model_delta(&job);
    assert!(
        delta.iter().any(|line| line.ends_with(": +2 / -0")),
        "{delta:?}"
    );
    assert_eq!(std::fs::read_to_string(&csv).unwrap(), csv_raw);
    assert_eq!(std::fs::read_to_string(&tsv).unwrap(), tsv_raw);
    assert!(app.multi_search.query.is_empty());
    assert!(app.tabs.iter().all(|t| t.table.row_count() == 1));

    // Replace a row that was never present in either loaded page.
    let replacement = dir.path().join("replacement.csv");
    std::fs::write(&replacement, csv_raw.replace("00077", "11111")).unwrap();
    std::fs::rename(replacement, &csv).unwrap();
    assert!(matches!(job.status(), ModelScanStatus::Stale));
    assert!(apply(&mut app, &doc, &bindings, &preview).is_err());
    assert!(app.multi_search.query.is_empty());
}

#[test]
#[ignore = "opt-in read-only test on the real lead CSV; prints counts and time only"]
fn benchmark_real_delimited_model_import_review() {
    use dbmaster::formats::{FormatReader, InitialLoadRowsGuard, csv_reader::CsvReader};
    let path = std::path::PathBuf::from(
        std::env::var_os("DBMASTER_BENCH_CSV").expect("benchmark fixture"),
    );
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(b';')
        .from_path(&path)
        .unwrap_or_else(|_| panic!("open independent CSV oracle"));
    let mut terms = std::collections::BTreeMap::<String, usize>::new();
    let (mut last, mut rows) = (String::new(), 0usize);
    for row in reader.records() {
        let row = row.unwrap_or_else(|_| panic!("read independent CSV oracle"));
        let domain = row.get(0).expect("domain column");
        *terms.entry(domain.into()).or_default() += 1;
        if !domain.is_empty() && domain.len() <= 256 && !domain.contains(['\n', '\r', '@']) {
            last = domain.into();
        }
        rows += 1;
    }
    assert_eq!(rows, 114_196);
    assert!(terms.get(&last) == Some(&1));
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let mut tab = TabState::new(Default::default());
    tab.table = {
        let _guard = InitialLoadRowsGuard::new(32);
        CsvReader
            .read_file(&path)
            .unwrap_or_else(|_| panic!("read first CSV page"))
    };
    assert_eq!(tab.table.row_count(), 32);
    tab.table.total_rows = Some(rows);
    tab.csv_delimiter = b';';
    tab.bg_can_load_more = true;
    tab.file_stamp = crate::app::file_io::file_stamp(&path);
    tab.lead_file_binding = crate::app::file_io::lead_file_binding(&path);
    app.tabs = vec![tab];
    let (mut doc, mut bindings) = search_model(&app);
    bindings.parameters.insert(1, last);
    bind_model_id(&mut doc, &mut bindings, 1, "Domain");
    let start = std::time::Instant::now();
    let (preview, scan) = review_with_scan(&app, &doc, &bindings, true);
    assert!(preview.report.conflicts.is_empty());
    let job = scan
        .expect("read-only background preview")
        .start(eframe::egui::Context::default(), &app.long_tasks)
        .unwrap();
    let delta = wait_model_delta(&job);
    assert!(delta.iter().any(|line| line.ends_with(": +1 / -0")));
    assert!(app.multi_search.query.is_empty());
    println!(
        "model_csv_preview rows={rows} loaded=32 added=1 removed=0 elapsed_ms={}",
        start.elapsed().as_millis()
    );
}

#[test]
fn model_import_schedules_background_comparison_above_small_tab_limit() {
    let mut app = workbook();
    let (doc, bindings) = search_model(&app);
    let filler = app.tabs[0].table.rows[1].clone();
    app.tabs[0].table.rows.resize(14_001, filler);
    let (preview, scan) = review_with_scan(&app, &doc, &bindings, true);
    assert!(
        preview.report.conflicts.is_empty(),
        "{:?}",
        preview.report.conflicts
    );
    let job = scan
        .expect("large tab scheduled")
        .start(eframe::egui::Context::default(), &app.long_tasks)
        .unwrap();
    // Catches a hang, not a slow machine: a debug build takes 3 s, and a busy one 9.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        match job.status() {
            ModelScanStatus::Ready(lines) => {
                assert!(lines[0].ends_with(": 1"), "{lines:?}");
                assert!(lines[1].ends_with(": +0 / -0"), "{lines:?}");
                break;
            }
            ModelScanStatus::Before | ModelScanStatus::After => {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            other => panic!("unexpected preview status {other:?}"),
        }
    }
    assert!(app.multi_search.query.is_empty());
}

#[test]
fn model_import_review_uses_grouped_rows_and_company_order_in_both_tab_previews() {
    let mut app = workbook();
    let (mut doc, mut bindings) = search_model(&app);
    let search = doc.search.as_mut().unwrap();
    search.results = package::Results::Review;
    search.order = package::Order::Rank;
    bindings.parameters.insert(1, "Martha".into());
    app.tabs[0].custom_tab_label = Some("Prospects fixture".into());
    let table = &mut app.tabs[0].table;
    table.columns = ["full_name", "company_name", "email"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    let cells = |person: &str, company: &str, email: &str| {
        vec![
            CellValue::String(person.into()),
            CellValue::String(company.into()),
            CellValue::String(email.into()),
        ]
    };
    table.rows = vec![
        cells("Marhta", "Zulu", "shared@example.test"),
        cells("Marhta", "Alpha", "shared@example.test"),
        cells("Marhta", "Alpha", "shared@example.test"),
        cells("Other", "Marhta", "other@example.test"),
    ];
    // Identical cell values can still be distinct database rows. The
    // detached preview must retain only these tags, not the write-back data.
    table.db_meta = Some(dbmaster::data::DbRowMeta {
        table_name: "prospects".into(),
        schema: None,
        row_tags: vec![Some(71), Some(72), Some(73), Some(74)],
        original: Default::default(),
        original_columns: Vec::new(),
    });

    // There are no matching exact names or emails. In the rank sort, the
    // ambiguity must come from the uniquely verified context email.
    let rank = review(&app, &doc, &bindings);
    assert!(
        rank.report.conflicts.is_empty(),
        "{:?}",
        rank.report.conflicts
    );
    assert!(
        rank.report
            .search
            .iter()
            .any(|line| line == "Result rows in preview: 3"
                || line == "Ergebniszeilen in der Vorschau: 3"),
        "{:?}",
        rank.report.search
    );

    doc.search.as_mut().unwrap().order = package::Order::Company;
    let (preview, scan) = review_with_scan(&app, &doc, &bindings, true);
    assert!(
        preview.report.conflicts.is_empty(),
        "{:?}",
        preview.report.conflicts
    );
    assert!(scan.is_none());
    let lines = &preview.report.search;
    assert!(
        lines.iter().any(|line| line == "Result rows in preview: 3"
            || line == "Ergebniszeilen in der Vorschau: 3"),
        "{lines:?}"
    );
    let rows = lines
        .iter()
        .filter(|line| line.starts_with("Prospects fixture · "))
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 3);
    for row in &rows[..2] {
        assert!(
            ["row 2", "Zeile 2", "row 3", "Zeile 3"]
                .iter()
                .any(|name| row.contains(name)),
            "{rows:?}"
        );
    }
    assert!(
        rows[2].contains("row 1") || rows[2].contains("Zeile 1"),
        "{rows:?}"
    );

    app.tabs[0]
        .table
        .rows
        .resize(14_001, cells("Other", "Neutral", "other@example.test"));
    let (preview, scan) = review_with_scan(&app, &doc, &bindings, true);
    assert!(
        preview.report.conflicts.is_empty(),
        "{:?}",
        preview.report.conflicts
    );
    let job = scan
        .expect("large tab scheduled")
        .start(eframe::egui::Context::default(), &app.long_tasks)
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        match job.status() {
            ModelScanStatus::Ready(lines) => {
                assert!(lines[0].ends_with(": 3"), "{lines:?}");
                assert!(lines[1].ends_with(": +0 / -0"), "{lines:?}");
                assert_eq!(lines.len(), 5);
                for row in &lines[2..4] {
                    assert!(
                        ["row 2", "Zeile 2", "row 3", "Zeile 3"]
                            .iter()
                            .any(|name| row.contains(name)),
                        "{lines:?}"
                    );
                }
                assert!(
                    lines[4].contains("row 1") || lines[4].contains("Zeile 1"),
                    "{lines:?}"
                );
                break;
            }
            ModelScanStatus::Before | ModelScanStatus::After => {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            other => panic!("unexpected preview status {other:?}"),
        }
    }
    assert!(app.multi_search.query.is_empty());
}
