use super::*;
use dbmaster::data::{CellValue, ColumnInfo};

/// One Ctrl+Z takes the whole formula column back, not one cell of it.
#[test]
fn a_formula_column_is_one_undo_step() {
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let tab = &mut app.tabs[0];
    tab.table.columns = ["a", "b"]
        .map(|n| ColumnInfo {
            name: n.into(),
            data_type: "Int64".into(),
        })
        .to_vec();
    tab.table.rows = (1..=3)
        .map(|i| vec![CellValue::Int(i), CellValue::Int(10 * i)])
        .collect();
    tab.new_col_name = "sum".into();
    tab.new_col_type = "Int64".into();
    tab.new_col_formula = "=A1+B1".into();
    tab.insert_col_at = None;

    add_formula_column(&mut app);
    let table = &app.tabs[0].table;
    assert_eq!(table.columns[2].name, "sum");
    assert_eq!(table.get(2, 2), Some(&CellValue::Int(33)));

    app.tabs[0].table.undo();
    assert_eq!(app.tabs[0].table.col_count(), 2);
}

fn workbook_app() -> OctaApp {
    OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    )
}

#[test]
fn fill_moves_relative_but_not_anchored_ranges_or_columns() {
    let template = FormulaRows::new("SUM($A$1:$A1; B$2; $AA2)+ROUND(1.25,2)");
    let mut buffer = String::new();
    assert_eq!(
        template.at(7, &mut buffer),
        Some("SUM($A$1:$A8; B$2; $AA9)+ROUND(1.25,2)")
    );
    assert_eq!(
        template.at(8, &mut buffer),
        Some("SUM($A$1:$A9; B$2; $AA10)+ROUND(1.25,2)")
    );
    assert_eq!(
        FormulaRows::new("A0+$B$1").at(2, &mut buffer),
        Some("A0+$B$1")
    );
    let max = format!("A{}", usize::MAX);
    assert_eq!(FormulaRows::new(&max).at(1, &mut buffer), None);
}

#[test]
fn anchored_formula_column_reads_original_positions_and_edits_then_survives_xlsx_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tax.csv");
    std::fs::write(&path, "qty,price,tax\n2,10,0.2\n5,20,0.99\n3,2.5,0.5\n").unwrap();
    let mut app = workbook_app();
    app.load_file(path);
    let active = app.active_tab;
    let tab = &mut app.tabs[active];
    tab.table.set(0, 2, CellValue::Float(0.25));
    tab.new_col_name = "gross".into();
    tab.new_col_type = "Float64".into();
    tab.new_col_formula = "=ROUND($A1*B1*(1+$C$1),2)".into();
    tab.insert_col_at = Some(0);
    let undo_before = tab.table.undo_stack.len();

    add_formula_column(&mut app);
    let table = &mut app.tabs[active].table;
    assert_eq!(table.undo_stack.len(), undo_before + 1);
    assert_eq!(
        table
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["gross", "qty", "price", "tax"]
    );
    for (row, value) in [
        CellValue::Int(25),
        CellValue::Int(125),
        CellValue::Float(9.38),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(table.get(row, 0), Some(&value));
    }
    assert!(table.undo());
    assert_eq!(table.col_count(), 3);
    assert_eq!(table.get(0, 2), Some(&CellValue::Float(0.25)));
    assert!(table.redo());

    use dbmaster::formats::{FormatReader, excel_reader::ExcelReader};
    let output = dir.path().join("gross.xlsx");
    ExcelReader.write_file(&output, table).unwrap();
    let reopened = ExcelReader.read_file(&output).unwrap();
    assert_eq!(reopened.columns[0].name, "gross");
    for (row, value) in [25.0, 125.0, 9.38].into_iter().enumerate() {
        let reopened = match reopened.get(row, 0) {
            Some(CellValue::Int(n)) => *n as f64,
            Some(CellValue::Float(n)) => *n,
            other => panic!("expected a numeric XLSX cell at row {row}, got {other:?}"),
        };
        assert_eq!(reopened, value);
    }
    assert!(reopened.formulas.is_empty());
}

#[test]
fn anchored_range_builds_a_running_total() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table.columns.push(ColumnInfo {
        name: "revenue".into(),
        data_type: "Int64".into(),
    });
    tab.table.rows = [12, 8, -5].map(|n| vec![CellValue::Int(n)]).to_vec();
    tab.new_col_name = "running".into();
    tab.new_col_formula = "=SUM(A$1:A1)".into();
    add_formula_column(&mut app);
    let table = &app.tabs[0].table;
    for (row, expected) in [12, 20, 15].into_iter().enumerate() {
        assert_eq!(table.get(row, 1), Some(&CellValue::Int(expected)));
    }
}

#[test]
fn relative_row_zero_does_not_turn_into_a_valid_reference_later_in_fill() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table.columns.push(ColumnInfo {
        name: "qty".into(),
        data_type: "Int64".into(),
    });
    tab.table.rows = [1, 2, 3].map(|n| vec![CellValue::Int(n)]).to_vec();
    tab.new_col_name = "invalid".into();
    tab.new_col_formula = "=A0+100".into();
    add_formula_column(&mut app);
    let tab = &app.tabs[0];
    assert!((0..3).all(|row| tab.table.get(row, 1) == Some(&CellValue::Null)));
    assert!(tab.parse_error_banner.as_deref().unwrap().contains("3/3"));
}

#[test]
fn fill_diagnostics_name_the_source_column_even_when_output_is_inserted_first() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table.columns.push(ColumnInfo {
        name: "source price".into(),
        data_type: "Float64".into(),
    });
    tab.table.rows = vec![
        vec![CellValue::String("not numeric".into())],
        vec![CellValue::Int(12)],
    ];
    tab.new_col_name = "gross".into();
    tab.new_col_formula = "=A1+1".into();
    tab.insert_col_at = Some(0);
    add_formula_column(&mut app);
    let tab = &app.tabs[0];
    assert_eq!(tab.table.get(0, 0), Some(&CellValue::Null));
    assert_eq!(tab.table.get(1, 0), Some(&CellValue::Int(13)));
    let banner = tab.parse_error_banner.as_deref().unwrap();
    assert!(
        banner.contains("1/2") && banner.contains("source price") && banner.contains("not numeric")
    );
}

#[test]
fn calculated_column_does_not_write_if_read_only_changes_while_dialog_is_open() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.show_add_column_dialog = true;
    tab.new_col_name = "not written".into();
    tab.new_col_formula = "=ROUND($A$1,2)".into();
    let before = tab.table.col_count();
    app.readonly_mode = true;
    add_formula_column(&mut app);
    assert_eq!(app.tabs[0].table.col_count(), before);
    assert!(app.tabs[0].table.undo_stack.is_empty());
}

fn numeric_grid(cells: impl IntoIterator<Item = CellValue>) -> data::DataTable {
    data::DataTable {
        columns: vec![ColumnInfo {
            name: "amount".into(),
            data_type: "Float64".into(),
        }],
        rows: cells.into_iter().map(|cell| vec![cell]).collect(),
        ..data::DataTable::empty()
    }
}

#[test]
fn prefix_sum_matches_original_order_and_coercion() {
    let mut table = numeric_grid([
        CellValue::Float(1e16),
        CellValue::Float(1.0),
        CellValue::Float(-1e16),
        CellValue::String(" 12.5 ".into()),
        CellValue::Null,
        CellValue::Bool(true),
        CellValue::String("not a number".into()),
        CellValue::Float(-2.5),
        CellValue::Float(f64::INFINITY),
        CellValue::Float(f64::NEG_INFINITY),
        CellValue::Int(20),
    ]);
    table.set(6, 0, CellValue::String(" -4.25 ".into()));
    for formula in [
        "SUM(A$1:A1)",
        "summe ( $a4 : $A$2 )",
        "SUM(A$2:A100)",
        "SUM(A$20:A20)",
        "SUM(AAA$1:AAA1)",
        &format!("SUM(A$1:A{})", usize::MAX),
    ] {
        let actual = fill_running_aggregate(formula, &table).unwrap();
        let (baseline, bad) = fill_formula_template(formula, &table);
        assert!(bad.is_none());
        assert_eq!(actual.len(), baseline.len(), "{formula}");
        for ((row, value), (baseline_row, expected)) in actual.into_iter().zip(baseline) {
            assert_eq!(row, baseline_row);
            assert!(
                value.to_bits() == expected.to_bits() || value.is_nan() && expected.is_nan(),
                "{formula} at row {row}: {value:?}, expected {expected:?}"
            );
        }
    }
}

#[test]
fn prefix_sum_falls_back_for_unrelated_or_malformed_formulas() {
    let table = numeric_grid([CellValue::Int(1), CellValue::Int(2), CellValue::Int(3)]);
    for formula in [
        "SUM(A1:A2)",
        "SUM(A$1:A$3)",
        "SUM(A$2:A1)",
        "SUM(A$1:B1)",
        "SUM(A$1:A1,5)",
        "SUM(A$1:A1)+1",
        "MEDIAN(A$1:A1)",
        "COUNTBLANK(A$1:A1, A1)",
        "AVERAGE(A$2:A1)",
        "COUNTA(A$1:B1)",
        "ANZAHL2(A$1:A1)+1",
        "SUM(A$0:A1)",
        "SUM(A$$1:A1)",
        "SUM(A$1:A 1)",
        "SUM(\u{00a0}A$1:A1)",
        "SUM(XXXXXXXXXXXXXXXXXXXXXX$1:XXXXXXXXXXXXXXXXXXXXXX1)",
    ] {
        assert!(
            fill_running_aggregate(formula, &table).is_none(),
            "{formula}"
        );
    }

    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = table;
    tab.new_col_name = "sum plus one".into();
    tab.new_col_formula = "=SUM(A$1:A1)+1".into();
    add_formula_column(&mut app);
    for (row, expected) in [2, 4, 7].into_iter().enumerate() {
        assert_eq!(
            app.tabs[0].table.get(row, 1),
            Some(&CellValue::Int(expected))
        );
    }
}

#[test]
fn prefix_sum_fills_fifty_thousand_rows_as_one_undo_step() {
    const ROWS: usize = 50_000;
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = numeric_grid((1..=ROWS as i64).map(CellValue::Int));
    tab.new_col_name = "running sum".into();
    tab.new_col_formula = "=SUM(A$1:A1)".into();
    tab.insert_col_at = Some(0);
    let start = std::time::Instant::now();
    add_formula_column(&mut app);
    println!(
        "actual_fill_rows={ROWS} elapsed_us={}",
        start.elapsed().as_micros()
    );
    let table = &mut app.tabs[0].table;
    for row in [0, 1, 99, 999, ROWS - 1] {
        let n = row as i64 + 1;
        assert_eq!(table.get(row, 0), Some(&CellValue::Int(n * (n + 1) / 2)));
        assert_eq!(table.get(row, 1), Some(&CellValue::Int(n)));
    }
    assert_eq!(table.undo_stack.len(), 1);
    assert!(table.undo());
    assert_eq!(table.col_count(), 1);
    assert_eq!(table.get(ROWS - 1, 0), Some(&CellValue::Int(ROWS as i64)));
}

#[test]
fn prefix_sum_performance_fixture_matches_every_baseline_row() {
    const ROWS: usize = 4_000;
    let table = numeric_grid((0..ROWS as i64).map(|n| CellValue::Int(n % 23 - 11)));
    let formula = "SUM(A$1:A1)";
    // Alternating runs on the exact same input. Timings are observations,
    // not machine-dependent assertions; correctness is checked on every row.
    let mut old_times = [0; 3];
    let mut new_times = [0; 3];
    for i in 0..3 {
        let baseline = || {
            let start = std::time::Instant::now();
            let result = fill_formula_template(formula, &table).0;
            (result, start.elapsed().as_nanos())
        };
        let optimized = || {
            let start = std::time::Instant::now();
            let result = fill_running_aggregate(formula, &table).unwrap();
            (result, start.elapsed().as_nanos())
        };
        let ((old, old_ns), (new, new_ns)) = if i % 2 == 0 {
            (baseline(), optimized())
        } else {
            let candidate = optimized();
            (baseline(), candidate)
        };
        assert_eq!(new, old);
        assert_eq!(new.len(), ROWS);
        old_times[i] = old_ns;
        new_times[i] = new_ns;
    }
    old_times.sort_unstable();
    new_times.sort_unstable();
    println!(
        "running_sum_bench rows={ROWS} baseline_ns={} incremental_ns={} samples=3",
        old_times[1], new_times[1]
    );
}

#[test]
fn running_counts_preserve_empty_text_edits_and_incomplete_rows() {
    let mut table = numeric_grid([
        CellValue::Null,
        CellValue::String("".into()),
        CellValue::Int(0),
        CellValue::Bool(false),
        CellValue::String(" ".into()),
        CellValue::Date("2024-04-01".into()),
        CellValue::String(" 12.5 ".into()),
        CellValue::Float(f64::NAN),
    ]);
    table.set(4, 0, CellValue::Null);
    table.rows.push(Vec::new());
    for (formula, last) in [
        ("COUNT(A$1:A1)", 3.0),
        ("ANZAHL(A$1:A1)", 3.0),
        ("COUNTA(A$1:A1)", 6.0),
        ("ANZAHL2(A$1:A1)", 6.0),
        ("COUNTBLANK(A$1:A1)", 4.0),
        ("ANZAHLLEEREZELLEN ($a1 : A$1)", 4.0),
        ("COUNTBLANK(A$1:A9000000)", 4.0),
        ("COUNTA(A$9000000:A9000000)", 0.0),
        ("COUNTBLANK(AAA$1:AAA1)", 0.0),
    ] {
        let candidate = fill_running_aggregate(formula, &table).unwrap();
        let (expected, bad) = fill_formula_template(formula, &table);
        assert!(bad.is_none());
        assert_eq!(candidate, expected, "{formula}");
        assert_eq!(candidate.last(), Some(&(8, last)), "{formula}");
    }
}

#[test]
fn indexed_rank_fill_matches_the_scalar_evaluator_and_keeps_diagnostics() {
    let mut table = numeric_grid([
        CellValue::Int(90),
        CellValue::String(" 75 ".into()),
        CellValue::Float(75.0),
        CellValue::Null,
        CellValue::String("pending".into()),
        CellValue::Float(-0.0),
        CellValue::Float(f64::INFINITY),
    ]);
    table.set(0, 0, CellValue::Int(80));
    for formula in [
        "RANK.EQ(A1,$A$1:$A$2000000)",
        " RANG.MITTELW ( $a1 ; A$7:$A$1 ; +1 ) ",
        "RANG(a1;A$2:A$2;0)",
        "RANK.AVG(A4,A$1:A$6)",
        "RANK.EQ(A1,AA$1:AA$20)",
    ] {
        let (normal, normal_bad) = fill_shifted_template(
            &FormulaRows::new(formula),
            &table,
            &[],
            data::evaluate_formula_with_diagnostics,
        );
        let (indexed, indexed_bad) = formula_rank_fill::fill(formula, &table).unwrap();
        assert_eq!(indexed, normal, "{formula}");
        let cell = |bad: Option<data::FormulaBadCell>| bad.map(|b| (b.row, b.col, b.content));
        assert_eq!(cell(indexed_bad), cell(normal_bad), "{formula}");
    }
    for unsupported in [
        "RANK.EQ(A1,A2:A$20)",
        "RANK.AVG(A1,A$1:B$20)",
        "RANK.EQ(A1,A$1:A$20,IF(1,1,0))",
        "RANK.EQ(A1+B1,A$1:A$20)",
        "RANK.EQ($A$1,A$1:A$20)",
        "RANK.EQ(A1,A$1:A$20,)",
    ] {
        assert!(
            formula_rank_fill::fill(unsupported, &table).is_none(),
            "{unsupported}"
        );
    }
}

#[test]
fn indexed_rank_fill_handles_a_full_column_of_distinct_values() {
    let count = 20_000;
    let table = numeric_grid((0..count).rev().map(|n| CellValue::Int(n as i64)));
    let (values, bad) = formula_rank_fill::fill("RANK.EQ(A1,$A$1:$A$999999)", &table).unwrap();
    assert!(bad.is_none());
    assert_eq!(values.len(), count);
    assert!(
        values
            .iter()
            .enumerate()
            .all(|(i, row)| *row == (i, (i + 1) as f64))
    );
}

#[test]
fn indexed_rank_column_preview_and_xlsx_export_agree_and_undo_once() {
    use dbmaster::formats::{FormatReader, excel_reader::ExcelReader};
    let dir = tempfile::tempdir().unwrap();
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = numeric_grid([90, 75, 75, 60].map(CellValue::Int));
    tab.new_col_name = "Average rank".into();
    tab.new_col_formula = "=RANG.MITTELW(A1;$A$1:$A$4)".into();
    tab.insert_col_at = Some(0);
    let preview = FormulaPreview::read(&tab.new_col_formula, &tab.table).unwrap();
    assert_eq!(preview.values, [Some(1.0), Some(2.5), Some(2.5)]);
    let undo_count = tab.table.undo_stack.len();
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    assert_eq!(tab.table.undo_stack.len(), undo_count + 1);
    let path = dir.path().join("average-rank.xlsx");
    ExcelReader.write_file(&path, &tab.table).unwrap();
    let exported = ExcelReader.read_file(&path).unwrap();
    for (r, expected) in [1.0, 2.5, 2.5, 4.0].into_iter().enumerate() {
        assert_eq!(exported.get(r, 0), Some(&CellValue::Float(expected)));
    }
    assert!(tab.table.undo());
    assert_eq!(tab.table.col_count(), 1);
    assert_eq!(tab.table.get(0, 0), Some(&CellValue::Int(90)));
}

