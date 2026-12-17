use super::*;
use dbmaster::data::ColumnInfo;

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
            tab.custom_tab_label = Some("Leads".into());
            tab.table = DataTable {
                columns: ["id", "amount", "alternative", "wrong_type"]
                    .into_iter()
                    .map(|name| ColumnInfo {
                        name: name.into(),
                        data_type: if name == "wrong_type" {
                            "Utf8"
                        } else {
                            "Int64"
                        }
                        .into(),
                    })
                    .collect(),
                rows: (0..4)
                    .map(|row| {
                        vec![
                            CellValue::Int(row),
                            CellValue::Int(i * 10 + row),
                            CellValue::Int(i * 100 + row),
                            CellValue::String(format!("example {row}")),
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

fn insert(app: &mut OctaApp, to: usize, from: usize, output: &str, value: &str) {
    app.active_tab = to;
    app.tabs[to].new_col_name = output.into();
    let mut draft = Draft {
        enabled: true,
        choice: Choice {
            reference: Some(app.tabs[from].id.0),
            source_key: Some("id".into()),
            reference_key: Some("id".into()),
            reference_value: Some(value.into()),
            ..Default::default()
        },
        ..Draft::default()
    };
    draft.check(app, false).unwrap();
    draft.apply(app, false).unwrap();
}

fn chained() -> (OctaApp, Version, Version) {
    let mut app = workbook();
    insert(&mut app, 1, 2, "input result", "amount");
    insert(&mut app, 0, 1, "output", "input result");
    let original = Version::from_active(&app, "original".into(), false).unwrap();
    let alternative = variant(&app, &original, "alternative");
    (app, original, alternative)
}

fn variant(app: &OctaApp, from: &Version, value: &str) -> Version {
    let mut definitions: Vec<_> = from.members.iter().map(|m| m.definition.clone()).collect();
    definitions
        .iter_mut()
        .find(|d| d.output == "input result")
        .unwrap()
        .choice
        .reference_value = Some(value.into());
    Version::make(app, "alternate".into(), definitions, false).unwrap()
}

#[test]
fn saved_versions_follow_verified_input_renames_and_reject_a_stale_variant_editor() {
    let (mut app, original, alternative) = chained();
    let mut book = Book {
        versions: vec![Arc::new(original)],
        name: "variant after rename".into(),
        ..Default::default()
    };
    let index = book.versions[0]
        .members
        .iter()
        .position(|member| member.definition.output == "input result")
        .unwrap();
    let base = book.versions[0].effective_definitions(&app, false).unwrap()[index]
        .choice
        .clone();
    let mut choice = base.clone();
    choice.reference_value = Some("alternative".into());
    book.edit = Some(VariantEdit {
        index,
        base,
        choice,
    });

    app.tabs[2].table.rename_column(1, "reviewed_amount".into());
    app.tabs[2]
        .table
        .rename_column(2, "reviewed_alternative".into());
    app.tabs[2].table.move_column(2, 0);
    app.tabs[2]
        .table
        .insert_column(4, "amount".into(), "Int64".into());
    app.tabs[2].table.set(0, 4, CellValue::Int(999));
    assert!(book.save(&app, true, false).is_err());
    assert_eq!(book.versions.len(), 1);
    let alternative_preview = plan(&app, &alternative, false).unwrap().entries;
    let alias = alternative_preview
        .iter()
        .flat_map(|entry| &entry.renames)
        .next()
        .unwrap();
    assert_eq!(
        (
            alias.before.as_str(),
            alias.after.as_str(),
            alias.data_type.as_str()
        ),
        ("alternative", "reviewed_alternative", "Int64")
    );
    apply(&mut app, &alternative, &alternative_preview, false).unwrap();
    assert_eq!(read(&app, 0, "output"), CellValue::Int(200));

    let original = &book.versions[0];
    let original_preview = plan(&app, original, false).unwrap().entries;
    apply(&mut app, original, &original_preview, false).unwrap();
    assert_eq!(read(&app, 0, "output"), CellValue::Int(20));
    assert!(Version::from_active(&app, "after rename".into(), false).is_ok());

    let index = col(&app, 2, "reviewed_alternative");
    app.tabs[2].table.delete_column(index);
    app.tabs[2]
        .table
        .insert_column(index, "reviewed_alternative".into(), "Int64".into());
    app.tabs[2].table.set(0, index, CellValue::Int(200));
    assert!(plan(&app, &alternative, false).is_err());
    assert_eq!(read(&app, 0, "output"), CellValue::Int(20));
}

fn col(app: &OctaApp, tab: usize, name: &str) -> usize {
    column(&app.tabs[tab].table, Some(name), "fixture field").unwrap()
}

fn read(app: &OctaApp, tab: usize, name: &str) -> CellValue {
    app.tabs[tab]
        .table
        .get(0, col(app, tab, name))
        .unwrap()
        .clone()
}

#[test]
fn formula_versions_restore_grouped_conditions_after_renaming_and_moving_a_leaf() {
    use super::super::{Filter, FilterKind, Operation, aggregate::Logic, filter_groups::Rule};
    let mut app = workbook();
    let condition = |column: &str, term: &str| {
        Rule::Condition(Filter {
            enabled: true,
            column: Some(column.into()),
            kind: FilterKind::Integer,
            term: term.into(),
        })
    };
    let group = |term: &str| Rule::Group {
        logic: Logic::Any,
        children: vec![
            condition("amount", "20"),
            Rule::Group {
                logic: Logic::All,
                children: vec![condition("alternative", term), condition("id", "1")],
            },
        ],
    };
    app.tabs[0].new_col_name = "grouped_count".into();
    let mut draft = Draft {
        enabled: true,
        choice: Choice {
            reference: Some(app.tabs[2].id.0),
            source_key: Some("id".into()),
            reference_key: Some("id".into()),
            operation: Operation::Count,
            rules: Some(group("201")),
            ..Default::default()
        },
        ..Draft::default()
    };
    draft.check(&app, false).unwrap();
    draft.apply(&mut app, false).unwrap();
    let original = Version::from_active(&app, "original".into(), false).unwrap();
    let mut alternative = original.members[0].definition.clone();
    alternative.choice.rules = Some(group("-1"));
    let alternative = Version::make(&app, "alternate".into(), vec![alternative], false).unwrap();
    app.tabs[2]
        .table
        .rename_column(2, "verified_alternative".into());
    app.tabs[2].table.move_column(2, 0);
    let output = col(&app, 0, "grouped_count");
    assert_eq!(app.tabs[0].table.get(1, output), Some(&CellValue::Int(1)));
    let next = plan(&app, &alternative, false).unwrap().entries;
    apply(&mut app, &alternative, &next, false).unwrap();
    assert_eq!(app.tabs[0].table.get(1, output), Some(&CellValue::Int(0)));
    let restore = plan(&app, &original, false).unwrap().entries;
    apply(&mut app, &original, &restore, false).unwrap();
    assert_eq!(app.tabs[0].table.get(1, output), Some(&CellValue::Int(1)));
    assert_eq!(
        app.tabs[0].related_recipes[0]
            .spec
            .choice
            .rules
            .as_ref()
            .unwrap()
            .names(),
        [
            Some("amount"),
            Some("verified_alternative"),
            Some("id"),
            None,
            None,
            None
        ]
    );
}

#[test]
fn formula_versions_restore_definitions_in_dependency_order_and_recompute_current_rows() {
    let (mut app, original, alternative) = chained();
    let original_ids = original
        .members
        .iter()
        .map(|m| m.definition.id)
        .collect::<Vec<_>>();
    let preview = plan(&app, &alternative, false).unwrap().entries;
    assert_eq!(
        preview
            .iter()
            .map(|e| (e.id, e.changed, e.definition_changed))
            .collect::<Vec<_>>(),
        [(original_ids[1], 4, true), (original_ids[0], 4, false)]
    );
    assert_eq!(read(&app, 0, "output"), CellValue::Int(20));
    let undo_lengths = app
        .tabs
        .iter()
        .map(|tab| tab.table.undo_stack.len())
        .collect::<Vec<_>>();
    apply(&mut app, &alternative, &preview, false).unwrap();
    // A group has a named rollback, never an ordinary undo that reverts
    // only one output and leaves the other outputs/definitions active.
    assert_eq!(
        undo_lengths,
        app.tabs
            .iter()
            .map(|tab| tab.table.undo_stack.len())
            .collect::<Vec<_>>()
    );
    assert_eq!(read(&app, 0, "output"), CellValue::Int(200));
    assert_eq!(read(&app, 1, "input result"), CellValue::Int(200));
    assert_eq!(read(&app, 2, "amount"), CellValue::Int(20));
    for (i, tab) in app.tabs[..2].iter().enumerate() {
        let r = &tab.related_recipes[0];
        let b = Draft::bind_tracked(&app, tab, &r.spec.name, false).unwrap();
        assert_eq!(r.lineage.id, original_ids[i]);
        assert_eq!(r.generation, 1);
        assert!(r.lineage.confirms_columns(b.fields, b.source, b.reference));
        let calculated = Draft::calculate(&r.spec.choice, b.fields, b.source, b.reference).unwrap();
        assert_eq!(
            calculated.digest,
            preview
                .iter()
                .find(|e| e.id == r.lineage.id)
                .unwrap()
                .digest
        );
        assert!(r.baseline.confirms_row(&tab.table, b.output, 0));
    }
    let raw = col(&app, 2, "amount");
    app.tabs[2].table.set(0, raw, CellValue::Int(999));
    let rollback = plan(&app, &original, false).unwrap().entries;
    apply(&mut app, &original, &rollback, false).unwrap();
    assert_eq!(read(&app, 0, "output"), CellValue::Int(999));
    assert_eq!(read(&app, 1, "input result"), CellValue::Int(999));
    assert_eq!(read(&app, 2, "amount"), CellValue::Int(999));
    assert_eq!(
        app.tabs[1].related_recipes[0]
            .spec
            .choice
            .reference_value
            .as_deref(),
        Some("amount")
    );
}

#[test]
fn formula_versions_refuse_manual_status_edits_without_partial_writes() {
    let (mut app, _, variant) = chained();
    let expected = plan(&app, &variant, false).unwrap().entries;
    let status = col(&app, 0, "output_status");
    app.tabs[0]
        .table
        .set(0, status, CellValue::String("manual".into()));
    let undo = app.tabs[1].table.undo_stack.len();
    let err = apply(&mut app, &variant, &expected, false).unwrap_err();
    assert!(err.to_string().contains(&t("formula_versions.protected")));
    assert_eq!(app.tabs[1].table.undo_stack.len(), undo);
    assert_eq!(app.tabs[1].related_recipes[0].generation, 0);
    assert_eq!(read(&app, 1, "input result"), CellValue::Int(20));
    assert_eq!(
        read(&app, 0, "output_status"),
        CellValue::String("manual".into())
    );
}

#[test]
fn formula_versions_refuse_stale_preview_and_replaced_candidate_binding() {
    let (mut app, _, variant) = chained();
    let expected = plan(&app, &variant, false).unwrap().entries;
    let target = col(&app, 2, "alternative");
    app.tabs[2].table.set(0, target, CellValue::Int(201));
    let err = apply(&mut app, &variant, &expected, false).unwrap_err();
    assert_eq!(err.to_string(), Draft::check_again(false));
    assert_eq!(read(&app, 1, "input result"), CellValue::Int(20));
    let reference = &mut app.tabs[2].table;
    reference.delete_column(target);
    reference.insert_column(target, "alternative".into(), "Int64".into());
    let Err(err) = plan(&app, &variant, false) else {
        panic!("replacement was accepted")
    };
    assert_eq!(err.to_string(), t("formula_versions.identity"));
}

#[test]
fn formula_versions_refuse_cycles_type_mismatch_and_changed_membership() {
    let (mut app, original, _) = chained();
    let wrong = variant(&app, &original, "wrong_type");
    let Err(err) = plan(&app, &wrong, false) else {
        panic!("type mismatch was accepted")
    };
    assert!(err.to_string().contains("existing column type"));
    install_cycle(&mut app);
    let still_original = Version::from_active(&app, "three".into(), false).unwrap();
    let Err(err) = plan(&app, &original, false) else {
        panic!("membership change was accepted")
    };
    assert_eq!(err.to_string(), t("formula_versions.members_changed"));
    let cycle = variant(&app, &still_original, "back");
    let Err(err) = plan(&app, &cycle, false) else {
        panic!("cycle was accepted")
    };
    assert_eq!(err.to_string(), t("formula_versions.cycle"));
}

fn install_cycle(app: &mut OctaApp) {
    // Third open formula is safe initially. A value variant of the first
    // producer would read through it and feed back into itself.
    insert(app, 2, 0, "back", "output");
}

#[test]
fn formula_versions_free_a_slot_after_membership_changes_without_editing_a_table() {
    let (mut app, _, _) = chained();
    let mut book = Book::default();
    for i in 0..MAX_VERSIONS {
        book.name = format!("version {i}");
        book.save(&app, false, false).unwrap();
    }
    install_cycle(&mut app);
    book.name = "three formulas".into();
    assert!(book.save(&app, false, false).is_err());
    book.remove_selected();
    assert_eq!(
        book.versions.len(),
        MAX_VERSIONS,
        "confirmation is required"
    );
    book.delete_confirm = true;
    book.remove_selected();
    book.save(&app, false, false).unwrap();
    let new = &book.versions[book.selected];
    assert_eq!(new.members.len(), 3);
    assert_eq!(plan(&app, new, false).unwrap().entries.len(), 3);
    assert_eq!(read(&app, 0, "output"), CellValue::Int(20));
}

#[test]
fn formula_versions_keyboard_saves_session_version_and_opens_preview() {
    use egui::accesskit::{Action, ActionRequest, TreeId};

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
            |ui| app.render_formula_versions(ui.ctx()),
        );
        out.textures_delta.clear();
        out
    }

    fn activate(app: &mut OctaApp, ctx: &egui::Context, key: &str) {
        let settled = frame(app, ctx, vec![]);
        let caption = t(key);
        let target = settled
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(caption.as_str()) && n.supports_action(Action::Focus))
            .expect("focusable version button")
            .0;
        let focused = frame(
            app,
            ctx,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: TreeId::ROOT,
                target_node: target,
                data: None,
            })],
        );
        assert_eq!(
            focused.platform_output.accesskit_update.unwrap().focus,
            target
        );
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

    let (mut app, _, _) = chained();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_formula_versions(&ctx);
    frame(&mut app, &ctx, vec![]);
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("Spring baseline".into())],
    );
    activate(&mut app, &ctx, "formula_versions.save");
    activate(&mut app, &ctx, "formula_versions.close");
    app.open_formula_versions(&ctx);
    frame(&mut app, &ctx, vec![]);
    activate(&mut app, &ctx, "formula_versions.preview");
    let displayed = frame(&mut app, &ctx, vec![]);
    let unchanged = t("formula_versions.no_changes");
    assert!(
        displayed.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Text(shape) =>
                s.clip_rect.intersects(shape.visual_bounding_rect())
                    && shape.galley.text() == unchanged,
            _ => false,
        })
    );
    let book = ctx.data(|d| {
        d.get_temp::<Book>(egui::Id::new("formula_version_book"))
            .unwrap()
    });
    assert_eq!(book.versions[0].name, "Spring baseline");
    assert_eq!(book.preview.unwrap().len(), 2);
    assert_eq!(read(&app, 0, "output"), CellValue::Int(20));

    let alt = variant(&app, &book.versions[0], "alternative");
    let id = egui::Id::new("formula_version_book");
    ctx.data_mut(|d| {
        let book = d.get_temp_mut_or_default::<Book>(id);
        book.versions.push(Arc::new(alt));
        book.selected = 1;
        book.preview = None;
    });
    frame(&mut app, &ctx, vec![]);
    activate(&mut app, &ctx, "formula_versions.preview");
    activate(&mut app, &ctx, "formula_versions.apply");
    assert_eq!(read(&app, 0, "output"), CellValue::Int(200));

    ctx.data_mut(|d| {
        let book = d.get_temp_mut_or_default::<Book>(id);
        book.selected = 0;
        book.preview = None;
    });
    frame(&mut app, &ctx, vec![]);
    activate(&mut app, &ctx, "formula_versions.preview");
    activate(&mut app, &ctx, "formula_versions.apply");
    assert_eq!(read(&app, 0, "output"), CellValue::Int(20));
}

