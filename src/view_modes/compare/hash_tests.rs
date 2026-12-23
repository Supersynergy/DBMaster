use super::*;
use dbmaster::data::ColumnInfo;

#[test]
fn comparison_preview_hashes_fields_not_flattened_control_text() {
    let key = |value: &str| CellValue::String(value.into());
    let data = DataTable {
        columns: ["left", "right"]
            .map(|name| ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .to_vec(),
        rows: vec![
            vec![key("Nord\u{1f}Lager"), key("Tor")],
            vec![key("Nord"), key("Lager\u{1f}Tor")],
            vec![key("Nord\u{1f}Lager"), key("Tor")],
        ],
        ..DataTable::empty()
    };
    let hash = |row, cols: &[usize]| hash_row(&data, row, cols, &[]);
    assert_ne!(hash(0, &[]), hash(1, &[]));
    assert_eq!(hash(0, &[]), hash(2, &[]));
    assert_eq!(hash(0, &[0, 1]), hash(0, &[]));
    assert_ne!(hash(0, &[1, 0]), hash(0, &[]));
}

/// `10` and `10.0` give one digest where both sides are number columns.
#[test]
fn a_number_hashes_by_its_value() {
    let one = |cell: CellValue| {
        let mut t = DataTable::empty();
        t.columns = vec![ColumnInfo {
            name: "v".into(),
            data_type: "Float64".into(),
        }];
        t.rows = vec![vec![cell]];
        t
    };
    let (whole, float) = (one(CellValue::Int(10)), one(CellValue::Float(10.0)));
    for cols in [&[][..], &[0][..]] {
        assert_eq!(
            hash_row(&whole, 0, cols, &[true]),
            hash_row(&float, 0, cols, &[true])
        );
        assert_ne!(
            hash_row(&whole, 0, cols, &[false]),
            hash_row(&float, 0, cols, &[false])
        );
    }
}