#[test]
fn running_means_start_at_the_first_number_and_preserve_sum_order() {
    let mut table = numeric_grid([
        CellValue::Null,
        CellValue::Bool(true),
        CellValue::String("not yet recorded".into()),
        CellValue::Float(1e16),
        CellValue::Float(1.0),
        CellValue::Float(-1e16),
        CellValue::String(" 4.5 ".into()),
        CellValue::Float(f64::INFINITY),
        CellValue::Float(f64::NEG_INFINITY),
        CellValue::Float(-0.0),
    ]);
    table.set(6, 0, CellValue::String(" 5.25 ".into()));
    for (formula, first) in [
        ("AVERAGE(A$1:A1)", Some(3)),
        ("MITTELWERT ( A3 : $A$2 )", Some(1)),
        ("AVERAGE(A$1:A99999999)", Some(0)),
        ("AVERAGE(A$20:A20)", None),
        ("AVERAGE(XXX$1:XXX1)", None),
    ] {
        let actual = fill_running_aggregate(formula, &table).unwrap();
        let (normal, bad) = fill_formula_template(formula, &table);
        assert!(bad.is_none());
        assert_eq!(actual.first().map(|(row, _)| *row), first);
        assert_eq!(actual.len(), normal.len(), "{formula}");
        for ((r, value), (expected_row, expected)) in actual.into_iter().zip(normal) {
            assert_eq!(r, expected_row);
            assert!(
                value.to_bits() == expected.to_bits() || value.is_nan() && expected.is_nan(),
                "{formula} row {r}: received {value}, expected {expected}"
            );
        }
    }
}

#[test]
fn running_blank_column_exports_as_numbers_and_is_one_undo_step() {
    use dbmaster::formats::{FormatReader, csv_reader::CsvReader, excel_reader::ExcelReader};
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("complete-invoices.csv");
    std::fs::write(
        &input,
        "invoice,approval\nINV-1,\nINV-2,false\nINV-3,paid\nINV-4,\n",
    )
    .unwrap();
    let table = CsvReader.read_file(&input).unwrap();
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = table;
    tab.new_col_name = "Missing approvals so far".into();
    tab.new_col_formula = "=COUNTBLANK(B$1:B1)".into();
    tab.insert_col_at = Some(0);
    add_formula_column(&mut app);
    let table = &mut app.tabs[0].table;
    let values = [1, 1, 1, 2];
    for (row, expected) in values.into_iter().enumerate() {
        assert_eq!(table.get(row, 0), Some(&CellValue::Int(expected)));
    }
    let export = dir.path().join("approval-check.xlsx");
    ExcelReader.write_file(&export, table).unwrap();
    let report = ExcelReader.read_file(&export).unwrap();
    assert_eq!(report.columns[0].name, "Missing approvals so far");
    for (row, expected) in values.into_iter().enumerate() {
        assert_eq!(
            data::evaluate_formula(&format!("A{}", row + 1), &report),
            Some(expected as f64)
        );
    }
    assert_eq!(table.undo_stack.len(), 1);
    assert!(table.undo());
    assert_eq!(table.col_count(), 2);
    assert_eq!(table.get(1, 1), Some(&CellValue::Bool(false)));
}

#[test]
fn running_blank_benchmark_agrees_with_full_receipt_counts() {
    const ROWS: usize = 4_000;
    let mut table = numeric_grid((0..ROWS).map(|i| {
        if i % 9 == 0 {
            CellValue::Null
        } else if i % 11 == 0 {
            CellValue::String("".into())
        } else {
            CellValue::String(format!("INV-{i}"))
        }
    }));
    table.set(0, 0, CellValue::String("INV-0".into()));
    let mut count = 0usize;
    let expected: Vec<_> = (0..ROWS)
        .map(|i| {
            count += usize::from(i != 0 && (i % 9 == 0 || i % 11 == 0));
            (i, count as f64)
        })
        .collect();
    let formula = "COUNTBLANK(A$1:A1)";
    let uncached = || {
        let now = std::time::Instant::now();
        let (value, bad) = fill_formula_template(formula, &table);
        let time = now.elapsed().as_nanos();
        assert!(bad.is_none());
        (value, time)
    };
    let incremental = || {
        let now = std::time::Instant::now();
        let value = fill_running_aggregate(formula, &table).unwrap();
        (value, now.elapsed().as_nanos())
    };
    let (mut baseline, mut candidate) = ([0; 3], [0; 3]);
    for i in 0..3 {
        let ((from_scratch, base_time), (running, running_time)) = if i % 2 == 0 {
            (uncached(), incremental())
        } else {
            let running = incremental();
            (uncached(), running)
        };
        assert_eq!(from_scratch, expected);
        assert_eq!(running, expected);
        baseline[i] = base_time;
        candidate[i] = running_time;
    }
    baseline.sort_unstable();
    candidate.sort_unstable();
    println!(
        "running_blank_bench rows={ROWS} baseline_ns={} incremental_ns={} samples=3",
        baseline[1], candidate[1]
    );
}

#[test]
fn conditional_fill_shifts_cell_references_but_not_quoted_identifiers() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table.columns = ["code", "amount"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    tab.table.rows = [("A1\"B9", 10), ("A2\"B10", 20), ("A1\"B9", 5)]
        .into_iter()
        .map(|(code, amount)| vec![CellValue::String(code.into()), CellValue::Int(amount)])
        .collect();
    tab.new_col_name = "amount plus matching total".into();
    tab.new_col_formula = r#"=SUMIF($A$1:$A$3,"A1""B9",$B$1:$B$3)+B1"#.into();
    add_formula_column(&mut app);
    let table = &app.tabs[0].table;
    for (row, expected) in [25, 35, 20].into_iter().enumerate() {
        assert_eq!(table.get(row, 2), Some(&CellValue::Int(expected)));
    }
}

#[test]
fn iferror_column_keeps_fixed_discount_and_ignores_the_unselected_branch() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table.columns = ["region", "amount", "qty", "discount"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    tab.table.rows = vec![
        vec![
            CellValue::String("West".into()),
            CellValue::Int(30),
            CellValue::Int(3),
            CellValue::Float(0.5),
        ],
        vec![
            CellValue::String("East".into()),
            CellValue::String("not numeric".into()),
            CellValue::Int(0),
            CellValue::Null,
        ],
        vec![
            CellValue::String("West".into()),
            CellValue::Int(18),
            CellValue::Int(0),
            CellValue::Null,
        ],
    ];
    tab.new_col_name = "discount per item".into();
    tab.new_col_formula = r#"=IFERROR(IF(A1="West",B1/C1*$D$1,0),-1)"#.into();
    tab.insert_col_at = Some(0);
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    for (row, expected) in [5, 0, -1].into_iter().enumerate() {
        assert_eq!(tab.table.get(row, 0), Some(&CellValue::Int(expected)));
    }
    assert!(tab.parse_error_banner.is_none());
    assert!(tab.table.undo());
    assert_eq!(tab.table.col_count(), 4);
}

#[test]
fn multi_criteria_column_respects_fixed_and_shifted_references() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table.columns = ["region", "status", "amount", "minimum"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    tab.table.rows = [
        ("West", "Paid", 40, CellValue::Int(10)),
        ("West", "Paid", 5, CellValue::Int(100)),
        ("East", "Paid", 20, CellValue::Null),
        ("East", "Pending", 100, CellValue::Null),
    ]
    .into_iter()
    .map(|(region, status, amount, minimum)| {
        vec![
            CellValue::String(region.into()),
            CellValue::String(status.into()),
            CellValue::Int(amount),
            minimum,
        ]
    })
    .collect();
    tab.insert_col_at = Some(0);
    tab.new_col_name = "paid for this region".into();
    tab.new_col_formula =
        r#"=SUMIFS($C$1:$C$4,$A$1:$A$4,A1,$B$1:$B$4,"Paid",$C$1:$C$4,">="&$D$1)"#.into();
    add_formula_column(&mut app);
    let table = &mut app.tabs[0].table;
    for (r, expected) in [40, 40, 20, 20].into_iter().enumerate() {
        assert_eq!(table.get(r, 0), Some(&CellValue::Int(expected)));
    }
    assert!(table.undo());
    assert_eq!(table.col_count(), 4);
    assert_eq!(table.get(0, 0), Some(&CellValue::String("West".into())));
}

#[test]
fn lookup_column_keeps_catalog_fixed_and_shifts_the_requested_sku() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table.columns = ["sku", "price", "request"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    tab.table.rows = [
        ("bolt", 10, "nut"),
        ("bolt", 15, "BOLT"),
        ("nut", 20, "missing"),
    ]
    .into_iter()
    .map(|(sku, price, request)| {
        vec![
            CellValue::String(sku.into()),
            CellValue::Int(price),
            CellValue::String(request.into()),
        ]
    })
    .collect();
    tab.insert_col_at = Some(0);
    tab.new_col_name = "price from catalog".into();
    tab.new_col_formula = "=XLOOKUP(C1,$A$1:$A$3,$B$1:$B$3,-1,0,-1)".into();
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    for (row, expected) in [20, 15, -1].into_iter().enumerate() {
        assert_eq!(tab.table.get(row, 0), Some(&CellValue::Int(expected)));
    }
    assert!(tab.parse_error_banner.is_none());
    assert!(tab.table.undo());
    assert_eq!(tab.table.col_count(), 3);
    assert_eq!(tab.table.get(0, 0), Some(&CellValue::String("bolt".into())));
}

