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
        .map(|_| {
            let mut tab = crate::app::state::TabState::new(mode);
            tab.custom_tab_label = Some("private-tab-caption".into());
            tab.table = DataTable {
                columns: vec![
                    ColumnInfo {
                        name: "key".into(),
                        data_type: "Int64".into(),
                    },
                    ColumnInfo {
                        name: "tag".into(),
                        data_type: "Utf8".into(),
                    },
                ],
                rows: vec![
                    vec![
                        CellValue::Int(987654321),
                        CellValue::String("record-marker@example.test".into()),
                    ],
                    vec![
                        CellValue::Int(123456789),
                        CellValue::String("other-row".into()),
                    ],
                ],
                ..DataTable::empty()
            };
            tab
        })
        .collect();
    app
}

#[test]
fn model_package_combines_formula_roles_and_lead_selection_without_private_inputs() {
    let mut app = workbook();
    let private = "private-lookup@example.test";
    let filter = "record-marker@example.test";
    let secret_path = "/private/tenant-a/lead-database.duckdb";
    // A native whole-file source differs from the open tab with those rows.
    app.tabs[2].table.source_path = Some(secret_path.into());
    app.setup_portable_formula_fixture(filter);
    app.setup_portable_search_fixture(private);
    let p = prepare(
        &mut app,
        Options {
            search: true,
            formulas: true,
        },
    )
    .unwrap();
    let doc: Document = serde_json::from_str(&p.text).unwrap();
    assert_eq!(doc.encode().unwrap(), p.text.as_bytes());
    assert_eq!(
        doc.sources,
        vec![
            SourceKind::Table,
            SourceKind::Table,
            SourceKind::Table,
            SourceKind::NativeFile
        ]
    );
    assert_eq!(doc.formulas.len(), 2);
    let [downstream, producer] = doc.formulas.as_slice() else {
        panic!("two formulas")
    };
    assert_eq!(downstream.reference, producer.destination);
    assert_eq!(
        downstream.calculation,
        Calculation::Lookup {
            value: Input::Output {
                formula: producer.id,
                output: OutputSlot::Status
            },
            leave_ambiguous_blank: false,
        }
    );
    let Calculation::Count {
        filter: Some(filter_def),
    } = &producer.calculation
    else {
        panic!("count filter")
    };
    let Criterion::Parameter { parameter } = filter_def.criterion else {
        panic!("filter was not parameterised")
    };
    assert_eq!(
        doc.parameters[usize::from(parameter) - 1],
        ParameterKind::Text
    );

    let search = &doc.search.unwrap();
    assert_eq!(
        search.sources,
        [1, 4],
        "exclude the second open tab, not its formula roles"
    );
    assert_eq!(search.details.len(), 2);
    assert_eq!(search.order, Order::Company);
    assert_eq!(search.results, Results::Similar);
    assert_eq!(search.id_namespace_count, 1);
    assert_eq!(search.mappings[0].columns[0].field, Some(LeadField::Id));
    assert_eq!(search.mappings[0].columns[0].id_namespace, Some(1));
    let Some(Rule::Group {
        logic: Logic::All,
        rules,
    }) = &search.rule
    else {
        panic!("root AND")
    };
    assert!(matches!(
        rules[1],
        Rule::Group {
            logic: Logic::Any,
            ..
        }
    ));
    for secret in [
        private,
        filter,
        secret_path,
        "private-tab-caption",
        "private-case-label",
        "987654321",
        "other-row",
    ] {
        assert!(!p.text.contains(secret), "file leaked {secret}");
    }
    assert!(
        p.captions
            .iter()
            .any(|label| label.contains("private-tab-caption"))
    );
    assert_eq!(app.tabs[0].table.rows[0][0], CellValue::Int(987654321));
}

#[test]
fn model_package_rejects_replaced_formula_input_and_unsafe_column_labels() {
    let mut app = workbook();
    app.setup_portable_formula_fixture("record-marker@example.test");
    app.tabs[2].table.delete_column(1);
    app.tabs[2]
        .table
        .insert_column(1, "tag".into(), "Utf8".into());
    assert!(
        prepare(
            &mut app,
            Options {
                search: false,
                formulas: true
            }
        )
        .is_err()
    );

    for secret in [
        "/safe-looking/private.xlsx",
        "private@example.test",
        "https://internal/url",
        "C:\\private\\file",
    ] {
        assert!(Column::typed(secret, "Utf8").is_err());
    }
}

