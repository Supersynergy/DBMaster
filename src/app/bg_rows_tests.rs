use super::*;

#[test]
fn eviction_follows_the_settings_row_limit() {
    // The 2M default keeps the old 3M -> 2M behaviour.
    assert_eq!(rows_to_evict(3_000_000, 2_000_000), 0);
    assert_eq!(rows_to_evict(4_000_000, 2_000_000), 2_000_000);
    // A raised limit is honoured: 5M + one 5M chunk is not cut to 2M.
    assert_eq!(rows_to_evict(7_000_000, 5_000_000), 0);
    assert_eq!(rows_to_evict(10_000_000, 5_000_000), 5_000_000);
    // Unlimited never evicts.
    assert_eq!(rows_to_evict(usize::MAX - 1, usize::MAX), 0);
}

#[test]
fn streamed_rows_get_the_conversions_the_first_rows_got() {
    use dbmaster::data::date_infer::DateLayout;

    let col = |t: &str| ColumnInfo {
        name: "c".into(),
        data_type: t.into(),
    };
    let s = |v: &str| CellValue::String(v.into());
    // Promoted at load: a DD.MM.YYYY date, a European integer column, and a
    // date column the user turned back into text (Dismiss).
    let mut columns = vec![col("Date32"), col("Int64"), col("Utf8")];
    let casts = [
        (0, ChunkCast::Date(Promotion::Date(DateLayout::DmyDot))),
        (1, ChunkCast::Number(NumberStyle::European)),
        (2, ChunkCast::Date(Promotion::Date(DateLayout::DmyDot))),
    ];
    let mut rows = vec![
        vec![s(" 31.12.2024 "), s("1.234"), s("01.02.2024")],
        vec![s("n/a"), s("2,5"), s("")],
        vec![s(""), s(" "), CellValue::Null],
    ];
    cast_chunk(&mut rows, &mut columns, &casts, true);

    assert_eq!(
        rows[0][0],
        CellValue::Date("2024-12-31".into()),
        "trimmed, then read"
    );
    assert_eq!(rows[0][1], CellValue::Int(1234));
    assert_eq!(rows[0][2], s("01.02.2024"), "the column is text again");
    assert_eq!(rows[1][0], s("n/a"), "unreadable stays text, never empty");
    assert_eq!(rows[1][1], CellValue::Float(2.5));
    assert_eq!(
        columns[1].data_type, "Decimal128(20, 1)",
        "a fraction widens the column to an exact decimal; the earlier rows are \
         not in the chunk, so the whole part takes the 19 digits an Int64 can have"
    );
    assert_eq!(rows[2][0], CellValue::Null);
    assert_eq!(rows[2][1], CellValue::Null);
}

#[test]
fn failed_csv_page_stays_partial_and_stops_automatic_reload() {
    use std::sync::{Arc, Mutex};
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    let tab = &mut app.tabs[app.active_tab];
    tab.table.total_rows = Some(usize::MAX);
    tab.bg_can_load_more = true;
    tab.bg_row_buffer = Some(Arc::new(Mutex::new(Vec::new())));
    let marker = "Invalid UTF-16 delimited text";
    tab.bg_csv_error = Some(Arc::new(Mutex::new(Some(marker.into()))));
    tab.bg_loading_done.store(true, std::sync::atomic::Ordering::Relaxed);
    app.drain_background_rows(&egui::Context::default());
    let tab = &app.tabs[app.active_tab];
    assert!(tab.table.is_partial());
    assert!(!tab.bg_can_load_more && tab.bg_row_buffer.is_none() && tab.bg_csv_error.is_none());
    assert!(app.status_message.as_ref().is_some_and(|(message, _)| message.contains(marker)));
}