#[test]
fn lookup_fill_cache_only_admits_a_single_relative_lookup_key() {
    for (source, expected) in [
        ("XLOOKUP($AA002; $A$1:$A$6; $B$1:$B$6; -1)", Some((2, 26))),
        ("xvergleich(b1,$A$1:$A$6,, -1)", Some((1, 1))),
        ("VERGLEICH(C1;$A$1:$A$9;0)", Some((1, 2))),
        ("SVERWEIS(C1;$A$1:$B$9;2;FALSCH)", Some((1, 2))),
        ("HLOOKUP(D1,$A$1:$C$2,2,FALSE)", Some((1, 3))),
        ("WVERWEIS(A1,B$1:$D2,2)", None),
        (
            r#"XLOOKUP(D1,$A$1:$A$6,$B$1:$B$6,IF("A1""(test)"="x",5,-1))"#,
            Some((1, 3)),
        ),
        ("XLOOKUP(D1,$A$1:$A$6,$B$1:$B$6)+ABS(2)", None),
        ("XLOOKUP(D1,$A$1:$A$6,$B$1:$B$6)+2", None),
        ("XLOOKUP(D1,$A$1:$A$6,$B$1:$B$6,E1)", None),
        ("XLOOKUP(D1,A$1:A6,$B$1:$B$6)", None),
        ("XLOOKUP($D$1,$A$1:$A$6,$B$1:$B$6)", None),
        ("XLOOKUP(D1+0,$A$1:$A$6,$B$1:$B$6)", None),
        ("SUM(D1,$A$1,$B$1)", None),
        ("XLOOKUP_FAKE(D1,$A$1:$A$6,$B$1:$B$6)", None),
        ("IF(TRUE,XLOOKUP(D1,$A$1:$A$6,$B$1:$B$6),-1)", None),
        (r#"XLOOKUP("D1",A1:$A$6,$B$1:$B$6)"#, None),
    ] {
        assert_eq!(
            FormulaRows::new(source).memo_inputs(),
            expected.map(|key| vec![key]),
            "{source}"
        );
    }

    // The last representable 1-based reference is valid but out of bounds.
    // On the following row the shift overflows; a cached blank must not
    // turn the unrepresentable reference into another value.
    let table = numeric_grid([CellValue::Null, CellValue::Null]);
    let formula = format!("XLOOKUP(A{},$A$1:$A$2,$A$1:$A$2,-1)", usize::MAX);
    let values = fill_formula_template(&formula, &table).0;
    assert_eq!(values, vec![(0, 0.0)]);
}

#[test]
fn classic_lookup_fill_reuses_fixed_catalogs_without_moving_them() {
    use data::CellValue::{Int, String as Text};
    let table = data::DataTable {
        columns: ["sku", "price", "order"]
            .map(|name| data::ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .to_vec(),
        rows: vec![
            vec![Text("nuts".into()), Int(25), Text("bolt".into())],
            vec![Text("bolt".into()), Int(40), Text("nuts".into())],
            vec![Text("bolt".into()), Int(65), Text("bolt".into())],
            vec![Text("nut".into()), Int(90), Text("missing".into())],
        ],
        ..data::DataTable::empty()
    };
    let (values, _) = fill_formula_template("VLOOKUP(C1,$A$1:$B$4,2,FALSE)", &table);
    assert_eq!(values, vec![(0, 40.0), (1, 25.0), (2, 40.0)]);
    let (positions, _) = fill_formula_template("MATCH(C1,$A$1:$A$4,0)", &table);
    assert_eq!(positions, vec![(0, 2.0), (1, 1.0), (2, 2.0)]);
}

#[test]
fn shift_report_fills_overnight_hours_and_can_be_undone() {
    use data::CellValue::Time;
    use data::times::parse_time;
    let time = |s| Time(parse_time(s).unwrap());
    let mut app = workbook_app();
    let rows = vec![
        vec![time("22:30"), time("06:15")],
        vec![time("09:00"), time("17:00")],
        vec![time("12:00"), time("12:00")],
    ];
    app.tabs[0].table = data::DataTable {
        columns: ["Start", "Finish"]
            .map(|name| data::ColumnInfo {
                name: name.into(),
                data_type: "Time64(Microsecond)".into(),
            })
            .to_vec(),
        rows: rows.clone(),
        ..data::DataTable::empty()
    };
    app.tabs[0].new_col_name = "Hours".into();
    app.tabs[0].new_col_formula = "=24*REST(ZEITWERT(B1)-ZEITWERT(A1);1)".into();
    add_formula_column(&mut app);
    let table = &mut app.tabs[0].table;
    assert_eq!(table.col_count(), 3);
    for (formula, expected) in [("C1", 7.75), ("C2", 8.0), ("C3", 0.0)] {
        let hours = data::evaluate_formula(formula, table).unwrap();
        assert!((hours - expected).abs() < 1e-12, "{formula}: {hours}");
    }
    assert_eq!(table.undo_stack.len(), 1);
    table.undo();
    assert_eq!(table.col_count(), 2);
    assert_eq!(table.rows, rows);
}

#[test]
fn german_counta_fills_relative_rows_without_shifting_its_function_name() {
    use data::CellValue::{Bool, Int, Null, String as Text};
    let mut app = workbook_app();
    app.tabs[0].table = data::DataTable {
        columns: ["ID", "approval", "receipt"]
            .map(|name| data::ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .to_vec(),
        rows: vec![
            vec![Int(1), Null, Text("".into())],
            vec![Int(2), Bool(false), Int(0)],
            vec![Int(3), Null, Null],
        ],
        ..data::DataTable::empty()
    };
    let formula = "AnZaHl2 (B1:C1)";
    let mut shifted = String::new();
    assert_eq!(
        FormulaRows::new(formula).at(2, &mut shifted),
        Some("AnZaHl2 (B3:C3)")
    );
    assert_eq!(
        FormulaRows::new("ANZAHL2+$ANZAHL2").at(2, &mut shifted),
        Some("ANZAHL4+$ANZAHL4")
    );
    app.tabs[0].new_col_name = "Recorded".into();
    app.tabs[0].new_col_formula = format!("={formula}");
    add_formula_column(&mut app);
    let table = &mut app.tabs[0].table;
    assert_eq!(table.col_count(), 4);
    assert_eq!(table.get(0, 3), Some(&Int(1)));
    assert_eq!(table.get(1, 3), Some(&Int(2)));
    assert_eq!(table.get(2, 3), Some(&Int(0)));
    assert_eq!(table.undo_stack.len(), 1);
    table.undo();
    assert_eq!(table.col_count(), 3);
}

#[test]
fn intl_workday_formulas_shift_dates_but_keep_the_holiday_list_fixed() {
    use data::CellValue::{Date, Null};
    let table = data::DataTable {
        columns: ["start", "finish", "holiday"]
            .map(|name| data::ColumnInfo {
                name: name.into(),
                data_type: "Date32".into(),
            })
            .to_vec(),
        rows: vec![
            vec![
                Date("2024-03-08".into()),
                Date("2024-03-10".into()),
                Date("2024-03-11".into()),
            ],
            vec![Date("2024-03-10".into()), Date("2024-03-12".into()), Null],
        ],
        ..data::DataTable::empty()
    };
    let (days, bad) =
        fill_formula_template(r#"NETWORKDAYS.INTL(A1,B1,"0000110",$C$1:$C$2)"#, &table);
    assert!(bad.is_none());
    assert_eq!(days, vec![(0, 1.0), (1, 2.0)]);
    let (deadline, bad) = fill_formula_template(r#"DAY(WORKDAY.INTL(A1,1,7,$C$1:$C$2))"#, &table);
    assert!(bad.is_none());
    assert_eq!(deadline, vec![(0, 10.0), (1, 12.0)]);
}

#[test]
fn lookup_fill_cache_preserves_types_fallback_and_diagnostics() {
    use data::CellValue::{Bool, Int, Null, String as Text};
    let text = |s: &str| Text(s.into());
    let mut table = data::DataTable {
        columns: ["sku", "price", "fixed default", "request"]
            .map(|name| data::ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .to_vec(),
        rows: vec![
            vec![Int(7), Int(70), text("error"), Int(7)],
            vec![text("7"), Int(71), Null, text("7")],
            vec![Bool(true), Int(72), Null, Bool(true)],
            vec![Null, Int(73), Null, Null],
            vec![text("broken"), text("bad price"), Null, text("broken")],
            vec![text("unused"), Int(20), Null, text("miss")],
            vec![Null, Null, Null, text("miss")],
            vec![Null, Null, Null, text("broken")],
            vec![Null, Null, Null, Int(7)],
        ],
        ..data::DataTable::empty()
    };
    let source = "XLOOKUP($D1,$A$1:$A$6,$B$1:$B$6,IFERROR($C$1+1,99))";
    let template = FormulaRows::new(source);
    let expected = vec![
        (0, 70.),
        (1, 71.),
        (2, 72.),
        (3, 73.),
        (5, 99.),
        (6, 99.),
        (8, 70.),
    ];
    let optimized = fill_formula_template(source, &table);
    let normal = fill_shifted_template(
        &template,
        &table,
        &[],
        data::evaluate_formula_with_diagnostics,
    );
    assert_eq!(optimized.0, expected);
    assert_eq!(optimized.0, normal.0);
    let optimized_bad = optimized.1.unwrap();
    let normal_bad = normal.1.unwrap();
    assert_eq!(
        (
            optimized_bad.row,
            optimized_bad.col,
            optimized_bad.content.as_str()
        ),
        (4, 1, "bad price")
    );
    assert_eq!(
        (optimized_bad.row, optimized_bad.col, optimized_bad.content),
        (normal_bad.row, normal_bad.col, normal_bad.content)
    );

    table.set(0, 1, Int(107));
    table.set(6, 3, Bool(true));
    let reloaded = fill_formula_template(source, &table).0;
    assert_eq!(
        reloaded,
        vec![
            (0, 107.),
            (1, 71.),
            (2, 72.),
            (3, 73.),
            (5, 99.),
            (6, 72.),
            (8, 107.)
        ]
    );
}

#[test]
fn lookup_fill_performance_matches_every_reference_row() {
    use data::CellValue;
    const ROWS: usize = 16_000;
    const CATALOG: usize = 1_536;
    const REQUEST_KEYS: usize = 97;
    let table = data::DataTable {
        columns: ["catalog SKU", "price cents", "request SKU"]
            .map(|name| data::ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .to_vec(),
        rows: (0..ROWS)
            .map(|i| {
                let key = i % REQUEST_KEYS;
                let catalog_key = CATALOG - 1 - key * 11;
                vec![
                    if i < CATALOG {
                        CellValue::String(format!("SKU-{i:04}"))
                    } else {
                        CellValue::Null
                    },
                    CellValue::Int((i * 3) as i64),
                    CellValue::String(if key + 1 == REQUEST_KEYS {
                        "missing".into()
                    } else {
                        format!("SKU-{catalog_key:04}")
                    }),
                ]
            })
            .collect(),
        ..data::DataTable::empty()
    };
    let source = "XLOOKUP(C1,$A$1:$A$1536,$B$1:$B$1536,-1)";
    let template = FormulaRows::new(source);
    let keys = template.memo_inputs().unwrap();
    assert_eq!(keys, [(1, 2)]);
    let run = |inputs: &[(usize, usize)]| {
        let mut calls = 0;
        let start = std::time::Instant::now();
        let (values, bad) = fill_shifted_template(&template, &table, inputs, |formula, table| {
            calls += 1;
            data::evaluate_formula_with_diagnostics(formula, table)
        });
        let elapsed = start.elapsed().as_nanos();
        assert!(bad.is_none());
        (values, calls, elapsed)
    };
    let mut baseline = [0; 3];
    let mut candidate = [0; 3];
    for i in 0..3 {
        let (old, new) = if i % 2 == 0 {
            (run(&[]), run(&keys))
        } else {
            let new = run(&keys);
            (run(&[]), new)
        };
        assert_eq!(old.1, ROWS);
        assert_eq!(new.1, REQUEST_KEYS);
        assert_eq!(new.0, old.0);
        assert_eq!(new.0.len(), ROWS);
        for (row, value) in new.0 {
            let key = row % REQUEST_KEYS;
            let expected = if key + 1 == REQUEST_KEYS {
                -1.0
            } else {
                ((CATALOG - 1 - key * 11) * 3) as f64
            };
            assert_eq!(value, expected, "row {row}");
        }
        baseline[i] = old.2;
        candidate[i] = new.2;
    }
    baseline.sort_unstable();
    candidate.sort_unstable();
    println!(
        "lookup_fill_bench rows={ROWS} reference_calls={ROWS} memo_calls={REQUEST_KEYS} baseline_ns={} candidate_ns={} samples=3",
        baseline[1], candidate[1]
    );
}

#[test]
fn criteria_fill_cache_proves_each_moving_argument_is_a_bare_criterion() {
    for (source, expected) in [
        ("COUNTIF($A$1:$A$20,B1)", Some(vec![(1, 1)])),
        ("SUMMEWENN($A$1:$A$20;$B3;$C$1:$C$20)", Some(vec![(3, 1)])),
        (
            r#"COUNTIFS($A$1:$A$20,B1,$B$1:$B$20,"A1,(;)",$C$1:$C$20,D1)"#,
            Some(vec![(1, 1), (1, 3)]),
        ),
        ("ZÄHLENWENNS($A$1;$B1;$C$1;D1)", Some(vec![(1, 1), (1, 3)])),
        (
            "AVERAGEIFS($D$1:$D$8,$A$1:$A$8,B1,$C$1:$C$8,D1,$E$1:$E$8,F2)",
            Some(vec![(1, 1), (1, 3), (2, 5)]),
        ),
        ("SUMIFS($D$1:$D8,$A$1:$A$8,B1,$C$1:$C$8,D1)", None),
        ("COUNTIF(A$1:A20,B1)", None),
        ("COUNTIFS($A$1:$A$20,B1+0)", None),
        ("COUNTIFS($A$1:$A$20,B1)+COUNTIF($A$1:$A$20,B1)", None),
        (r#"COUNTIFS($A$1:$A$20,">="&B1)"#, None),
        ("COUNTIF($A$1:$A$20,IF(TRUE,B1,0))", None),
    ] {
        assert_eq!(FormulaRows::new(source).memo_inputs(), expected, "{source}");
    }
}

#[test]
fn criteria_fill_cache_keeps_loaded_blanks_distinct_from_missing_rows() {
    use data::CellValue::{Bool, Int, Null, String as Text};
    let table = data::DataTable {
        columns: ["category", "amount", "criterion"]
            .map(|name| data::ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .to_vec(),
        rows: vec![
            vec![Null, Int(1), Null],
            vec![Int(0), Int(2), Null],
            vec![Text("0".into()), Int(4), Bool(false)],
            vec![Bool(false), Int(8), Int(0)],
            vec![
                Text("bad".into()),
                Text("not a number".into()),
                Text("bad".into()),
            ],
            vec![Text("other".into()), Int(16), Text("bad".into())],
        ],
        ..data::DataTable::empty()
    };
    let formula = "AVERAGEIF($A$1:$A$6,C2,$B$1:$B$6)";
    let template = FormulaRows::new(formula);
    let memo = template.memo_inputs().unwrap();
    assert_eq!(memo, [(2, 2)]);
    let run = |keys: &[(usize, usize)]| {
        let mut calls = 0;
        let (results, bad) = fill_shifted_template(&template, &table, keys, |shifted, table| {
            calls += 1;
            data::evaluate_formula_with_diagnostics(shifted, table)
        });
        assert!(bad.is_none());
        (results, calls)
    };
    let (uncached, unoptimized_calls) = run(&[]);
    let (cached, optimized_calls) = run(&memo);
    assert_eq!(uncached, [(0, 3.0), (1, 8.0), (2, 3.0)]);
    assert_eq!(cached, uncached);
    assert_eq!((unoptimized_calls, optimized_calls), (6, 5));
}

#[test]
fn criteria_fill_cache_distinguishes_typed_dates_from_equal_text() {
    use data::CellValue::{Date, DateTime, Int, String as Text};
    let table = data::DataTable {
        columns: ["source", "criterion"]
            .map(|name| data::ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .to_vec(),
        rows: vec![
            vec![Date("2024-03-15".into()), Date("2024-03-15".into())],
            vec![Int(45_366), Text("2024-03-15".into())],
            vec![Int(45_366), Date("2024-03-15".into())],
            vec![Text("2024-03-15".into()), Text("2024-03-15".into())],
            vec![
                DateTime("2024-03-15 12:00:00".into()),
                DateTime("2024-03-15 12:00:00".into()),
            ],
            vec![
                data::CellValue::Float(45_366.5),
                Text("2024-03-15 12:00:00".into()),
            ],
        ],
        ..data::DataTable::empty()
    };
    let formula = "COUNTIF($A$1:$A$6,B1)";
    let template = FormulaRows::new(formula);
    let keys = template.memo_inputs().unwrap();
    let normal = fill_shifted_template(
        &template,
        &table,
        &[],
        data::evaluate_formula_with_diagnostics,
    );
    let mut calls = 0;
    let memo = fill_shifted_template(&template, &table, &keys, |formula, table| {
        calls += 1;
        data::evaluate_formula_with_diagnostics(formula, table)
    });
    assert_eq!(
        normal.0,
        [(0, 3.0), (1, 2.0), (2, 3.0), (3, 2.0), (4, 2.0), (5, 1.0)]
    );
    assert_eq!(memo.0, normal.0);
    assert!(memo.1.is_none());
    assert!(normal.1.is_none());
    assert_eq!(calls, 4);
}

#[test]
fn criteria_fill_bench_matches_each_group_total_using_the_real_evaluator() {
    use data::CellValue::{Int, String as Text};
    const ROWS: usize = 3_000;
    const GROUPS: usize = 12;
    let mut table = data::DataTable {
        columns: ["region", "status", "amount"]
            .map(|name| data::ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .to_vec(),
        rows: (0..ROWS)
            .map(|i| {
                vec![
                    Text(["North", "South", "East", "West"][i % 4].into()),
                    Text(["Paid", "Open", "Refunded"][(i / 4) % 3].into()),
                    Int((i % 17 + 1) as i64),
                ]
            })
            .collect(),
        ..data::DataTable::empty()
    };
    table.set(23, 2, Int(200));
    let mut totals = [0.0; GROUPS];
    for row in 0..ROWS {
        let Some(Int(value)) = table.get(row, 2) else {
            panic!("missing amount")
        };
        totals[row % GROUPS] += *value as f64;
    }
    let formula = "SUMIFS($C$1:$C$3000,$A$1:$A$3000,A1,$B$1:$B$3000,B1)";
    let template = FormulaRows::new(formula);
    let keys = template.memo_inputs().unwrap();
    assert_eq!(keys, [(1, 0), (1, 1)]);
    let run = |inputs: &[(usize, usize)]| {
        let mut calls = 0;
        let start = std::time::Instant::now();
        let (results, bad) = fill_shifted_template(&template, &table, inputs, |shifted, table| {
            calls += 1;
            data::evaluate_formula_with_diagnostics(shifted, table)
        });
        let elapsed = start.elapsed().as_nanos();
        assert!(bad.is_none());
        (results, calls, elapsed)
    };
    let mut base = [0; 3];
    let mut memo = [0; 3];
    for i in 0..3 {
        let (old, new) = if i % 2 == 0 {
            (run(&[]), run(&keys))
        } else {
            let new = run(&keys);
            (run(&[]), new)
        };
        assert_eq!(old.1, ROWS);
        assert_eq!(new.1, GROUPS);
        assert_eq!(new.0, old.0);
        assert_eq!(new.0.len(), ROWS);
        for (row, value) in new.0 {
            assert_eq!(value, totals[row % GROUPS], "row {row}");
        }
        base[i] = old.2;
        memo[i] = new.2;
    }
    base.sort_unstable();
    memo.sort_unstable();
    println!(
        "criteria_fill_bench rows={ROWS} reference_calls={ROWS} memo_calls={GROUPS} baseline_ns={} candidate_ns={} samples=3",
        base[1], memo[1]
    );
}

#[test]
fn sumproduct_formula_column_uses_fixed_weights_and_shifted_prices() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table.columns = ["price", "weight"]
        .map(|name| data::ColumnInfo {
            name: name.into(),
            data_type: "Int64".into(),
        })
        .to_vec();
    tab.table.rows = [(10, 2), (20, 3), (30, 7)]
        .into_iter()
        .map(|(price, weight)| vec![data::CellValue::Int(price), data::CellValue::Int(weight)])
        .collect();
    tab.new_col_name = "weighted next two prices".into();
    tab.new_col_formula = "=SUMPRODUCT(A1:A2,$B$1:$B$2)".into();
    tab.insert_col_at = Some(0);
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    for (row, expected) in [80, 130, 60].into_iter().enumerate() {
        assert_eq!(tab.table.get(row, 0), Some(&data::CellValue::Int(expected)));
    }
    assert!(tab.parse_error_banner.is_none());
    assert!(tab.table.undo());
    assert_eq!(tab.table.col_count(), 2);
    assert_eq!(tab.table.get(2, 0), Some(&data::CellValue::Int(30)));
}

#[test]
fn scientific_formula_fill_moves_cell_addresses_but_not_exponents() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table.columns = ["price", "fee", "spare 1", "spare 2", "per-row adjustment"]
        .map(|name| data::ColumnInfo {
            name: name.into(),
            data_type: "Int64".into(),
        })
        .to_vec();
    tab.table.rows = [(100, 10, 1), (200, 30, 2), (300, 90, 3)]
        .into_iter()
        .map(|(price, fee, adjustment)| {
            vec![
                data::CellValue::Int(price),
                data::CellValue::Int(fee),
                data::CellValue::Null,
                data::CellValue::Null,
                data::CellValue::Int(adjustment),
            ]
        })
        .collect();
    let source = "ROUND(A1*(1+1e1%)+$B$1+E1+1E-1,2)";
    let template = FormulaRows::new(source);
    let mut shifted = String::new();
    assert_eq!(
        template.at(2, &mut shifted),
        Some("ROUND(A3*(1+1e1%)+$B$1+E3+1E-1,2)")
    );
    tab.new_col_name = "discounted price forecast".into();
    tab.new_col_formula = format!("={source}");
    tab.insert_col_at = Some(0);
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    for (row, expected) in [121.1, 232.1, 343.1].into_iter().enumerate() {
        assert_eq!(
            tab.table.get(row, 0),
            Some(&data::CellValue::Float(expected))
        );
    }
    assert!(tab.parse_error_banner.is_none());
    assert!(tab.table.undo());
    assert_eq!(tab.table.col_count(), 5);
    assert_eq!(tab.table.get(2, 0), Some(&data::CellValue::Int(300)));
}

#[test]
fn ifs_formula_column_combines_tests_and_keeps_threshold_anchored() {
    use data::CellValue::{Int, Null, String as Text};
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table.columns = ["order amount", "status", "minimum"]
        .map(|name| data::ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    tab.table.rows = vec![
        vec![Int(120), Text("Paid".into()), Int(100)],
        vec![Int(400), Text("Pending".into()), Null],
        vec![Int(50), Text("Refunded".into()), Null],
        vec![Int(80), Text("Paid".into()), Null],
    ];
    tab.insert_col_at = Some(0);
    tab.new_col_name = "commission tiers".into();
    tab.new_col_formula =
        r#"=WENNS(UND(A1>=$C$1;B1="Paid");A1*10%;B1="Refunded";-A1;WAHR;0)"#.into();
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    for (row, expected) in [12, 0, -50, 0].into_iter().enumerate() {
        assert_eq!(tab.table.get(row, 0), Some(&Int(expected)));
    }
    assert!(tab.parse_error_banner.is_none());
    assert!(tab.table.undo());
    assert_eq!(tab.table.col_count(), 3);
    assert_eq!(tab.table.get(0, 0), Some(&Int(120)));
}

#[test]
fn extrema_fill_reuses_only_identical_typed_clock_and_elapsed_criteria() {
    use data::CellValue::{Duration, Int, Time};
    use data::times::{NANOS_PER_DAY, parse_time};
    let evening = Time(parse_time("18:00").unwrap());
    let night = Time(parse_time("22:00").unwrap());
    let morning = Time(parse_time("06:00").unwrap());
    let long = Duration(NANOS_PER_DAY + NANOS_PER_DAY / 8);
    let short = Duration(NANOS_PER_DAY / 4);
    let rows = [
        (6, &evening, &long, &evening, &long),
        (5, &night, &long, &night, &long),
        (-4, &night, &long, &morning, &short),
        (8, &evening, &short, &evening, &long),
        (100, &morning, &long, &night, &long),
        (-1, &night, &short, &morning, &short),
    ]
    .into_iter()
    .map(|(n, b, c, d, e)| vec![Int(n), b.clone(), c.clone(), d.clone(), e.clone()])
    .collect();
    let table = data::DataTable {
        columns: ["Orders", "Clock", "Elapsed", "Match clock", "Match length"]
            .map(|name| data::ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .to_vec(),
        rows,
        ..data::DataTable::empty()
    };
    let formula = "MAXWENNS($A$1:$A$6;$B$1:$B$6;D1;$C$1:$C$6;E1)";
    let template = FormulaRows::new(formula);
    let keys = template.memo_inputs().unwrap();
    assert_eq!(keys, [(1, 3), (1, 4)]);
    assert!(
        FormulaRows::new("MAXIFS($A$1:$A6,$B$1:$B$6,D1)")
            .memo_inputs()
            .is_none()
    );
    let mut calls = 0;
    let cached = fill_shifted_template(&template, &table, &keys, |expr, table| {
        calls += 1;
        data::evaluate_formula_with_diagnostics(expr, table)
    });
    let uncached = fill_shifted_template(
        &template,
        &table,
        &[],
        data::evaluate_formula_with_diagnostics,
    );
    assert_eq!(cached.0, uncached.0);
    assert!(cached.1.is_none() && uncached.1.is_none());
    assert_eq!(
        cached.0,
        [(0, 6.0), (1, 5.0), (2, 0.0), (3, 6.0), (4, 5.0), (5, 0.0)]
    );
    assert_eq!(calls, 3);

    let mut app = workbook_app();
    app.tabs[0].table = table;
    app.tabs[0].new_col_name = "Maximum".into();
    app.tabs[0].new_col_formula = format!("={formula}");
    add_formula_column(&mut app);
    let table = &mut app.tabs[0].table;
    assert_eq!(table.col_count(), 6);
    for (row, value) in [6, 5, 0, 6, 5, 0].into_iter().enumerate() {
        assert_eq!(table.get(row, 5), Some(&Int(value)));
    }
    assert_eq!(table.undo_stack.len(), 1);
    table.undo();
    assert_eq!(table.col_count(), 5);
}

#[test]
fn preview_reads_three_original_rows_with_edits_and_a_nonnumeric_diagnostic() {
    use data::CellValue::{Int, String as Text};
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = numeric_grid([Int(2), Text("not numeric".into()), Int(5), Int(8)]);
    tab.table.set(0, 0, Int(3));
    tab.table.row_offset = 1000;
    tab.filtered_rows = vec![2, 3];
    let before = tab.table.undo_stack.len();

    tab.new_col_formula = "=A1+$A$1".into();
    let preview = FormulaPreview::read(&tab.new_col_formula, &tab.table).unwrap();
    assert_eq!(preview.values, [Some(6.0), None, Some(8.0)]);
    let bad = preview.first_bad.as_ref().unwrap();
    assert_eq!(
        (bad.row, bad.col, bad.content.as_str()),
        (1, 0, "not numeric")
    );
    assert!(preview.still_matches(tab));
    assert_eq!(tab.table.col_count(), 1);
    assert_eq!(tab.table.undo_stack.len(), before);
    assert_eq!(tab.table.get(0, 0), Some(&Int(3)));
    assert_eq!(tab.table.edits.len(), 1);
    assert_eq!(tab.filtered_rows, [2, 3]);

    tab.table.set(0, 0, Int(4));
    assert!(!preview.still_matches(tab));
    assert!(tab.new_col_preview.is_none());
}

#[test]
fn preview_refuses_empty_input_or_no_loaded_rows_and_keeps_zero_distinct() {
    let table = numeric_grid([data::CellValue::Int(7), data::CellValue::Int(3)]);
    for invalid in ["", "  ", "A1 * 2", " =  "] {
        assert!(FormulaPreview::read(invalid, &table).is_none(), "{invalid}");
    }
    assert!(FormulaPreview::read("=7", &data::DataTable::empty()).is_none());
    assert_eq!(
        FormulaPreview::read("=0", &table).unwrap().values,
        [Some(0.0), Some(0.0)]
    );
    assert_eq!(
        FormulaPreview::read("=1/0", &table).unwrap().values,
        [None, None]
    );
}

#[test]
fn keyboard_preview_reads_sample_then_dismisses_it_when_the_formula_changes() {
    use egui::accesskit::{Action, ActionRequest, TreeId};
    use dbmaster::i18n::t;

    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(960.0, 720.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| render_add_column_dialog(app, ui.ctx()));
        out.textures_delta.clear();
        out
    }
    fn has(out: &egui::FullOutput, text: &str) -> bool {
        out.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Text(shape) => {
                shape.galley.text() == text && s.clip_rect.intersects(shape.visual_bounding_rect())
            }
            _ => false,
        })
    }

    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = numeric_grid([2, 4, 6, 101].map(data::CellValue::Int));
    tab.filter_dirty = false;
    tab.show_add_column_dialog = true;
    tab.new_col_formula = "=A1+$A$1".into();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    frame(&mut app, &ctx, vec![]);
    let opened = frame(&mut app, &ctx, vec![]);
    let name = t("dialog.pv_preview");
    let tree = opened.platform_output.accesskit_update.as_ref().unwrap();
    let (button, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label() == Some(name.as_str()) && node.supports_action(Action::Focus)
        })
        .expect("Preview is a named, focusable control");
    let key = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let focused = frame(
        &mut app,
        &ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: *button,
            data: None,
        })],
    );
    assert_eq!(
        focused
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        *button
    );
    frame(&mut app, &ctx, vec![key]);
    let sample = frame(&mut app, &ctx, vec![]);
    let row = t("dialog.formula_row");
    assert!(has(&sample, &format!("{row} 1: 4")));
    assert!(has(&sample, &format!("{row} 3: 8")));
    assert!(!has(&sample, &format!("{row} 4: 103")));
    let tab = &app.tabs[0];
    assert!(tab.show_add_column_dialog);
    assert_eq!(tab.table.col_count(), 1);
    assert!(tab.table.undo_stack.is_empty());

    app.tabs[0].new_col_formula = "=A1+100".into();
    let cleared = frame(&mut app, &ctx, vec![]);
    assert!(!has(&cleared, &format!("{row} 1: 4")));
    assert!(app.tabs[0].new_col_preview.is_none());
    assert_eq!(app.tabs[0].table.col_count(), 1);
}

#[test]
fn percentile_fill_reuses_identical_requests_only_for_the_fixed_range() {
    use CellValue::{Float, Int};
    let percentiles = [0.95, 0.5, 1.0, 0.95, 0.5, 1.0];
    let table = data::DataTable {
        columns: ["Response ms", "Percentile"]
            .map(|name| ColumnInfo {
                name: name.into(),
                data_type: "Float64".into(),
            })
            .to_vec(),
        rows: [100, 120, 160, 200, 300, 500]
            .into_iter()
            .zip(percentiles)
            .map(|(ms, pct)| vec![Int(ms), Float(pct)])
            .collect(),
        ..data::DataTable::empty()
    };
    let formula = "QUANTIL.INKL($A$1:$A$6;B1)";
    let template = FormulaRows::new(formula);
    let keys = template.memo_inputs().unwrap();
    assert_eq!(keys, [(1, 1)]);
    for moving in [
        "QUANTIL.INKL($A$1:A6;B1)",
        "QUARTILE.EXKL(A1:$A$6;B1)",
        "PERCENTILE.INC($A$1:$A$6,B1+0)",
    ] {
        assert!(FormulaRows::new(moving).memo_inputs().is_none(), "{moving}");
    }
    assert_eq!(
        FormulaRows::new("QUARTILE.EXKL($A$1:$A$6;B1)").memo_inputs(),
        Some(vec![(1, 1)])
    );
    let mut calls = 0;
    let cached = fill_shifted_template(&template, &table, &keys, |expr, table| {
        calls += 1;
        data::evaluate_formula_with_diagnostics(expr, table)
    });
    let direct = fill_shifted_template(
        &template,
        &table,
        &[],
        data::evaluate_formula_with_diagnostics,
    );
    assert_eq!(cached.0, direct.0);
    assert!(cached.1.is_none() && direct.1.is_none());
    assert_eq!(
        cached.0,
        [
            (0, 450.0),
            (1, 180.0),
            (2, 500.0),
            (3, 450.0),
            (4, 180.0),
            (5, 500.0)
        ]
    );
    assert_eq!(calls, 3);

    let mut app = workbook_app();
    app.tabs[0].table = table;
    app.tabs[0].new_col_name = "Latency threshold".into();
    app.tabs[0].new_col_formula = format!("={formula}");
    add_formula_column(&mut app);
    let table = &mut app.tabs[0].table;
    assert_eq!(table.col_count(), 3);
    for (r, v) in [450, 180, 500, 450, 180, 500].into_iter().enumerate() {
        assert_eq!(table.get(r, 2), Some(&Int(v)));
    }
    assert_eq!(table.undo_stack.len(), 1);
    table.undo();
    assert_eq!(table.col_count(), 2);
}

#[test]
fn a_dotted_function_name_preserves_the_formula_column_relative_rows() {
    let mut buffer = String::new();
    for (base, shifted) in [
        ("PERCENTILE.EXC(A1:A$9,B1)", "PERCENTILE.EXC(A4:A$9,B4)"),
        ("QuArTiLe.InKl(A1:A3;$B$1)", "QuArTiLe.InKl(A4:A6;$B$1)"),
        ("NETWORKDAYS.INTL(A1,A$2)", "NETWORKDAYS.INTL(A4,A$2)"),
    ] {
        assert_eq!(FormulaRows::new(base).at(3, &mut buffer), Some(shifted));
    }
}

#[test]
fn running_dispersion_matches_the_shifted_evaluator_with_blanks_text_and_edits() {
    use CellValue::{Bool, Float, Int, Null, String as Text};
    let mut table = numeric_grid([
        Null,
        Int(6),
        Text(" 10 ".into()),
        Bool(true),
        Float(f64::NAN),
        Int(20),
        Int(32),
        Null,
    ]);
    table.set(6, 0, Int(26));
    table.row_offset = 1000;
    for formula in ["STABW.S(A$1:A1)", "VAR.P($A2:$A$1)", "VARIANZEN(A$4:A4)"] {
        let candidate = fill_running_aggregate(formula, &table).unwrap();
        let direct = fill_formula_template(formula, &table);
        assert!(direct.1.is_none(), "{formula}");
        assert_eq!(candidate, direct.0, "{formula}");
    }
    for invalid in ["VAR.P(A1:A4)", "VAR.P(A$3:B3)", "VAR.P(A$1:A1,2)"] {
        assert!(
            fill_running_aggregate(invalid, &table).is_none(),
            "{invalid}"
        );
    }
    assert!(
        fill_running_aggregate("STDEV.P(B$1:B1)", &table)
            .unwrap()
            .is_empty()
    );

    let mut app = workbook_app();
    app.tabs[0].table = numeric_grid([Int(96), Int(100), Int(104)]);
    app.tabs[0].new_col_name = "Running deviation".into();
    app.tabs[0].new_col_formula = "=STABW.S(A$1:A1)".into();
    app.tabs[0].insert_col_at = Some(0);
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    assert_eq!(tab.table.col_count(), 2);
    assert_eq!(tab.table.get(0, 0), Some(&Null));
    assert_eq!(tab.table.get(2, 0), Some(&Int(4)));
    assert_eq!(tab.table.get(2, 1), Some(&Int(104)));
    assert_eq!(tab.table.undo_stack.len(), 1);
    tab.table.undo();
    assert_eq!(tab.table.col_count(), 1);
}

#[test]
fn running_dispersion_handles_a_large_prefix_without_rescanning_it() {
    let rows = 25_000usize;
    let table =
        numeric_grid((0..rows).map(|r| CellValue::Int(if r % 2 == 0 { 1000 } else { 1002 })));
    let actual = fill_running_aggregate("STDEV.P(A$1:A1)", &table).unwrap();
    assert_eq!(actual.len(), rows);
    for index in [0, 1, 10, 1201, 19_500, rows - 1] {
        let n = index + 1;
        let hi = (n / 2) as f64 / n as f64;
        let expected = 2.0 * (hi * (1.0 - hi)).sqrt();
        let (r, got) = actual[index];
        assert_eq!(r, index);
        assert!(
            (got - expected).abs() < 1e-12,
            "{index}: {got} != {expected}"
        );
    }
}

#[test]
fn formula_examples_are_keyboard_searchable_cancellable_and_return_to_the_formula() {
    use egui::accesskit::{Action, ActionRequest, TreeId};
    use dbmaster::i18n::{current_language, t};

    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(920., 690.),
                )),
                events,
                ..Default::default()
            },
            |ui| render_add_column_dialog(app, ui.ctx()),
        );
        output.textures_delta.clear();
        output
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = data::DataTable {
        columns: ["Other", "Measured", "Hidden"]
            .map(|name| ColumnInfo {
                name: name.into(),
                data_type: "Int64".into(),
            })
            .to_vec(),
        rows: [2, 4, 6, 8]
            .map(|n| vec![CellValue::Int(99), CellValue::Int(n), CellValue::Int(3)])
            .to_vec(),
        ..data::DataTable::empty()
    };
    tab.show_add_column_dialog = true;
    tab.filter_dirty = false;
    tab.hidden_columns.insert(2);
    tab.table_state.selected_cell = Some((0, 1));
    tab.new_col_formula = "=99".into();
    let formula_id = formula_input_id(egui::Id::new("octa_add_column_dialog"), tab);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();

    frame(&mut app, &ctx, vec![]);
    let opened = frame(&mut app, &ctx, vec![]);
    let name = t("dialog.formula_examples");
    let (button_id, _) = opened
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(&name) && node.supports_action(Action::Focus))
        .expect("formula examples button");
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: *button_id,
            data: None,
        })],
    );
    frame(&mut app, &ctx, vec![key(egui::Key::Enter)]);
    frame(&mut app, &ctx, vec![]);
    assert!(app.tabs[0].new_col_examples.is_some());
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("does not exist".into())],
    );
    frame(&mut app, &ctx, vec![key(egui::Key::Enter)]);
    assert_eq!(app.tabs[0].new_col_formula, "=99");
    assert!(app.tabs[0].new_col_examples.is_some());
    frame(&mut app, &ctx, vec![key(egui::Key::Escape)]);
    assert_eq!(app.tabs[0].new_col_formula, "=99");
    assert!(app.tabs[0].new_col_examples.is_none());
    assert!(ctx.memory(|m| m.has_focus(formula_id)));

    app.open_formula_examples();
    frame(&mut app, &ctx, vec![]);
    let matched = frame(&mut app, &ctx, vec![egui::Event::Text("stabw.s".into())]);
    let expected = if current_language() == "de" {
        "=STABW.S(B$1:B1)"
    } else {
        "=STDEV.S(B$1:B1)"
    };
    let visible = matched.shapes.iter().any(|item| {
        matches!(&item.shape, egui::Shape::Text(shape) if shape.galley.text()==expected
            && item.clip_rect.intersects(shape.visual_bounding_rect()))
    });
    assert!(visible, "expected rendered example {expected}");
    assert_eq!(app.tabs[0].new_col_formula, "=99");
    frame(&mut app, &ctx, vec![key(egui::Key::Enter)]);
    let tab = &app.tabs[0];
    assert_eq!(tab.new_col_formula, expected);
    assert!(tab.new_col_examples.is_none());
    assert!(ctx.memory(|m| m.has_focus(formula_id)));
    assert_eq!(tab.table.col_count(), 3);
    assert!(tab.table.undo_stack.is_empty());
    let preview = FormulaPreview::read(&tab.new_col_formula, &tab.table).unwrap();
    assert_eq!(preview.values[0], None);
    assert_eq!(preview.values[2], Some(2.0));
}