#[test]
fn model_package_rejects_reference_to_output_in_wrong_source_and_unknown_fields() {
    let mut app = workbook();
    app.setup_portable_formula_fixture("record-marker@example.test");
    let preview = prepare(
        &mut app,
        Options {
            search: false,
            formulas: true,
        },
    )
    .unwrap();
    let mut doc: Document = serde_json::from_str(&preview.text).unwrap();
    doc.formulas[0].reference = 3;
    assert!(doc.encode().is_err());
    let mut raw = serde_json::to_value(&doc).unwrap();
    raw["connection"] = serde_json::json!({"password": "forbidden"});
    assert!(serde_json::from_value::<Document>(raw).is_err());
    assert!(!acyclic(&[vec![1], vec![0]]));
}

#[test]
fn model_package_saves_preview_bytes_without_clobbering_files_or_symlinks() {
    let mut app = workbook();
    let preview = prepare(
        &mut app,
        Options {
            search: true,
            formulas: false,
        },
    )
    .unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("model.json");
    write_new(&path, &preview).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), preview.text.as_bytes());
    assert!(write_new(&path, &preview).is_err());
    assert!(write_new(&folder.path().join("model.csv"), &preview).is_err());
    #[cfg(unix)]
    {
        let target = folder.path().join("source");
        std::fs::write(&target, b"preserve").unwrap();
        let link = folder.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(write_new(&link, &preview).is_err());
        assert_eq!(std::fs::read(target).unwrap(), b"preserve");
    }
}

#[test]
fn model_package_keyboard_previews_exact_model_without_triggering_a_file_write() {
    use egui::accesskit::Action;
    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_model_package(ui.ctx()),
        );
        out.textures_delta.clear();
        out
    }

    let mut app = workbook();
    app.setup_portable_search_fixture("hidden-input@example.test");
    let tabs = app.tabs.len();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_model_package(&ctx);
    frame(&mut app, &ctx, vec![]);
    let active = frame(&mut app, &ctx, vec![]);
    let tree = active.platform_output.accesskit_update.unwrap();
    let preview = t("model_package.preview");
    let target = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.supports_action(Action::Focus) && node.label() == Some(preview.as_str())
        })
        .expect("focusable preview button")
        .0;
    assert_eq!(tree.focus, target);
    for pressed in [true, false] {
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    let out = frame(&mut app, &ctx, vec![]);
    let contents = t("model_package.contents");
    assert!(out.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Text(shape) =>
            shape.galley.text() == contents && s.clip_rect.intersects(shape.visual_bounding_rect()),
        _ => false,
    }));
    let panel = ctx.data(|d| d.get_temp::<Panel>(panel_id())).unwrap();
    let p = panel.preview.unwrap();
    assert!(!p.text.contains("hidden-input"));
    assert_eq!(app.tabs.len(), tabs);
    assert_eq!(app.multi_search.query, "hidden-input@example.test");
}

#[test]
fn model_package_parameterizes_boolean_comparisons() {
    let mut app = workbook();
    app.setup_portable_boolean_fixture();
    let preview = prepare(
        &mut app,
        Options {
            search: false,
            formulas: true,
        },
    )
    .unwrap();
    let doc: Document = serde_json::from_str(&preview.text).unwrap();
    let Calculation::Count {
        filter: Some(filter),
    } = &doc.formulas[1].calculation
    else {
        panic!("count filter not preserved");
    };
    let Criterion::Parameter { parameter } = filter.criterion else {
        panic!("literal boolean leaked");
    };
    assert_eq!(
        doc.parameters[usize::from(parameter) - 1],
        ParameterKind::Boolean
    );
    assert!(!preview.text.contains("is_true"));
}

#[test]
fn model_package_v1_omits_default_target_and_preserves_explicit_category() {
    let mut app = workbook();
    app.setup_portable_search_fixture("private-lookup");
    let options = Options {
        search: true,
        formulas: false,
    };
    let default = prepare(&mut app, options).unwrap();
    let default_json: serde_json::Value = serde_json::from_str(&default.text).unwrap();
    assert_eq!(default_json["version"], 1);
    assert!(default_json["search"].get("target").is_none());
    let decoded = Document::decode(default.text.as_bytes()).unwrap();
    assert_eq!(decoded.search.unwrap().target, None);

    app.set_portable_search_target_fixture(Facet::Company);
    let company = prepare(&mut app, options).unwrap();
    let decoded = Document::decode(company.text.as_bytes()).unwrap();
    assert_eq!(
        decoded.search.as_ref().unwrap().target,
        Some(Facet::Company)
    );
    assert_eq!(decoded.encode().unwrap(), company.text.as_bytes());
}

