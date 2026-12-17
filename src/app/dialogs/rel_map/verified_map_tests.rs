use super::*;

#[test]
fn verified_links_never_create_catalog_constraints_or_numeric_column_scores() {
    use dbmaster::data::{CellValue, ColumnInfo, DataTable};
    let mut a = TabState::new(Default::default());
    let mut b = TabState::new(Default::default());
    a.custom_tab_label = Some("Leads".into());
    b.custom_tab_label = Some("Leads".into());
    let table = |columns: &[&str]| DataTable {
        columns: columns
            .iter()
            .map(|&name| ColumnInfo {
                name: name.into(),
                data_type: "Int64".into(),
            })
            .collect(),
        rows: vec![vec![CellValue::Int(1), CellValue::Int(2)]],
        ..DataTable::empty()
    };
    a.table = table(&["workspace", "organization"]);
    b.table = table(&["tenant", "id"]);
    let graph = VerifiedMap::build(
        &[Link {
            from: &a,
            to: &b,
            pairs: &[(0, 0), (1, 1)],
            declared: None,
        }],
        None,
    )
    .unwrap();
    assert_eq!(graph.map.edges.len(), 2);
    assert_eq!(graph.edges.len(), 1);
    assert_ne!(graph.map.nodes[0].name, graph.map.nodes[1].name);
    assert!(
        graph
            .map
            .edges
            .iter()
            .all(|e| e.constraint.is_none() && !e.scored)
    );
    let details = draw::display_tooltip(&graph.map, &graph.edges[0]);
    assert!(details.contains("workspace") && details.contains("tenant"));
    assert!(details.contains("organization") && details.contains(".id"));
    assert!(details.contains("1:1") && details.contains(&t("relmap_verified.manual")));
}