#[test]
fn imported_number_preview_and_cached_fill_keep_errors_separate_from_zero() {
    use CellValue::{Float, Int, Null, String as Text};
    let inputs = ["1.250,50", "N/A", " ", "1.250,50", "N/A", " "];
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = numeric_grid(inputs.map(|value| Text(value.into())));
    tab.table.row_offset = 100;
    let formula = r#"ZAHLENWERT(A1;",";".")"#;
    tab.new_col_formula = format!("={formula}");
    tab.new_col_name = "Parsed EUR".into();
    tab.new_col_type = "Float64".into();

    let sample = FormulaPreview::read(&tab.new_col_formula, &tab.table).unwrap();
    assert_eq!(sample.values, [Some(1250.5), None, Some(0.0)]);
    assert_eq!(sample.first_bad.as_ref().unwrap().row, 1);
    assert_eq!(tab.table.col_count(), 1);
    assert!(tab.table.undo_stack.is_empty());

    let template = FormulaRows::new(formula);
    let keys = template.memo_inputs().unwrap();
    assert_eq!(keys, [(1, 0)]);
    assert!(
        FormulaRows::new(r#"NUMBERVALUE(A1,B1,",")"#)
            .memo_inputs()
            .is_none(),
        "the moving separator must not be memoised from the value alone"
    );
    let mut calls = 0;
    let (cached, error) = fill_shifted_template(&template, &tab.table, &keys, |expr, table| {
        calls += 1;
        data::evaluate_formula_with_diagnostics(expr, table)
    });
    assert_eq!(calls, 3);
    let (direct, direct_error) = fill_shifted_template(
        &template,
        &tab.table,
        &[],
        data::evaluate_formula_with_diagnostics,
    );
    assert_eq!(cached, direct);
    assert_eq!(error.unwrap().content, direct_error.unwrap().content);
    assert_eq!(cached, [(0, 1250.5), (2, 0.0), (3, 1250.5), (5, 0.0)]);

    add_formula_column(&mut app);
    let table = &mut app.tabs[0].table;
    assert_eq!(table.get(0, 1), Some(&Float(1250.5)));
    assert_eq!(table.get(1, 1), Some(&Null));
    assert_eq!(table.get(2, 1), Some(&Int(0)));
    assert_eq!(table.undo_stack.len(), 1);
    table.undo();
    assert_eq!(table.col_count(), 1);
    assert_eq!(table.get(1, 0), Some(&Text("N/A".into())));
}

#[test]
fn paired_statistics_use_the_same_fixed_sample_in_preview_and_fill() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = data::DataTable {
        columns: ["Outdoor", "Consumption"]
            .map(|name| ColumnInfo {
                name: name.into(),
                data_type: "Int64".into(),
            })
            .to_vec(),
        rows: (0..80_000)
            .map(|x| vec![CellValue::Int(2 * x), CellValue::Int(5 * x + 2)])
            .collect(),
        ..data::DataTable::empty()
    };
    tab.new_col_name = "Consumption per unit".into();
    tab.new_col_type = "Float64".into();
    tab.new_col_formula = "=STEIGUNG($B$1:$B$80000;$A$1:$A$80000)".into();
    assert!(
        FormulaRows::new(&tab.new_col_formula[1..])
            .relative
            .is_empty()
    );
    let preview = FormulaPreview::read(&tab.new_col_formula, &tab.table).unwrap();
    assert!(preview.first_bad.is_none());
    for value in preview.values {
        assert!((value.unwrap() - 2.5).abs() < 1e-10);
    }
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    for row in [0, 32_000, 79_999] {
        let Some(CellValue::Float(value)) = tab.table.get(row, 2) else {
            panic!("missing numeric result for {row}");
        };
        assert!((value - 2.5).abs() < 1e-10, "{value}");
    }
    tab.table.undo();
    assert_eq!(tab.table.col_count(), 2);
}

#[test]
fn calendar_date32_preview_and_xlsx_values_agree_after_fill_and_one_undo() {
    use dbmaster::formats::{FormatReader, excel_reader::ExcelReader};
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = numeric_grid([
        CellValue::Date("2024-01-31".into()),
        CellValue::Date("2023-01-31".into()),
        CellValue::Null,
        CellValue::DateTime("2024-03-31T23:45:00-02:00".into()),
    ]);
    tab.new_col_name = "Next statement".into();
    tab.new_col_formula = "=MONATSENDE(A1;1)".into();
    tab.new_col_type = "Date32".into();
    tab.insert_col_at = Some(0);
    let preview = FormulaPreview::read(&tab.new_col_formula, &tab.table).unwrap();
    assert_eq!(preview.values, [Some(45_351.0), Some(44_985.0), None]);
    assert_eq!(
        preview
            .values
            .iter()
            .map(|n| preview_value(*n, "Date32"))
            .collect::<Vec<_>>(),
        [Some("2024-02-29".into()), Some("2023-02-28".into()), None],
    );
    assert_eq!(
        preview_value(preview.values[0], "Float64").as_deref(),
        Some("45351")
    );
    assert!(tab.table.undo_stack.is_empty());
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    assert_eq!(tab.table.columns[0].data_type, "Date32");
    assert_eq!(
        tab.table.get(0, 0),
        Some(&CellValue::Date("2024-02-29".into()))
    );
    assert_eq!(tab.table.get(2, 0), Some(&CellValue::Null));
    assert_eq!(
        tab.table.get(3, 0),
        Some(&CellValue::Date("2024-04-30".into()))
    );
    assert_eq!(
        tab.table.get(0, 1),
        Some(&CellValue::Date("2024-01-31".into()))
    );
    assert_eq!(tab.table.undo_stack.len(), 1);
    let temp = tempfile::tempdir().unwrap();
    let xlsx = temp.path().join("statement-dates.xlsx");
    ExcelReader.write_file(&xlsx, &tab.table).unwrap();
    let reopened = ExcelReader.read_file(&xlsx).unwrap();
    for (row, iso) in [(0, "2024-02-29"), (1, "2023-02-28"), (3, "2024-04-30")] {
        assert!(
            matches!(reopened.get(row, 0), Some(CellValue::Date(s) | CellValue::DateTime(s))
                       if s == iso || s == &format!("{iso} 00:00:00"))
        );
    }
    assert_eq!(reopened.get(2, 0), Some(&CellValue::Null));
    assert!(tab.table.undo());
    assert_eq!(tab.table.col_count(), 1);
    assert_eq!(
        tab.table.get(0, 0),
        Some(&CellValue::Date("2024-01-31".into()))
    );
}