#[test]
fn formula_cases_check_staged_downstream_group_results_and_reject_all_writes() {
    let (mut app, original, alternate) = chained();
    let old_preview = plan(&app, &alternate, false).unwrap().entries;
    app.active_tab = 0;
    cases::capture_current_for_test(&mut app, "output", "protected downstream", 0).unwrap();

    let preview = plan(&app, &alternate, false).unwrap().entries;
    assert_eq!(preview.len(), 2);
    assert!(
        preview[0].cases.passed(),
        "no cases on the upstream formula"
    );
    assert!(
        !preview[1].cases.passed(),
        "downstream case must see the candidate upstream value"
    );
    assert!(apply(&mut app, &alternate, &old_preview, false).is_err());
    assert_eq!(
        apply(&mut app, &alternate, &preview, false)
            .unwrap_err()
            .to_string(),
        t("formula_cases.failed")
    );
    assert_eq!(app.tabs[1].related_recipes[0].generation, 0);
    assert_eq!(read(&app, 1, "input result"), CellValue::Int(20));
    assert_eq!(read(&app, 0, "output"), CellValue::Int(20));
    assert!(
        plan(&app, &original, false)
            .unwrap()
            .entries
            .iter()
            .all(|e| e.cases.passed())
    );
}

#[test]
fn formula_cases_block_a_version_whose_aggregate_filter_changes() {
    let mut app = workbook();
    app.active_tab = 0;
    app.tabs[0].new_col_name = "filtered count".into();
    let mut draft = Draft {
        enabled: true,
        choice: Choice {
            reference: Some(app.tabs[2].id.0),
            source_key: Some("id".into()),
            reference_key: Some("id".into()),
            operation: Operation::Count,
            filter: Filter {
                enabled: true,
                column: Some("amount".into()),
                kind: FilterKind::Integer,
                term: "20".into(),
            },
            ..Default::default()
        },
        ..Draft::default()
    };
    draft.check(&app, false).unwrap();
    draft.apply(&mut app, false).unwrap();
    assert_eq!(read(&app, 0, "filtered count"), CellValue::Int(1));
    cases::capture_current_for_test(&mut app, "filtered count", "keep qualifying row", 0).unwrap();
    let saved = Version::from_active(&app, "original".into(), false).unwrap();
    let mut changed = saved.members[0].definition.clone();
    changed.choice.filter.term = "21".into();
    let changed = Version::make(&app, "exclude".into(), vec![changed], false).unwrap();
    let preview = plan(&app, &changed, false).unwrap().entries;
    assert!(!preview[0].cases.passed());
    assert_eq!(
        apply(&mut app, &changed, &preview, false)
            .unwrap_err()
            .to_string(),
        t("formula_cases.failed")
    );
    assert_eq!(read(&app, 0, "filtered count"), CellValue::Int(1));
}