#[test]
fn named_template_preserves_both_typed_shape_and_privacy_without_clobbering_files() {
    let mut app = workbook();
    let filter = "synthetic-secret-filter@example.test";
    let search = "synthetic-secret-query@example.test";
    app.setup_portable_formula_fixture(filter);
    app.setup_portable_search_fixture(search);
    let options = Options {
        search: true,
        formulas: true,
    };
    let base = prepare(&mut app, options).unwrap();
    let mut draft = NameDraft::new(base.clone()).unwrap();
    let names = draft.aliases.clone();
    assert!(names.iter().any(|name| name == "formula_2_filter"));
    assert!(names.iter().any(|name| name == "lead_query"));
    assert!(names.iter().any(|name| name.starts_with("lead_rule_")));
    assert_eq!(
        names
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        names.len()
    );
    let index = names
        .iter()
        .position(|name| name == "formula_2_filter")
        .unwrap();
    assert!(draft.fields[index].purpose.contains("tag"));
    draft.aliases[index] = "offene_phase".into();
    let preview = draft.preview().unwrap();
    let doc = Document::decode(preview.text.as_bytes()).unwrap();
    let bind = doc.parameter_fields();
    assert!(bind[index].caption().contains("offene_phase"));
    assert!(bind[index].caption().contains(&ParameterKind::Text.label()));
    assert_eq!(doc.parameter_names().unwrap(), &draft.aliases);
    assert_eq!(
        doc.parameters,
        Document::decode(base.text.as_bytes()).unwrap().parameters
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&preview.text).unwrap()["version"],
        2
    );
    for marker in [filter, search, "private-tab-caption", "other-row"] {
        assert!(!preview.text.contains(marker));
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("named.json");
    write_new(&path, &preview).unwrap();
    assert!(write_new(&path, &base).is_err());
    assert_eq!(std::fs::read(path).unwrap(), preview.text.as_bytes());
}

#[test]
fn model_package_v2_names_reject_malformed_or_ambiguous_names_without_changing_v1_bytes() {
    let mut app = workbook();
    app.setup_portable_search_fixture("hidden-input@example.test");
    let base = prepare(
        &mut app,
        Options {
            search: true,
            formulas: false,
        },
    )
    .unwrap();
    let doc = Document::decode(base.text.as_bytes()).unwrap();
    assert!(doc.parameter_names().is_none());
    assert_eq!(doc.encode().unwrap(), base.text.as_bytes());
    let draft = NameDraft::new(base.clone()).unwrap();
    let expected = draft.preview().unwrap();
    let standard: serde_json::Value = serde_json::from_str(&base.text).unwrap();
    let mut not_v1 = standard.clone();
    not_v1["parameter_names"] = serde_json::json!(draft.aliases);
    assert!(Document::decode(&serde_json::to_vec(&not_v1).unwrap()).is_err());
    let good: serde_json::Value = serde_json::from_str(&expected.text).unwrap();
    assert_eq!(good["parameters"], standard["parameters"]);
    for bad in [
        "",
        "Starts_Uppercase",
        "1first_is_digit",
        "private@example.test",
        "/private",
        "toolong_".repeat(7).as_str(),
    ] {
        let mut bad_doc = good.clone();
        bad_doc["parameter_names"][0] = serde_json::json!(bad);
        assert!(
            Document::decode(&serde_json::to_vec(&bad_doc).unwrap()).is_err(),
            "{bad}"
        );
    }
    let mut duplicate = good.clone();
    duplicate["parameter_names"][1] = duplicate["parameter_names"][0].clone();
    assert!(Document::decode(&serde_json::to_vec(&duplicate).unwrap()).is_err());
    let mut missing = good.clone();
    missing.as_object_mut().unwrap().remove("parameter_names");
    assert!(Document::decode(&serde_json::to_vec(&missing).unwrap()).is_err());
    let mut explicit_null = good.clone();
    explicit_null["parameter_names"] = serde_json::Value::Null;
    assert!(Document::decode(&serde_json::to_vec(&explicit_null).unwrap()).is_err());
    let mut secret_default = good;
    secret_default["parameter_values"] = serde_json::json!(["no-defaults"]);
    assert!(Document::decode(&serde_json::to_vec(&secret_default).unwrap()).is_err());
}