#[test]
fn date32_conversion_distinguishes_invalid_serials_from_null_and_numeric_result() {
    for (n, expected) in [
        (1.0, "1900-01-01"),
        (59.0, "1900-02-28"),
        (61.0, "1900-03-01"),
        (2_958_465.0, "9999-12-31"),
    ] {
        assert_eq!(
            date_result(n),
            Some(CellValue::Date(expected.into())),
            "{n}"
        );
    }
    for n in [0.0, -1.0, 60.0, 59.5, 2_958_466.0, f64::NAN, f64::INFINITY] {
        assert_eq!(date_result(n), None, "{n}");
    }
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = numeric_grid([
        CellValue::Int(60),
        CellValue::Int(61),
        CellValue::Float(61.1),
    ]);
    tab.new_col_name = "Date result".into();
    tab.new_col_formula = "=A1".into();
    tab.new_col_type = "Date32".into();
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    assert_eq!(tab.table.get(0, 1), Some(&CellValue::Null));
    assert_eq!(
        tab.table.get(1, 1),
        Some(&CellValue::Date("1900-03-01".into()))
    );
    assert_eq!(tab.table.get(2, 1), Some(&CellValue::Null));
    assert!(
        tab.parse_error_banner
            .as_deref()
            .is_some_and(|s| s.contains("2/3"))
    );
    assert!(tab.table.undo());
    tab.new_col_type = "Float64".into();
    add_formula_column(&mut app);
    let tab = &app.tabs[0];
    assert_eq!(tab.table.get(0, 1), Some(&CellValue::Int(60)));
    assert_eq!(tab.table.get(2, 1), Some(&CellValue::Float(61.1)));
}

#[test]
fn cashflow_preview_commit_and_xlsx_keep_the_same_value_and_allow_one_undo() {
    use dbmaster::formats::{FormatReader, excel_reader::ExcelReader};
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = data::DataTable {
        columns: [("Amount", "Int64"), ("Paid", "Date32")]
            .map(|(name, kind)| data::ColumnInfo {
                name: name.into(),
                data_type: kind.into(),
            })
            .to_vec(),
        rows: [(-100, "2024-01-01"), (88, "2024-12-31"), (22, "2024-12-31")]
            .map(|(n, date)| vec![CellValue::Int(n), CellValue::Date(date.into())])
            .to_vec(),
        ..data::DataTable::empty()
    };
    // Independent reference: the payments of 88 + 22 fall 365 days after
    // -100. At a 12% rate the result is -100 + 110 / 1.12.
    let expected = -100.0 + 110.0 / 1.12;
    tab.new_col_name = "Dated value".into();
    tab.new_col_formula = "=XKAPITALWERT(12%;$A$1:$A$3;$B$1:$B$3)".into();
    tab.new_col_type = "Float64".into();
    tab.insert_col_at = Some(0);
    let preview = FormulaPreview::read(&tab.new_col_formula, &tab.table).unwrap();
    assert!(preview.first_bad.is_none());
    assert_eq!(preview.values.len(), 3);
    for value in preview.values {
        assert!((value.unwrap() - expected).abs() < 1e-10);
    }
    assert_eq!(tab.table.col_count(), 2);
    assert!(tab.table.undo_stack.is_empty());
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    assert_eq!(tab.table.undo_stack.len(), 1);
    let dir = tempfile::tempdir().unwrap();
    let xlsx = dir.path().join("dated-payments.xlsx");
    ExcelReader.write_file(&xlsx, &tab.table).unwrap();
    let reopened = ExcelReader.read_file(&xlsx).unwrap();
    for row in 0..3 {
        for table in [&tab.table, &reopened] {
            let Some(CellValue::Float(amount)) = table.get(row, 0) else {
                panic!("missing calculated value at row {row}");
            };
            assert!((amount - expected).abs() < 1e-10, "{amount} vs {expected}");
        }
        // XLSX stores numbers as doubles, including integer source values.
        let input_amount = [-100_i64, 88, 22][row];
        assert_eq!(tab.table.get(row, 1), Some(&CellValue::Int(input_amount)));
        assert_eq!(
            reopened.get(row, 1),
            Some(&CellValue::Float(input_amount as f64))
        );
        let iso = ["2024-01-01", "2024-12-31", "2024-12-31"][row];
        assert!(
            matches!(reopened.get(row, 2), Some(CellValue::Date(s) | CellValue::DateTime(s))
                if s == iso || s == &format!("{iso} 00:00:00"))
        );
    }
    tab.table.undo();
    assert_eq!(tab.table.col_count(), 2);
    assert_eq!(tab.table.get(0, 0), Some(&CellValue::Int(-100)));
    assert_eq!(
        tab.table.get(2, 1),
        Some(&CellValue::Date("2024-12-31".into()))
    );
}

#[test]
fn linear_forecast_previews_each_input_and_reuses_fixed_training_ranges_for_repeats() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = data::DataTable {
        columns: ["Known X", "Known Y", "New X"]
            .map(|name| ColumnInfo {
                name: name.into(),
                data_type: "Int64".into(),
            })
            .to_vec(),
        rows: (0..600)
            .map(|x| {
                vec![
                    CellValue::Int(2 * x),
                    CellValue::Int(4 * x + 5),
                    CellValue::Int(1 + 3 * (x % 2)),
                ]
            })
            .collect(),
        ..data::DataTable::empty()
    };
    tab.new_col_name = "Forecast".into();
    tab.new_col_type = "Float64".into();
    tab.new_col_formula = "=PROGNOSE.LINEAR(C1;$B$1:$B$600;$A$1:$A$600)".into();

    let preview = FormulaPreview::read(&tab.new_col_formula, &tab.table).unwrap();
    assert_eq!(preview.values.len(), PREVIEW_ROWS);
    assert!(preview.first_bad.is_none());
    let check = |row: usize, val: f64| {
        let want = if row % 2 == 0 { 7.0 } else { 13.0 };
        assert!((val - want).abs() < 1e-10, "{row}: {val}");
    };
    for (row, value) in preview.values.into_iter().enumerate() {
        check(row, value.unwrap());
    }
    let template = FormulaRows::new(&tab.new_col_formula[1..]);
    let keys = template.memo_inputs().unwrap();
    assert_eq!(keys, [(1, 2)]);
    let mut calls = 0;
    let (cached, bad) = fill_shifted_template(&template, &tab.table, &keys, |expr, table| {
        calls += 1;
        data::evaluate_formula_with_diagnostics(expr, table)
    });
    assert!(bad.is_none());
    assert_eq!(calls, 2);
    assert_eq!(cached.len(), 600);
    for (row, value) in cached {
        check(row, value);
    }
    assert!(
        FormulaRows::new("FORECAST.LINEAR(C1,B1:$B$600,$A$1:$A$600)")
            .memo_inputs()
            .is_none()
    );
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    for row in [0, 1, 598, 599] {
        let Some(CellValue::Float(value)) = tab.table.get(row, 3) else {
            panic!("forecast not stored as a numeric result at {row}");
        };
        check(row, *value);
    }
    assert!(tab.table.undo());
    assert_eq!(tab.table.col_count(), 3);
}

#[test]
fn forecast_column_scales_to_twenty_thousand_distinct_inputs_and_undoes() {
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = data::DataTable {
        columns: [
            ("Known X", "Int64"),
            ("Known Y", "Float64"),
            ("Query X", "Int64"),
        ]
        .map(|(name, ty)| ColumnInfo {
            name: name.into(),
            data_type: ty.into(),
        })
        .to_vec(),
        rows: (0..20_000)
            .map(|x| {
                vec![
                    CellValue::Int(x),
                    CellValue::Float(3.0 * x as f64 + 2.5),
                    CellValue::Int(x + 30_000),
                ]
            })
            .collect(),
        ..data::DataTable::empty()
    };
    tab.new_col_name = "Forecast".into();
    tab.new_col_type = "Float64".into();
    tab.new_col_formula = "=FORECAST.LINEAR(C1,$B$1:$B$20000,$A$1:$A$20000)".into();
    let preview = FormulaPreview::read(&tab.new_col_formula, &tab.table).unwrap();
    let compare = |row: usize, value: f64| {
        let expected = 3.0 * (row as f64 + 30_000.0) + 2.5;
        assert!(
            (value - expected).abs() < 1e-7,
            "{row}: {value} vs {expected}"
        );
    };
    for (row, value) in preview.values.iter().enumerate() {
        compare(row, value.unwrap());
    }
    add_formula_column(&mut app);
    let tab = &mut app.tabs[0];
    assert_eq!(tab.table.row_count(), 20_000);
    assert_eq!(tab.table.col_count(), 4);
    for row in 0..20_000 {
        let Some(CellValue::Float(value)) = tab.table.get(row, 3) else {
            panic!("missing forecast {row}");
        };
        compare(row, *value);
    }
    assert!(tab.table.undo());
    assert_eq!(tab.table.col_count(), 3);
}

#[test]
fn keyboard_formula_preview_starts_at_selection_in_grid_order_and_never_writes() {
    use data::CellValue::Int;
    use egui::accesskit::{Action, ActionRequest, TreeId};
    use dbmaster::i18n::t;

    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(620.0, 480.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| render_add_column_dialog(app, ui.ctx()));
        out.textures_delta.clear();
        out
    }

    fn lines(output: &egui::FullOutput) -> Vec<(&str, f32)> {
        output
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(shape)
                    if item.clip_rect.intersects(shape.visual_bounding_rect()) =>
                {
                    Some((shape.galley.text(), shape.pos.y))
                }
                _ => None,
            })
            .collect()
    }

    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = numeric_grid([2, 4, 6, 8, 10, 13, 15, 19, 22].map(Int));
    tab.table.set(7, 0, Int(25));
    tab.table.row_offset = 1000;
    tab.filtered_rows = vec![5, 7, 2, 0, 6];
    tab.table_state.selected_cell = Some((7, 0));
    tab.filter_dirty = false;
    tab.show_add_column_dialog = true;
    tab.new_col_name = "Calculated".into();
    tab.new_col_type = "Int64".into();
    tab.new_col_formula = "=A1+$A$1".into();

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    frame(&mut app, &ctx, vec![]);
    let settled = frame(&mut app, &ctx, vec![]);
    let preview = t("dialog.pv_preview");
    let tree = settled.platform_output.accesskit_update.as_ref().unwrap();
    let (button, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label() == Some(preview.as_str()) && node.supports_action(Action::Focus)
        })
        .expect("preview is reachable by keyboard");
    let focused = frame(
        &mut app,
        &ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: *button,
            data: None,
        })],
    );
    assert_eq!(
        focused
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        *button
    );
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let preview = frame(&mut app, &ctx, vec![]);
    let rows = lines(&preview);
    let label = t("dialog.formula_row");
    let selected = format!("{label} 1,008: 27");
    let next = format!("{label} 1,003: 8");
    let last = format!("{label} 1,001: 4");
    let y = |name: &str| {
        rows.iter()
            .find(|(text, _)| *text == name)
            .map(|(_, y)| *y)
            .unwrap_or_else(|| panic!("preview did not paint {name:?} in {rows:?}"))
    };
    assert!(y(&selected) < y(&next) && y(&next) < y(&last));
    assert!(
        !rows
            .iter()
            .any(|(text, _)| *text == format!("{label} 1,002: 6"))
    );
    assert_eq!(app.tabs[0].table.col_count(), 1);
    assert_eq!(app.tabs[0].table.edits.len(), 1);
    assert_eq!(app.tabs[0].table.undo_stack.len(), 1);
    assert_eq!(app.tabs[0].table.get(7, 0), Some(&Int(25)));

    app.tabs[0].table_state.selected_cell = Some((5, 0));
    let changed = frame(&mut app, &ctx, vec![]);
    assert!(app.tabs[0].new_col_preview.is_none());
    assert!(!lines(&changed).iter().any(|(text, _)| *text == selected));
    assert!(app.tabs[0].show_add_column_dialog);

    add_formula_column(&mut app);
    let table = &mut app.tabs[0].table;
    assert_eq!(table.col_count(), 2);
    for (row, value) in [(7, 27), (2, 8), (0, 4), (1, 6)] {
        assert_eq!(table.get(row, 1), Some(&Int(value)), "row {row}");
    }
    assert_eq!(table.undo_stack.len(), 2);
    table.undo();
    assert_eq!(table.col_count(), 1);
    assert_eq!(table.get(7, 0), Some(&Int(25)));
}

#[test]
fn preview_uses_one_last_visible_row_and_closes_when_the_view_order_changes() {
    use data::CellValue::Int;
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = numeric_grid([Int(10), Int(20), Int(30), Int(40), Int(50)]);
    tab.new_col_formula = "=SUM(A$1:A1)".into();
    tab.table_state.selected_cell = Some((3, 0));
    tab.filtered_rows = vec![4, 1, 3];
    let preview = FormulaPreview::capture(tab).unwrap();
    assert_eq!(preview.rows, [3]);
    assert_eq!(preview.values, [Some(100.0)]);
    assert!(preview.still_matches(tab));

    // Same table, same selected row and same count, but a new view position.
    tab.filtered_rows = vec![4, 3, 1];
    assert!(!preview.still_matches(tab));
    let follow = FormulaPreview::capture(tab).unwrap();
    assert_eq!(follow.rows, [3, 1]);
    assert_eq!(follow.values, [Some(100.0), Some(30.0)]);
    tab.filtered_rows[2] = 2;
    assert!(!follow.still_matches(tab));

    // A stale selection not present in the view falls back to loaded rows.
    tab.filtered_rows = vec![1, 2];
    let fallback = FormulaPreview::capture(tab).unwrap();
    assert_eq!(fallback.rows, [0, 1, 2]);
    assert_eq!(fallback.values, [Some(10.0), Some(30.0), Some(60.0)]);
    assert!(tab.table.undo_stack.is_empty());
}

#[test]
fn preview_uses_source_row_labels_but_keeps_relative_formula_references_local() {
    use data::CellValue::{Int, String as Text};
    let mut app = workbook_app();
    let tab = &mut app.tabs[0];
    tab.table = numeric_grid([Int(1), Int(2), Text("not a date".into()), Int(4)]);
    tab.table.row_offset = 5000;
    tab.filtered_rows = vec![2, 3];
    tab.table_state.selected_cell = Some((2, 0));
    tab.new_col_type = "Date32".into();
    tab.new_col_formula = "=DATE(2024,1,A1)".into();
    let preview = FormulaPreview::capture(tab).unwrap();
    assert_eq!(preview.rows, [2, 3]);
    assert_eq!(preview.values[0], None);
    assert_eq!(
        preview_value(preview.values[1], "Date32").as_deref(),
        Some("2024-01-04")
    );
    let diagnostic = preview.first_bad.as_ref().unwrap();
    assert_eq!(
        (diagnostic.row, diagnostic.col, diagnostic.content.as_str()),
        (2, 0, "not a date")
    );
    let message = skipped_message(&tab.table, 1, 2, Some(diagnostic));
    assert!(message.contains("5,003"), "{message}");
    assert!(message.contains("not a date"), "{message}");
    assert_eq!(preview_display_row(&tab.table, 3), "5,004");
    assert_eq!(tab.table.col_count(), 1);
    assert!(tab.table.undo_stack.is_empty());
}

fn related_fixture() -> (OctaApp, u64) {
    use CellValue::{Int, Null, String as Text};
    let text = |s: &str| Text(s.into());
    let mut app = workbook_app();
    app.tabs[0].table.columns.push(ColumnInfo {
        name: "company_id".into(),
        data_type: "Utf8".into(),
    });
    let lead_keys = [
        text("001"),
        Int(1),
        text("dup"),
        text("unknown"),
        Null,
        text(""),
        text("null-score"),
        text("empty-score"),
        text("EAST"),
        text("east "),
    ];
    app.tabs[0].table.rows = lead_keys.into_iter().map(|k| vec![k]).collect();
    app.tabs[0].new_col_name = "company_score".into();
    let mut reference = TabState::new(Default::default());
    reference.table.columns = vec![
        ColumnInfo {
            name: "company_id".into(),
            data_type: "Utf8".into(),
        },
        ColumnInfo {
            name: "score".into(),
            data_type: "Utf8".into(),
        },
    ];
    reference.table.rows = vec![
        vec![text("001"), text("Gold")],
        vec![Int(1), text("Integer only")],
        vec![text("dup"), text("A")],
        vec![text("dup"), text("B")],
        vec![text("null-score"), Null],
        vec![text("empty-score"), text("")],
        vec![text("east"), text("wrong key")],
        vec![Null, text("never selected by an empty key")],
    ];
    let id = reference.id.0;
    app.tabs.push(reference);
    (app, id)
}

#[test]
fn related_formula_requires_explicit_policies_and_undoes_both_columns() {
    let (mut app, reference) = related_fixture();
    let mut strict = related_column_dialog::Draft::testing(reference, false, false);
    strict.check(&app, false).unwrap();
    assert!(!strict.ready(), "duplicate keys must block by default");
    assert!(strict.apply(&mut app, false).is_err());
    let mut strict = related_column_dialog::Draft::testing(reference, true, true);
    strict.check(&app, false).unwrap();
    assert!(!strict.ready(), "missing-key abort policy was ignored");
    assert!(strict.apply(&mut app, false).is_err());
    assert_eq!(app.tabs[0].table.col_count(), 1);
    let unchanged_reference = app.tabs[1].table.rows.clone();

    let mut draft = related_column_dialog::Draft::testing(reference, true, false);
    app.tabs[0].insert_col_at = Some(0);
    draft.check(&app, false).unwrap();
    assert!(draft.ready());
    assert!(
        app.tabs[0].table.undo_stack.is_empty(),
        "preview wrote cells"
    );
    draft.apply(&mut app, false).unwrap();
    let table = &mut app.tabs[0].table;
    assert_eq!(
        table
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["company_score", "company_score_status", "company_id"]
    );
    assert_eq!(table.get(0, 0), Some(&CellValue::String("Gold".into())));
    assert_eq!(
        table.get(1, 0),
        Some(&CellValue::String("Integer only".into()))
    );
    for row in [2, 3, 4, 5, 6, 8, 9] {
        assert_eq!(table.get(row, 0), Some(&CellValue::Null));
    }
    assert_eq!(table.get(7, 0), Some(&CellValue::String(String::new())));
    let codes = (0..table.row_count())
        .map(|r| table.get(r, 1).unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        codes,
        [
            "value",
            "value",
            "ambiguous",
            "missing",
            "blank_key",
            "blank_key",
            "null_value",
            "value",
            "missing",
            "missing"
        ]
    );
    assert_eq!(table.undo_stack.len(), 1);
    assert!(table.undo());
    assert_eq!(table.col_count(), 1);
    assert_eq!(table.get(0, 0), Some(&CellValue::String("001".into())));
    assert!(table.redo());
    assert_eq!(table.col_count(), 3);
    assert_eq!(
        table.get(2, 1),
        Some(&CellValue::String("ambiguous".into()))
    );
    assert_eq!(app.tabs[1].table.rows, unchanged_reference);
    assert!(app.tabs[1].table.undo_stack.is_empty());
}

#[test]
fn related_formula_checks_all_selected_data_before_any_mutation() {
    let (mut app, reference) = related_fixture();
    let mut draft = related_column_dialog::Draft::testing(reference, true, false);
    // Same-size replacement behind the preview, no generic edit count change.
    draft.check(&app, false).unwrap();
    app.tabs[1].table.rows[0][1] = CellValue::String("New!".into());
    assert!(
        draft
            .apply(&mut app, false)
            .unwrap_err()
            .to_string()
            .contains("changed")
    );
    assert_eq!(app.tabs[0].table.col_count(), 1);
    assert!(app.tabs[0].table.undo_stack.is_empty());

    draft.check(&app, false).unwrap();
    app.tabs[0].table.rows[0][0] = CellValue::String("absent now".into());
    assert!(
        draft
            .apply(&mut app, false)
            .unwrap_err()
            .to_string()
            .contains("changed")
    );
    draft.check(&app, false).unwrap();
    app.readonly_mode = true;
    assert!(draft.apply(&mut app, false).is_err());
    app.readonly_mode = false;

    draft.check(&app, false).unwrap();
    app.tabs[1].table.total_rows = Some(9);
    assert!(
        draft
            .apply(&mut app, false)
            .unwrap_err()
            .to_string()
            .contains("fully loaded")
    );
    assert!(draft.check(&app, false).is_err());
    app.tabs[1].table.total_rows = None;
    draft.check(&app, false).unwrap();
    app.tabs.remove(1);
    assert!(draft.apply(&mut app, false).is_err());
    assert_eq!(app.tabs[0].table.col_count(), 1);
    assert!(app.tabs[0].table.undo_stack.is_empty());
}

#[test]
fn related_formula_keyboard_preview_and_add_preserve_typed_value() {
    use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};
    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1150.0, 860.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| render_add_column_dialog(app, ui.ctx()));
        out.textures_delta.clear();
        out
    }
    fn focus(id: NodeId) -> egui::Event {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })
    }
    let enter = |pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let (mut app, reference) = related_fixture();
    app.tabs[1].table.columns[1].data_type = "Date32".into();
    app.tabs[1].table.rows[0][1] = CellValue::Date("2026-03-19".into());
    app.tabs[1].table.rows[1][1] = CellValue::Date("2026-04-02".into());
    app.tabs[1].table.rows[7][1] = CellValue::Null;
    app.tabs[0].show_add_column_dialog = true;
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let id = egui::Id::new("octa_add_column_dialog").with(("related_column", app.tabs[0].id));
    ctx.data_mut(|d| {
        d.insert_temp(
            id,
            related_column_dialog::Draft::testing(reference, true, false),
        )
    });
    frame(&mut app, &ctx, vec![]);
    let opened = frame(&mut app, &ctx, vec![]);
    let check = opened
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| {
            (matches!(
                node.label(),
                Some("Beziehung prüfen" | "Check relationship")
            ) && node.supports_action(Action::Focus))
            .then_some(*id)
        })
        .expect("check button is keyboard focusable");
    let focused = frame(&mut app, &ctx, vec![focus(check)]);
    assert_eq!(
        focused
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        check
    );
    frame(&mut app, &ctx, vec![enter(true)]);
    let preview = frame(&mut app, &ctx, vec![enter(false)]);
    assert_eq!(app.tabs[0].table.col_count(), 1);
    assert!(
        preview.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Text(t) => t.galley.text().contains("2026-03-19"),
            _ => false,
        }),
        "preview did not show the resolved value"
    );
    let add_name = dbmaster::i18n::t("common.add");
    let add = preview
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| {
            (node.label() == Some(add_name.as_str()) && node.supports_action(Action::Focus))
                .then_some(*id)
        })
        .expect("Add is enabled after check");
    let focused = frame(&mut app, &ctx, vec![focus(add)]);
    assert_eq!(
        focused
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        add
    );
    frame(&mut app, &ctx, vec![enter(true)]);
    let tab = &app.tabs[0];
    assert!(!tab.show_add_column_dialog);
    assert_eq!(tab.table.col_count(), 3);
    assert_eq!(tab.table.columns[1].data_type, "Date32");
    assert_eq!(
        tab.table.get(0, 1),
        Some(&CellValue::Date("2026-03-19".into()))
    );
    assert!(ctx.data_mut(|d| d.get_temp::<related_column_dialog::Draft>(id).is_none()));
    use dbmaster::formats::{FormatReader, excel_reader::ExcelReader};
    let temp = tempfile::tempdir().unwrap();
    let xlsx = temp.path().join("related-dates.xlsx");
    ExcelReader.write_file(&xlsx, &tab.table).unwrap();
    let roundtrip = ExcelReader.read_file(&xlsx).unwrap();
    assert_eq!(
        roundtrip.get(0, 1),
        Some(&CellValue::DateTime("2026-03-19 00:00:00".into()))
    );
    assert_eq!(roundtrip.get(2, 1), Some(&CellValue::Null));
    assert_eq!(
        roundtrip.get(2, 2),
        Some(&CellValue::String("ambiguous".into()))
    );
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_related_formula_with_real_lead_keys() {
    use related_column::{Fields, Status, evaluate};
    const SAMPLE: usize = 500_000;
    let path = std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("real lead database path");
    let config = duckdb::Config::default()
        .access_mode(duckdb::AccessMode::ReadOnly)
        .unwrap();
    let conn = duckdb::Connection::open_with_flags(std::path::PathBuf::from(path), config).unwrap();
    conn.execute_batch("SET enable_external_access = false; SET threads = 2")
        .unwrap();
    let extracted = std::time::Instant::now();
    let mut query = conn
        .prepare("SELECT CAST(id AS VARCHAR), company_name FROM leads WHERE id IS NOT NULL LIMIT ?")
        .unwrap();
    let mut rows = query.query([SAMPLE as i64]).unwrap();
    let mut source = data::DataTable::empty();
    source.columns.push(ColumnInfo {
        name: "company_id".into(),
        data_type: "Utf8".into(),
    });
    let mut reference = data::DataTable::empty();
    reference.columns = source.columns.clone();
    reference.columns.push(ColumnInfo {
        name: "score".into(),
        data_type: "Utf8".into(),
    });
    while let Some(row) = rows.next().unwrap() {
        let id: String = row.get(0).unwrap();
        if source.row_count().is_multiple_of(10) {
            let firm: Option<String> = row.get(1).unwrap();
            reference.rows.push(vec![
                CellValue::String(id.clone()),
                firm.map_or(CellValue::Null, CellValue::String),
            ]);
        }
        source.rows.push(vec![CellValue::String(id)]);
    }
    assert_eq!(source.row_count(), SAMPLE);
    println!(
        "case=extract elapsed_ms={} keys={} reference={}",
        extracted.elapsed().as_millis(),
        source.row_count(),
        reference.row_count()
    );
    let fields = Fields {
        source_key: 0,
        reference_key: 0,
        reference_value: 1,
    };
    let start = std::time::Instant::now();
    let preview = evaluate(&source, &reference, fields, false).unwrap();
    println!(
        "case=preview elapsed_ms={} matched={} ambiguous={}",
        start.elapsed().as_millis(),
        preview.count(Status::Value) + preview.count(Status::NullValue),
        preview.count(Status::Ambiguous)
    );
    let start = std::time::Instant::now();
    let plan = evaluate(&source, &reference, fields, true).unwrap();
    let plan_ms = start.elapsed().as_millis();
    assert!(preview.digest == plan.digest);
    assert!(preview.rows.is_none());
    let rows = plan.rows.as_ref().unwrap();
    assert_eq!(rows.len(), SAMPLE);
    for (n, record) in rows.iter().enumerate() {
        if let Some(r) = record.reference_row {
            assert!(
                reference.get(r, 0) == source.get(n, 0),
                "reference came from a different key"
            );
        } else if n.is_multiple_of(10) {
            assert!(matches!(
                record.status,
                Status::Ambiguous | Status::BlankKey
            ));
        }
    }
    println!("case=plan elapsed_ms={plan_ms} keys={}", rows.len());
}

#[test]
fn related_formula_does_not_expose_api_paths_or_use_unproven_api_coverage() {
    let (mut app, reference) = related_fixture();
    let mut draft = related_column_dialog::Draft::testing(reference, true, false);
    let fake_endpoint = "/fixtures?token=fixture-only-not-a-real-token";
    app.tabs[1].api_origin = Some(crate::app::api_browser::ApiOrigin {
        conn_id: "fixture".into(),
        path: Some(fake_endpoint.into()),
    });
    app.tabs[1].custom_tab_label = Some(fake_endpoint.into());
    assert!(app.tabs[1].table.total_rows.is_none());
    assert!(
        draft
            .check(&app, false)
            .unwrap_err()
            .to_string()
            .contains("Completeness")
    );
    assert!(!draft.ready());
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(Default::default(), |ui| draft.render(&app, ui, false, true));
    output.textures_delta.clear();
    assert!(output.shapes.iter().all(|s| match &s.shape {
        egui::Shape::Text(t) => !t.galley.text().contains("fixture-only-not-a-real-token"),
        _ => true,
    }));
    app.tabs[0].api_origin = app.tabs[1].api_origin.take();
    assert!(
        draft
            .check(&app, false)
            .unwrap_err()
            .to_string()
            .contains("Completeness")
    );
    assert_eq!(app.tabs[0].table.col_count(), 1);
}

#[test]
fn xlsx_date_reader_preserves_epoch_and_does_not_clamp_invalid_serials() {
    use dbmaster::formats::{FormatReader, excel_reader::ExcelReader};
    use rust_xlsxwriter::{Format, Workbook};
    use std::io::{Cursor, Read, Write};
    let d = tempfile::tempdir().unwrap();
    let date = Format::new().set_num_format("yyyy-mm-dd");
    for (epoch1904, last, invalid) in [(false, 2_958_465.0, 60.0), (true, 2_957_003.0, 2_957_004.0)]
    {
        let path = d.path().join(if epoch1904 {
            "mac-calendar.xlsx"
        } else {
            "calendar.xlsx"
        });
        let mut book = Workbook::new();
        let sheet = book.add_worksheet();
        sheet.write_string(0, 0, "day").unwrap();
        sheet.write_number_with_format(1, 0, last, &date).unwrap();
        sheet
            .write_number_with_format(2, 0, invalid, &date)
            .unwrap();
        let bytes = book.save_to_buffer().unwrap();
        if epoch1904 {
            let mut input = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
            let mut output = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for index in 0..input.len() {
                let mut part = input.by_index(index).unwrap();
                let name = part.name().unwrap().into_owned();
                let mut data = Vec::new();
                part.read_to_end(&mut data).unwrap();
                if name == "xl/workbook.xml" {
                    let text = std::str::from_utf8(&data).unwrap();
                    assert_eq!(text.matches("<workbookPr ").count(), 1);
                    data = text
                        .replace("<workbookPr ", "<workbookPr date1904=\"1\" ")
                        .into_bytes();
                }
                output
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                output.write_all(&data).unwrap();
            }
            output.finish().unwrap();
        } else {
            std::fs::write(&path, bytes).unwrap();
        }
        let reopened = ExcelReader.read_file(&path).unwrap();
        assert_eq!(
            reopened.get(0, 0),
            Some(&CellValue::DateTime("9999-12-31 00:00:00".into()))
        );
        assert_eq!(
            reopened.get(1, 0),
            Some(&CellValue::DateTime(invalid.to_string()))
        );
    }
}