#[test]
fn named_template_keyboard_edit_revokes_preview_until_names_are_checked_again() {
    use egui::accesskit::{Action, ActionRequest, TreeId};
    let mut app = workbook();
    app.setup_portable_formula_fixture("hidden-value@example.test");
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_model_package(&ctx);
    let frame = |app: &mut OctaApp, events: Vec<egui::Event>| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 980.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_model_package(ui.ctx()),
        );
        out.textures_delta.clear();
        out
    };
    let focus = |node| {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: node,
            data: None,
        })
    };
    let key = |key, pressed, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    let activate = |app: &mut OctaApp, label: &str| {
        let output = frame(app, vec![]);
        let wanted = t(label);
        let id = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, n)| n.supports_action(Action::Focus) && n.label() == Some(&wanted))
            .unwrap_or_else(|| panic!("missing focusable control {label}"))
            .0;
        frame(app, vec![focus(id)]);
        for pressed in [true, false] {
            frame(
                app,
                vec![key(egui::Key::Enter, pressed, egui::Modifiers::NONE)],
            );
        }
    };

    frame(&mut app, vec![]);
    activate(&mut app, "model_names.enable");
    activate(&mut app, "model_package.preview");
    let output = frame(&mut app, vec![]);
    let panel = ctx.data(|d| d.get_temp::<Panel>(panel_id())).unwrap();
    let old_preview = panel.preview.unwrap();
    let default_alias = panel.name_draft.unwrap().aliases[0].clone();
    let id = output
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, n)| n.supports_action(Action::Focus) && n.value() == Some(&default_alias))
        .expect("focusable typed alias editor")
        .0;
    frame(&mut app, vec![focus(id)]);
    frame(
        &mut app,
        vec![
            key(egui::Key::A, true, egui::Modifiers::COMMAND),
            egui::Event::Paste("offene_phase".into()),
        ],
    );
    let panel = ctx.data(|d| d.get_temp::<Panel>(panel_id())).unwrap();
    assert_eq!(
        panel.name_draft.as_ref().unwrap().aliases[0],
        "offene_phase"
    );
    assert!(
        panel.preview.is_none(),
        "editing names revokes the approval"
    );
    assert!(panel.check_before_save(&mut app, &old_preview).is_err());

    activate(&mut app, "model_package.preview");
    let panel = ctx.data(|d| d.get_temp::<Panel>(panel_id())).unwrap();
    let now = panel.preview.as_ref().unwrap();
    assert!(*now != old_preview);
    assert!(now.text.contains("offene_phase") && !now.text.contains("hidden-value"));
    panel.check_before_save(&mut app, now).unwrap();
}

#[test]
fn model_package_v2_rejects_positional_nested_structs_without_rejecting_legacy_v1() {
    let mut app = workbook();
    app.setup_portable_formula_fixture("hidden-input@example.test");
    let base = prepare(
        &mut app,
        Options {
            search: false,
            formulas: true,
        },
    )
    .unwrap();
    let legacy: serde_json::Value = serde_json::from_str(&base.text).unwrap();
    let named = NameDraft::new(base).unwrap().preview().unwrap();
    let named: serde_json::Value = serde_json::from_str(&named.text).unwrap();
    let fields = [
        "id",
        "destination",
        "destination_key",
        "reference",
        "reference_key",
        "calculation",
        "value_output",
        "status_output",
        "abort_missing",
    ];
    for (mut model, may_load) in [(legacy, true), (named, false)] {
        let formula = model["formulas"][0].clone();
        model["formulas"][0] =
            serde_json::Value::Array(fields.iter().map(|name| formula[name].clone()).collect());
        let bytes = serde_json::to_vec(&model).unwrap();
        assert!(
            serde_json::from_slice::<Document>(&bytes).is_ok(),
            "serde's derived struct decoder supports positional arrays"
        );
        assert_eq!(Document::decode(&bytes).is_ok(), may_load);
    }
}