fn aggregate_fixture() -> (OctaApp, u64) {
    use CellValue::{Float, Int, Null, String as Text};
    let text = |s: &str| Text(s.into());
    let mut app = workbook_app();
    app.tabs[0].table.columns.push(ColumnInfo {
        name: "company_id".into(),
        data_type: "Utf8".into(),
    });
    let keys = [
        text("001"),
        text("closed"),
        text("empty"),
        text("zero"),
        text("unknown"),
        text("bad"),
        text("huge"),
        Null,
        Int(1),
        text("1"),
    ];
    app.tabs[0].table.rows = keys.into_iter().map(|key| vec![key]).collect();
    app.tabs[0].new_col_name = "open_value".into();
    let mut reference = TabState::new(Default::default());
    reference.table.columns = ["company_id", "score", "state"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    let amount = |key: &str, value, state: &str| vec![text(key), value, text(state)];
    let big = "99999999999999999999999999999999999999";
    reference.table.rows = vec![
        amount("001", text("12345678901234567890.42"), "open"),
        amount("001", Float(0.1), "open"),
        amount("001", Float(0.2), "open"),
        amount("001", Int(900), "closed"),
        amount("001", Int(900), "Open"),
        amount("closed", Int(77), "closed"),
        amount("empty", Null, "open"),
        amount("empty", text(""), "open"),
        amount("zero", Int(150), "open"),
        amount("zero", Int(-150), "open"),
        amount("bad", text("not numeric"), "open"),
        amount("huge", text(big), "open"),
        amount("huge", text(big), "open"),
        vec![Int(1), Int(19), text("open")],
        amount("1", Int(26), "open"),
        vec![Null, Int(300), text("open")],
    ];
    let id = reference.id.0;
    app.tabs.push(reference);
    (app, id)
}

#[test]
fn aggregate_formula_distinguishes_zero_missing_filter_blanks_and_arithmetic_errors() {
    let (mut app, reference) = aggregate_fixture();
    let mut strict = related_column_dialog::Draft::testing_aggregate(
        reference,
        true,
        Some(("state", "open")),
        false,
    );
    strict.check(&app, false).unwrap();
    assert!(
        !strict.ready(),
        "invalid amounts or an overflow must block by default"
    );
    assert!(strict.apply(&mut app, false).is_err());
    assert_eq!(app.tabs[0].table.col_count(), 1);
    let unchanged = app.tabs[1].table.rows.clone();
    {
        use related_column::aggregate::{Criterion, Spec, evaluate};
        let proof = evaluate(
            &app.tabs[0].table,
            &app.tabs[1].table,
            Spec {
                source_key: 0,
                reference_key: 0,
                value: Some(1),
                criterion: Some((2, Criterion::Text("open"))),
                program: None,
            },
            false,
        )
        .unwrap();
        assert_eq!(proof.sample[2].evidence.first_null, Some(6));
        assert_eq!(proof.sample[2].evidence.first_empty_text, Some(7));
        assert_eq!(proof.sample[5].evidence.first_invalid, Some(10));
    }

    let mut sum = related_column_dialog::Draft::testing_aggregate(
        reference,
        true,
        Some(("state", "open")),
        true,
    );
    sum.check(&app, false).unwrap();
    assert!(
        sum.ready(),
        "explicit NULL policy must allow a status column"
    );
    sum.apply(&mut app, false).unwrap();

    let table = &mut app.tabs[0].table;
    let values = [
        CellValue::String("12345678901234567890.72".into()),
        CellValue::Null,
        CellValue::Null,
        CellValue::Int(0),
        CellValue::Null,
        CellValue::Null,
        CellValue::Null,
        CellValue::Null,
        CellValue::Int(19),
        CellValue::Int(26),
    ];
    let statuses = [
        "value",
        "filtered_out",
        "all_values_missing",
        "value",
        "missing",
        "invalid_amount",
        "overflow",
        "blank_key",
        "value",
        "value",
    ];
    for (row, (value, status)) in values.into_iter().zip(statuses).enumerate() {
        assert_eq!(table.get(row, 1), Some(&value));
        assert_eq!(table.get(row, 2), Some(&CellValue::String(status.into())));
    }
    assert!(table.columns[1].data_type.starts_with("Decimal128("));
    assert_eq!(table.undo_stack.len(), 1);
    assert!(table.undo());
    assert_eq!(table.col_count(), 1);
    assert!(table.redo());
    assert_eq!(table.get(3, 1), Some(&CellValue::Int(0)));
    assert!(table.undo());

    let mut count = related_column_dialog::Draft::testing_aggregate(
        reference,
        false,
        Some(("state", "open")),
        false,
    );
    count.check(&app, false).unwrap();
    count.apply(&mut app, false).unwrap();
    let table = &app.tabs[0].table;
    for (row, n) in [3, 0, 2, 2, 0, 1, 2].into_iter().enumerate() {
        assert_eq!(table.get(row, 1), Some(&CellValue::Int(n)));
    }
    assert_eq!(
        table.get(1, 2),
        Some(&CellValue::String("filtered_out".into()))
    );
    assert_eq!(table.get(4, 2), Some(&CellValue::String("missing".into())));
    assert_eq!(table.get(7, 1), Some(&CellValue::Null));
    assert_eq!(table.columns[1].data_type, "Int64");
    assert_eq!(app.tabs[1].table.rows, unchanged);
    assert!(app.tabs[1].table.undo_stack.is_empty());
}

#[test]
fn aggregate_formula_checks_filter_and_amount_changes_beyond_preview() {
    let (mut app, reference) = aggregate_fixture();
    for row in 0..50 {
        app.tabs[1].table.rows.push(vec![
            CellValue::String("001".into()),
            CellValue::Int(2),
            CellValue::String(if row % 2 == 0 { "open" } else { "closed" }.into()),
        ]);
    }
    let mut sum = related_column_dialog::Draft::testing_aggregate(
        reference,
        true,
        Some(("state", "open")),
        true,
    );
    sum.check(&app, false).unwrap();
    let first = app.tabs[1].table.row_count() - 2;
    // Counts, sum, and the displayed sample stay the same. The contributing
    // reference rows changed, so the first proof cannot authorize this write.
    app.tabs[1].table.rows[first][2] = CellValue::String("closed".into());
    app.tabs[1].table.rows[first + 1][2] = CellValue::String("open".into());
    assert!(
        sum.apply(&mut app, false)
            .unwrap_err()
            .to_string()
            .contains("changed")
    );
    assert_eq!(app.tabs[0].table.col_count(), 1);

    sum.check(&app, false).unwrap();
    app.tabs[1].table.rows[first + 1][1] = CellValue::Int(3);
    assert!(
        sum.apply(&mut app, false)
            .unwrap_err()
            .to_string()
            .contains("changed")
    );
    assert!(app.tabs[0].table.undo_stack.is_empty());

    sum.check(&app, false).unwrap();
    app.tabs[1].table.total_rows = Some(app.tabs[1].table.row_count() + 1);
    assert!(
        sum.apply(&mut app, false).is_err(),
        "a partial reference was accepted"
    );
    assert_eq!(app.tabs[0].table.col_count(), 1);
}

#[test]
fn aggregate_formula_filter_preserves_text_number_boolean_and_null_types() {
    use related_column::aggregate::{Criterion, Spec, Status, evaluate};
    let (mut app, _) = aggregate_fixture();
    let key = CellValue::String("one".into());
    app.tabs[0].table.rows = vec![vec![key.clone()]];
    app.tabs[1].table.rows = [
        CellValue::String("1".into()),
        CellValue::Int(1),
        CellValue::Bool(true),
        CellValue::Null,
        CellValue::String(String::new()),
        CellValue::Bool(false),
    ]
    .into_iter()
    .map(|state| vec![key.clone(), CellValue::Int(100), state])
    .collect();
    for (expected_row, criterion) in [
        Criterion::Text("1"),
        Criterion::Integer(1),
        Criterion::Boolean(true),
        Criterion::Null,
        Criterion::Text(""),
        Criterion::Boolean(false),
    ]
    .into_iter()
    .enumerate()
    {
        let out = evaluate(
            &app.tabs[0].table,
            &app.tabs[1].table,
            Spec {
                source_key: 0,
                reference_key: 0,
                value: None,
                criterion: Some((2, criterion)),
                program: None,
            },
            true,
        )
        .unwrap();
        assert_eq!(out.count(Status::Value), 1);
        assert_eq!(out.sample[0].evidence.joined, 6);
        assert_eq!(out.sample[0].evidence.included, 1);
        assert_eq!(out.sample[0].evidence.rows, [expected_row]);
        assert_eq!(out.rows.as_ref().unwrap()[0].value, CellValue::Int(1));
    }
}

#[test]
fn aggregate_formula_keyboard_preview_shows_bounded_reference_evidence() {
    use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};
    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 1000.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| render_add_column_dialog(app, ui.ctx()));
        out.textures_delta.clear();
        out
    }
    fn focus(id: NodeId) -> egui::Event {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })
    }
    fn node(out: &egui::FullOutput, names: &[&str]) -> NodeId {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, item)| {
                (item.label().is_some_and(|label| names.contains(&label))
                    && item.supports_action(Action::Focus))
                .then_some(*id)
            })
            .expect("expected named and focusable action")
    }
    let enter = |pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    for (grouped, advanced) in [(false, false), (true, false), (true, true)] {
        let (mut app, reference) = aggregate_fixture();
        app.tabs[0].table.rows.truncate(1);
        app.tabs[1].table.rows = (0..9)
            .map(|row| {
                vec![
                    CellValue::String("001".into()),
                    CellValue::Int(row),
                    CellValue::String(
                        match (row, advanced) {
                            (5, true) => "OPEN",
                            (5, false) => "closed",
                            _ => "open",
                        }
                        .into(),
                    ),
                ]
            })
            .collect();
        app.tabs[0].show_add_column_dialog = true;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let id = egui::Id::new("octa_add_column_dialog").with(("related_column", app.tabs[0].id));
        ctx.data_mut(|d| {
            d.insert_temp(
                id,
                if grouped {
                    related_column_dialog::Draft::testing_count_with_groups(reference, advanced)
                } else {
                    related_column_dialog::Draft::testing_aggregate(
                        reference,
                        false,
                        Some(("state", "open")),
                        false,
                    )
                },
            )
        });
        frame(&mut app, &ctx, vec![]);
        let opened = frame(&mut app, &ctx, vec![]);
        if grouped {
            node(&opened, &["Untergruppe hinzufügen", "Add subgroup"]);
        }
        let check = node(&opened, &["Beziehung prüfen", "Check relationship"]);
        let focused = frame(&mut app, &ctx, vec![focus(check)]);
        assert_eq!(
            focused
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .focus,
            check
        );
        frame(&mut app, &ctx, vec![enter(true)]);
        let preview = frame(&mut app, &ctx, vec![enter(false)]);
        assert_eq!(app.tabs[0].table.col_count(), 1);
        assert!(
            preview.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) => t.galley.text().contains("1, 2, 3, 4, 5 (5 / 8)"),
                _ => false,
            }),
            "preview did not show the bounded evidence for all contributing rows: {:?}",
            preview
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        );
        if grouped {
            let visible = preview
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert!(
                visible
                    .iter()
                    .any(|text| text.contains("#1 state") && text.contains("#4 state"))
            );
            assert!(visible.iter().any(|text| text.contains("#1, #2, #4")));
            if advanced {
                let contains = dbmaster::i18n::t("cond_op.contains");
                assert!(visible.iter().any(|text| text.contains(contains.as_str())));
                assert!(visible.iter().any(|text| text.contains("#2 score <= 0")));
            }
        }
        let add_name = dbmaster::i18n::t("common.add");
        let add = node(&preview, &[add_name.as_str()]);
        let focused = frame(&mut app, &ctx, vec![focus(add)]);
        assert_eq!(
            focused
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .focus,
            add
        );
        frame(&mut app, &ctx, vec![enter(true)]);
        assert_eq!(app.tabs[0].table.get(0, 1), Some(&CellValue::Int(8)));
        assert_eq!(
            app.tabs[0].table.get(0, 2),
            Some(&CellValue::String("value".into()))
        );
        assert!(!app.tabs[0].show_add_column_dialog);
    }
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_related_aggregates_with_real_lead_keys() {
    use related_column::aggregate::{Criterion, Spec, Status, evaluate};
    const SAMPLE: usize = 500_000;
    let path = std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("real lead database path");
    let config = duckdb::Config::default()
        .access_mode(duckdb::AccessMode::ReadOnly)
        .unwrap();
    let conn = duckdb::Connection::open_with_flags(std::path::PathBuf::from(path), config).unwrap();
    conn.execute_batch("SET enable_external_access = false; SET threads = 2")
        .unwrap();
    let extracted = std::time::Instant::now();
    let mut query = conn
        .prepare("SELECT CAST(id AS VARCHAR) FROM leads WHERE id IS NOT NULL LIMIT ?")
        .unwrap();
    let mut rows = query.query([SAMPLE as i64]).unwrap();
    let mut source = data::DataTable::empty();
    source.columns.push(ColumnInfo {
        name: "company_id".into(),
        data_type: "Utf8".into(),
    });
    let mut reference = data::DataTable::empty();
    reference.columns = source.columns.clone();
    reference.columns.extend([
        ColumnInfo {
            name: "amount".into(),
            data_type: "Decimal128(4, 1)".into(),
        },
        ColumnInfo {
            name: "state".into(),
            data_type: "Utf8".into(),
        },
    ]);
    while let Some(row) = rows.next().unwrap() {
        let id: String = row.get(0).unwrap();
        if source.row_count().is_multiple_of(10) {
            for (amount, state) in [(0.1, "open"), (0.2, "open"), (12.0, "closed")] {
                reference.rows.push(vec![
                    CellValue::String(id.clone()),
                    CellValue::Float(amount),
                    CellValue::String(state.into()),
                ]);
            }
        }
        source.rows.push(vec![CellValue::String(id)]);
    }
    assert_eq!(source.row_count(), SAMPLE);
    println!(
        "case=extract elapsed_ms={} keys={} reference={}",
        extracted.elapsed().as_millis(),
        source.row_count(),
        reference.row_count()
    );
    for (case, value) in [("count", None), ("sum", Some(1))] {
        let spec = Spec {
            source_key: 0,
            reference_key: 0,
            value,
            criterion: Some((2, Criterion::Text("open"))),
            program: None,
        };
        let start = std::time::Instant::now();
        let out = evaluate(&source, &reference, spec, true).unwrap();
        let elapsed_ms = start.elapsed().as_millis();
        let plan = out.rows.as_ref().unwrap();
        assert_eq!(plan.len(), SAMPLE);
        let matched = out.count(Status::Value);
        assert_eq!(
            matched, 50_000,
            "expected matched keys from this checked fixture"
        );
        let expected = value.map_or(CellValue::Int(2), |_| CellValue::Float(0.3));
        for n in (0..SAMPLE).step_by(10) {
            assert!(
                plan[n].status == Status::Value && plan[n].value == expected,
                "different checked aggregate"
            );
        }
        println!("case={case} elapsed_ms={elapsed_ms} keys={SAMPLE} matched={matched}");
    }
}

#[test]
fn aggregate_formula_exact_total_does_not_depend_on_intermediate_overflow() {
    use dbmaster::data::decimal::Exact;
    use related_column::aggregate::{Spec, Status, evaluate};
    let (mut app, _) = aggregate_fixture();
    let key = CellValue::String("checked".into());
    app.tabs[0].table.rows = vec![vec![key.clone()]];
    let max = "170141183460469231731687303715884105727";
    let negative = format!("-{max}");
    let tiny = "0.00000000000000000000000000000000000001";
    let spec = Spec {
        source_key: 0,
        reference_key: 0,
        value: Some(1),
        criterion: None,
        program: None,
    };
    for (amounts, expected) in [
        (vec![max, "1", "-1"], max),
        (vec![max, "-1", "1"], max),
        (vec![max, "0.0"], max),
        (vec![max, tiny, negative.as_str()], tiny),
        (vec![tiny, negative.as_str(), max], tiny),
        (vec![negative.as_str(), "-1", "1"], negative.as_str()),
        (vec![max, tiny, negative.as_str(), &format!("-{tiny}")], "0"),
    ] {
        app.tabs[1].table.rows = amounts
            .into_iter()
            .map(|amount| {
                vec![
                    key.clone(),
                    CellValue::String(amount.into()),
                    CellValue::Null,
                ]
            })
            .collect();
        let out = evaluate(&app.tabs[0].table, &app.tabs[1].table, spec, true).unwrap();
        let result = &out.rows.as_ref().unwrap()[0];
        assert_eq!(result.status, Status::Value);
        assert!(
            Exact::of_cell(&result.value)
                .unwrap()
                .same_value(Exact::parse(expected).unwrap())
        );
    }
}

fn refresh_lookup() -> (OctaApp, related_column_dialog::Draft) {
    let (mut app, reference) = related_fixture();
    let mut draft = related_column_dialog::Draft::testing(reference, true, false);
    draft.check(&app, false).unwrap();
    draft.apply(&mut app, false).unwrap();
    app.tabs[0].new_col_name.clear();
    draft.select_refresh("company_score");
    (app, draft)
}

#[test]
fn typed_relationship_preview_and_refresh_preserve_dates_timestamps_and_booleans() {
    use CellValue::{Bool, Date, DateTime, String as Text};
    for (ty, before, after, initial_label) in [
        (
            "Date32",
            Date("2026-04-04".into()),
            Date("2026-07-26".into()),
            "2026-04-04 (Date)",
        ),
        (
            "Timestamp(Microsecond, None)",
            DateTime("2026-04-04T08:03:00.123456".into()),
            DateTime("2026-04-05T19:58:31.123457".into()),
            "2026-04-04T08:03:00.123456 (Timestamp)",
        ),
        ("Boolean", Bool(true), Bool(false), "true (Boolean)"),
    ] {
        let (mut app, reference) = related_fixture();
        app.tabs[1].table.columns[1].data_type = ty.into();
        app.tabs[1].table.rows[0][1] = before.clone();
        let mut draft = related_column_dialog::Draft::testing(reference, true, false);
        draft.check(&app, false).unwrap();
        assert!(
            draft
                .checked_values()
                .contains(&(1, initial_label, "Matched"))
        );
        assert_eq!(app.tabs[0].table.col_count(), 1);
        assert!(draft.ready());
        draft.apply(&mut app, false).unwrap();
        assert_eq!(app.tabs[0].table.columns[1].data_type, ty);
        assert_eq!(app.tabs[0].table.get(0, 1), Some(&before));

        app.tabs[0].new_col_name.clear();
        app.tabs[1].table.move_column(1, 0);
        app.tabs[1].table.set(0, 0, after.clone());
        draft.select_refresh("company_score");
        draft.check(&app, false).unwrap();
        assert!(draft.ready(), "moved typed input not resolved: {ty}");
        assert_eq!(app.tabs[0].table.get(0, 1), Some(&before));
        let reference_edits = app.tabs[1].table.edits.clone();
        draft.apply(&mut app, false).unwrap();
        assert_eq!(app.tabs[0].table.columns[1].data_type, ty);
        assert_eq!(app.tabs[0].table.get(0, 1), Some(&after));
        assert_eq!(app.tabs[0].table.get(0, 2), Some(&Text("value".into())));
        assert_eq!(app.tabs[1].table.edits, reference_edits);
    }
}

#[test]
fn typed_relationship_preview_distinguishes_late_null_empty_zero_text_and_missing() {
    use CellValue::{Float, Int, Null, String as Text};
    let (mut app, reference) = related_fixture();
    app.tabs[0].table.rows = (0..15).map(|key| vec![Int(key)]).collect();
    app.tabs[1].table.rows = (0..14)
        .map(|key| {
            let value = match key {
                5 => Text("0".into()),
                6 => Text("NULL".into()),
                8 => Null,
                9 => Text("".into()),
                10 => Float(-0.0),
                11 => Text("\t".into()),
                12 => Null,
                13 => Int(0),
                _ => Int(1),
            };
            vec![Int(key), value]
        })
        .collect();
    let mut draft = related_column_dialog::Draft::testing(reference, false, false);
    draft.check(&app, false).unwrap();
    let examples = draft.checked_values();
    for expect in [
        (6, "0 (Text)", "Matched"),
        (7, "NULL (Text)", "Matched"),
        (9, "NULL", "Matched, NULL value"),
        (10, "\"\" (Empty text)", "Matched"),
        (11, "-0.0 (Number)", "Matched"),
        (12, "Whitespace-only text", "Matched"),
        (15, "No reference value", "No match"),
    ] {
        assert!(
            examples.contains(&expect),
            "missing {expect:?}: {examples:?}"
        );
    }
    assert_eq!(examples.len(), 13, "one example per later kind");
    draft.apply(&mut app, false).unwrap();
    let table = &app.tabs[0].table;
    assert_eq!(table.get(8, 1), Some(&Null));
    assert_eq!(table.get(9, 1), Some(&Text("".into())));
    assert_eq!(table.get(10, 1), Some(&Float(-0.0)));
    assert_eq!(table.get(14, 2), Some(&Text("missing".into())));
}

#[test]
fn typed_relationship_preview_keeps_late_decimal_zero_but_not_ordinary_numeric_text() {
    use CellValue::{Int, String as Text};
    let (mut app, reference) = related_fixture();
    app.tabs[0].table.rows = (0..10).map(|key| vec![Int(key)]).collect();
    app.tabs[1].table.rows = (0..10)
        .map(|key| vec![Int(key), Text(if key < 8 { "1.25" } else { "0.00" }.into())])
        .collect();
    let mut draft = related_column_dialog::Draft::testing(reference, false, false);
    draft.check(&app, false).unwrap();
    assert_eq!(
        draft.checked_values().len(),
        8,
        "UTF-8 values are still text"
    );
    app.tabs[1].table.columns[1].data_type = "Decimal128(10, 2)".into();
    draft.check(&app, false).unwrap();
    let examples = draft.checked_values();
    assert_eq!(examples.len(), 9);
    assert_eq!(examples[8], (9, "0.00 (Number stored as text)", "Matched"));
    draft.apply(&mut app, false).unwrap();
    assert_eq!(app.tabs[0].table.columns[1].data_type, "Decimal128(10, 2)");
    assert_eq!(app.tabs[0].table.get(8, 1), Some(&Text("0.00".into())));
}

#[test]
fn tracked_input_renames_follow_the_original_key_and_value_without_rebinding() {
    fn text(s: &str) -> CellValue {
        CellValue::String(s.into())
    }
    let (mut app, mut draft) = refresh_lookup();
    app.tabs[0].table.rename_column(0, "customer_id".into());
    let reference = &mut app.tabs[1].table;
    reference.rename_column(0, "firm_id".into());
    reference.rename_column(1, "verified_score".into());
    reference.move_column(1, 0);
    reference.insert_column(2, "score".into(), "Utf8".into());
    reference.set(0, 0, text("Original"));
    reference.set(0, 2, text("Impostor"));
    let before = app.tabs[0].table.edits.clone();
    draft.check(&app, false).unwrap();
    assert!(draft.ready());
    assert_eq!(app.tabs[0].table.edits, before);

    app.tabs[1].table.rename_column(0, "reviewed".into());
    assert!(
        draft.apply(&mut app, false).is_err(),
        "renamed after preview"
    );
    assert_eq!(app.tabs[0].table.edits, before);
    draft.check(&app, false).unwrap();
    draft.apply(&mut app, false).unwrap();
    assert_eq!(app.tabs[0].table.get(0, 1), Some(&text("Original")));

    let reference = &mut app.tabs[1].table;
    // A rename back to the original label is safe once the name is unique.
    reference.rename_column(2, "decoy_score".into());
    reference.rename_column(0, "score".into());
    reference.rename_column(2, "score".into()); // ambiguous current name
    reference.set(0, 0, text("Still original"));
    assert!(draft.check(&app, false).is_err());
    assert!(!draft.ready());
    app.tabs[1].table.rename_column(2, "decoy_score".into());
    draft.check(&app, false).unwrap();
    draft.apply(&mut app, false).unwrap();
    assert_eq!(app.tabs[0].table.get(0, 1), Some(&text("Still original")));

    let reference = &mut app.tabs[1].table;
    reference.delete_column(0);
    reference.insert_column(0, "score".into(), "Utf8".into());
    reference.set(0, 0, text("Still original"));
    let before = app.tabs[0].table.edits.clone();
    assert!(draft.check(&app, false).is_err());
    assert!(!draft.ready());
    assert!(draft.apply(&mut app, false).is_err());
    assert_eq!(app.tabs[0].table.edits, before);
}

#[test]
fn tracked_input_renames_do_not_allow_column_type_replacement() {
    let (mut app, mut draft) = refresh_lookup();
    app.tabs[1].table.rename_column(1, "converted".into());
    for row in 0..app.tabs[1].table.row_count() {
        app.tabs[1]
            .table
            .set(row, 1, CellValue::String("12".into()));
    }
    assert!(app.tabs[1].table.convert_column(1, "Int64"));
    let before = app.tabs[0].table.edits.clone();
    assert!(draft.check(&app, false).is_err());
    assert!(draft.apply(&mut app, false).is_err());
    assert_eq!(app.tabs[0].table.edits, before);
}

#[test]
fn refresh_lookup_protects_both_cells_and_updates_in_one_undo() {
    fn text(s: &str) -> CellValue {
        CellValue::String(s.into())
    }
    let (mut app, mut draft) = refresh_lookup();
    app.tabs[0].table.set(0, 1, text("manual result"));
    app.tabs[0].table.set(6, 2, text("manual status"));
    app.tabs[1].table.set(0, 1, text("New Gold"));
    app.tabs[1].table.set(1, 1, text("New Integer"));
    app.tabs[1].table.set(4, 1, text("New formerly null"));
    app.tabs[1].table.set(5, 1, CellValue::Null);
    let undo = app.tabs[0].table.undo_stack.len();
    let edits = app.tabs[0].table.edits.clone();
    let reference = app.tabs[1].table.edits.clone();
    draft.check(&app, false).unwrap();
    assert!(draft.ready());
    assert_eq!(app.tabs[0].table.edits, edits, "preview is read-only");
    assert_eq!(app.tabs[0].table.undo_stack.len(), undo);
    draft.apply(&mut app, false).unwrap();
    let target = &app.tabs[0].table;
    assert_eq!(target.col_count(), 3);
    assert_eq!(target.get(0, 1), Some(&text("manual result")));
    assert_eq!(target.get(0, 2), Some(&text("value")));
    assert_eq!(target.get(6, 1), Some(&CellValue::Null));
    assert_eq!(target.get(6, 2), Some(&text("manual status")));
    assert_eq!(target.get(1, 1), Some(&text("New Integer")));
    assert_eq!(target.get(7, 1), Some(&CellValue::Null));
    assert_eq!(target.get(7, 2), Some(&text("null_value")));
    assert_eq!(target.undo_stack.len(), undo + 1);
    assert_eq!(app.tabs[1].table.edits, reference);
    draft.check(&app, false).unwrap();
    assert!(!draft.ready(), "a second check has no eligible changes");
    app.tabs[0].table.undo();
    assert_eq!(app.tabs[0].table.get(1, 1), Some(&text("Integer only")));
    assert_eq!(app.tabs[0].table.get(7, 1), Some(&text("")));
    assert_eq!(app.tabs[0].table.get(7, 2), Some(&text("value")));
    assert_eq!(app.tabs[0].table.get(0, 1), Some(&text("manual result")));
    draft.check(&app, false).unwrap();
    assert!(!draft.ready(), "undo is protected just like a manual edit");
    app.tabs[0].table.redo();
    assert_eq!(app.tabs[0].table.get(1, 1), Some(&text("New Integer")));
    assert_eq!(app.tabs[0].table.get(7, 2), Some(&text("null_value")));
}

#[test]
fn refresh_declines_stale_input_output_key_order_and_readonly() {
    let text = |s: &str| CellValue::String(s.into());
    let (mut app, mut draft) = refresh_lookup();
    app.tabs[1].table.set(0, 1, text("preview value"));
    draft.check(&app, false).unwrap();
    assert!(draft.ready());
    // Change a different reference row after the read-only preview.
    app.tabs[1].table.set(7, 1, text("unsampled"));
    let edits = app.tabs[0].table.edits.clone();
    // Blank keys are by design excluded; edit a keyed reference outside
    // the changed example as well.
    app.tabs[1].table.set(6, 1, text("new nonmatched value"));
    assert!(draft.apply(&mut app, false).is_err());
    assert_eq!(app.tabs[0].table.edits, edits);

    draft.check(&app, false).unwrap();
    app.tabs[0].table.set(5, 2, text("changed outside sample"));
    let edits = app.tabs[0].table.edits.clone();
    assert!(draft.apply(&mut app, false).is_err());
    assert_eq!(app.tabs[0].table.edits, edits);

    draft.check(&app, false).unwrap();
    app.readonly_mode = true;
    assert!(draft.apply(&mut app, false).is_err());
    app.readonly_mode = false;

    draft.check(&app, false).unwrap();
    app.tabs[0].table.move_row(0, 1);
    let edits = app.tabs[0].table.edits.clone();
    assert!(draft.apply(&mut app, false).is_err());
    assert!(draft.check(&app, false).is_err());
    assert_eq!(app.tabs[0].table.edits, edits);
}

#[test]
fn grouped_formula_refresh_follows_a_renamed_condition_and_fences_changed_cells() {
    let (mut app, reference) = aggregate_fixture();
    let text = |value: &str| CellValue::String(value.into());
    app.tabs[0].table.rows.truncate(1);
    app.tabs[1].table.rows = vec![
        vec![text("001"), CellValue::Int(0), text("open")],
        vec![text("001"), CellValue::Int(1), text("open")],
        vec![text("001"), CellValue::Int(3), text("closed")],
    ];
    let mut draft = related_column_dialog::Draft::testing_count_with_groups(reference, true);
    draft.check(&app, false).unwrap();
    draft.apply(&mut app, false).unwrap();
    assert_eq!(app.tabs[0].table.get(0, 1), Some(&CellValue::Int(2)));
    draft.select_refresh("open_value");
    app.tabs[1].table.rename_column(1, "verified_score".into());
    app.tabs[1].table.move_column(1, 0);
    app.tabs[1].table.set(1, 2, text("closed"));
    draft.check(&app, false).unwrap();
    assert!(draft.ready());

    // The rules still exclude this row, but the checked evidence changed.
    app.tabs[1].table.set(2, 0, CellValue::Int(1));
    let before = app.tabs[0].table.edits.clone();
    assert!(draft.apply(&mut app, false).is_err());
    assert_eq!(app.tabs[0].table.edits, before);
    draft.check(&app, false).unwrap();
    draft.apply(&mut app, false).unwrap();
    assert_eq!(app.tabs[0].table.get(0, 1), Some(&CellValue::Int(1)));

    let mut builder = super::super::model_package::Builder::default();
    let refusal = app.portable_related_model(&mut builder).unwrap_err();
    assert!(
        refusal.to_string().contains("filter groups")
            || refusal.to_string().contains("Filtergruppen"),
        "{refusal:#}"
    );
}

#[test]
fn refresh_aggregate_uses_original_filter_and_refuses_lossy_sum_type() {
    let text = |s: &str| CellValue::String(s.into());
    for sum in [false, true] {
        let (mut app, reference) = aggregate_fixture();
        // Keep exactly known Decimal128 data, minus the corrupt fixture rows.
        app.tabs[0].table.rows = vec![vec![text("001")], vec![text("empty")]];
        app.tabs[1].table.rows = [
            vec![text("001"), CellValue::Float(0.1), text("open")],
            vec![text("001"), CellValue::Float(0.2), text("open")],
            vec![text("empty"), CellValue::Int(0), text("open")],
        ]
        .into();
        let mut draft = related_column_dialog::Draft::testing_aggregate(
            reference,
            sum,
            Some(("state", "open")),
            false,
        );
        draft.check(&app, false).unwrap();
        draft.apply(&mut app, false).unwrap();
        let output_type = app.tabs[0].table.columns[1].data_type.clone();
        draft.select_refresh("open_value");
        // Preserve the typed criterion when its input is renamed and moved.
        app.tabs[1].table.rename_column(2, "current_state".into());
        app.tabs[1].table.move_column(2, 0);
        app.tabs[1].table.set(1, 0, text("Open"));
        draft.check(&app, false).unwrap();
        assert!(draft.ready());
        draft.apply(&mut app, false).unwrap();
        assert_eq!(
            app.tabs[0].table.get(0, 1),
            Some(&if sum {
                CellValue::Float(0.1)
            } else {
                CellValue::Int(1)
            })
        );
        assert_eq!(app.tabs[0].table.columns[1].data_type, output_type);
        if sum {
            app.tabs[1].table.set(0, 2, CellValue::Float(0.01));
            draft.check(&app, false).unwrap();
            assert!(!draft.ready(), "a value needing higher scale cannot fit");
            let edits = app.tabs[0].table.edits.clone();
            assert!(draft.apply(&mut app, false).is_err());
            assert_eq!(app.tabs[0].table.edits, edits);
        }
    }
}

#[test]
fn refresh_keyboard_preview_and_apply_without_new_column_name() {
    use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};
    let (mut app, _) = refresh_lookup();
    app.tabs[1].table.rename_column(1, "reviewed_score".into());
    app.tabs[1]
        .table
        .set(0, 1, CellValue::String("Platinum".into()));
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_related_refresh(&ctx);
    let frame = |app: &mut OctaApp, events| {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 1000.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| render_add_column_dialog(app, ui.ctx()));
        out.textures_delta.clear();
        out
    };
    let enter = |pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let node = |out: &egui::FullOutput, names: &[&str]| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, item)| {
                (item.label().is_some_and(|label| names.contains(&label))
                    && item.supports_action(Action::Focus))
                .then_some(*id)
            })
            .expect("visible focusable action")
    };
    let focus = |app: &mut OctaApp, id: NodeId| {
        let focused = frame(
            app,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: TreeId::ROOT,
                target_node: id,
                data: None,
            })],
        );
        assert_eq!(
            focused
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .focus,
            id
        );
    };
    frame(&mut app, vec![]);
    let opened = frame(&mut app, vec![]);
    let check = node(&opened, &[dbmaster::i18n::t("related_refresh.check").as_str()]);
    focus(&mut app, check);
    frame(&mut app, vec![enter(true)]);
    let preview = frame(&mut app, vec![enter(false)]);
    let visible: Vec<_> = preview
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    for clue in [
        "score -> reviewed_score (Utf8)",
        "Gold (Text) [value]",
        "Platinum (Text) [value]",
    ] {
        assert!(
            visible.iter().any(|text| text.contains(clue)),
            "missing {clue}: {visible:?}"
        );
    }
    assert_eq!(
        app.tabs[0].table.get(0, 1),
        Some(&CellValue::String("Gold".into()))
    );
    let apply = node(&preview, &[dbmaster::i18n::t("common.apply").as_str()]);
    focus(&mut app, apply);
    frame(&mut app, vec![enter(true)]);
    assert!(!app.tabs[0].show_add_column_dialog);
    assert_eq!(
        app.tabs[0].table.get(0, 1),
        Some(&CellValue::String("Platinum".into()))
    );
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_related_refresh_with_real_lead_keys() {
    use related_column::refresh::Baseline;
    use std::time::Instant;
    const SAMPLE: usize = 500_000;
    let path = std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("real lead database path");
    let config = duckdb::Config::default()
        .access_mode(duckdb::AccessMode::ReadOnly)
        .unwrap();
    let conn = duckdb::Connection::open_with_flags(std::path::PathBuf::from(path), config).unwrap();
    conn.execute_batch("SET enable_external_access = false; SET threads = 2")
        .unwrap();
    let start = Instant::now();
    let mut query = conn
        .prepare("SELECT CAST(id AS VARCHAR) FROM leads WHERE id IS NOT NULL LIMIT ?")
        .unwrap();
    let mut rows = query.query([SAMPLE as i64]).unwrap();
    let mut table = data::DataTable::empty();
    table.columns = [
        ("lead_id", "Utf8"),
        ("count", "Int64"),
        ("count_status", "Utf8"),
    ]
    .map(|(name, ty)| ColumnInfo {
        name: name.into(),
        data_type: ty.into(),
    })
    .into();
    let old = vec![(CellValue::Int(0), "missing"); SAMPLE];
    let mut new = old.clone();
    while let Some(row) = rows.next().unwrap() {
        let id: String = row.get(0).unwrap();
        let index = table.row_count();
        if index.is_multiple_of(10) {
            new[index] = (CellValue::Int(2), "value");
        }
        let value = if index.is_multiple_of(100) { 99 } else { 0 };
        table.rows.push(vec![
            CellValue::String(id),
            CellValue::Int(value),
            CellValue::String("missing".into()),
        ]);
    }
    assert_eq!(table.row_count(), SAMPLE);
    println!(
        "case=extract elapsed_ms={} keys={SAMPLE}",
        start.elapsed().as_millis()
    );
    let start = Instant::now();
    let baseline = Baseline::capture(&table, 0, &old).unwrap();
    println!(
        "case=baseline elapsed_ms={} keys={SAMPLE}",
        start.elapsed().as_millis()
    );
    let mut proof = None;
    for (case, materialize) in [("preview", false), ("plan", true)] {
        let start = Instant::now();
        let diff = baseline
            .compare(&table, 0, [1, 2], &new, materialize)
            .unwrap();
        let elapsed_ms = start.elapsed().as_millis();
        assert_eq!(
            (diff.changed, diff.protected, diff.unchanged),
            (45_000, 5_000, 450_000)
        );
        if let Some(expected) = proof {
            assert_eq!(diff.before, expected);
        }
        proof = Some(diff.before);
        if materialize {
            let rows = diff.rows.unwrap();
            assert_eq!(rows.len(), 45_000);
            assert!(rows.windows(2).all(|pair| pair[0] < pair[1]));
            assert!(
                rows.iter()
                    .all(|i| i.is_multiple_of(10) && !i.is_multiple_of(100))
            );
        } else {
            assert!(diff.rows.is_none());
        }
        println!(
            "case={case} elapsed_ms={elapsed_ms} keys={SAMPLE} changed={} protected={}",
            diff.changed, diff.protected
        );
    }
}

#[test]
fn refresh_follows_column_moves_but_refuses_identical_replacement_columns() {
    fn text(s: &str) -> CellValue {
        CellValue::String(s.into())
    }
    let (mut app, mut draft) = refresh_lookup();
    app.tabs[1].table.set(0, 1, text("updated"));
    // Move the status before the key; normal changes in presentation do not
    // replace a column. The plan follows the original two identities.
    app.tabs[0].table.move_column(2, 0);
    draft.check(&app, false).unwrap();
    assert!(draft.ready());
    draft.apply(&mut app, false).unwrap();
    assert_eq!(app.tabs[0].table.get(0, 2), Some(&text("updated")));
    assert_eq!(app.tabs[0].table.get(0, 0), Some(&text("value")));

    let target = &mut app.tabs[0].table;
    let original: Vec<_> = (0..target.row_count())
        .map(|r| {
            [
                target.get(r, 2).unwrap().clone(),
                target.get(r, 0).unwrap().clone(),
            ]
        })
        .collect();
    target.rename_column(2, "original_value".into());
    target.rename_column(0, "original_status".into());
    target.insert_column(3, "company_score".into(), "Utf8".into());
    target.insert_column(4, "company_score_status".into(), "Utf8".into());
    for (r, [value, status]) in original.into_iter().enumerate() {
        target.set(r, 3, value);
        target.set(r, 4, status);
    }
    let edits = target.edits.clone();
    app.tabs[1]
        .table
        .set(0, 1, text("must not overwrite the replacements"));
    assert!(draft.check(&app, false).is_err());
    assert_eq!(app.tabs[0].table.edits, edits);
}

#[test]
fn grouped_decimal_formula_preview_apply_and_refresh_do_not_round() {
    let text = |s: &str| CellValue::String(s.into());
    for sum in [false, true] {
        let (mut app, reference) = aggregate_fixture();
        app.tabs[0].table.rows.truncate(1);
        app.tabs[1].table.columns[1].data_type = "Decimal128(38, 2)".into();
        app.tabs[1].table.rows = [
            ("10.00", "open"),
            ("10.01", "open"),
            ("10.06", "open"),
            ("10.009", "open"),
            ("10.08", "closed"),
            ("-10.06", "open"),
        ]
        .map(|(amount, state)| vec![text("001"), text(amount), text(state)])
        .into();
        let mut draft = related_column_dialog::Draft::testing_decimal_group(reference, sum);
        draft.check(&app, false).unwrap();
        assert_eq!(
            draft.checked_values()[0].1,
            if sum { "20.07 (Number)" } else { "2 (Number)" },
        );
        draft.apply(&mut app, false).unwrap();
        assert_eq!(
            app.tabs[0].table.get(0, 1),
            Some(&if sum {
                CellValue::Float(20.07)
            } else {
                CellValue::Int(2)
            }),
        );
        draft.select_refresh("open_value");
        app.tabs[1].table.rename_column(1, "verified_amount".into());
        app.tabs[1].table.set(1, 1, text("10.00"));
        draft.check(&app, false).unwrap();
        assert!(draft.ready());
        app.tabs[1].table.set(2, 1, text("10.08"));
        let edits = app.tabs[0].table.edits.clone();
        assert!(draft.apply(&mut app, false).is_err());
        assert_eq!(app.tabs[0].table.edits, edits);
        draft.check(&app, false).unwrap();
        draft.apply(&mut app, false).unwrap();
        assert_eq!(
            app.tabs[0].table.get(0, 1),
            Some(&if sum {
                CellValue::Float(10.08)
            } else {
                CellValue::Int(1)
            }),
        );
        app.tabs[1].table.columns[1].data_type = "Utf8".into();
        assert!(draft.check(&app, false).is_err());
    }
}
