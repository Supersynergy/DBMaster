use super::*;

#[test]
fn only_source_names_reach_the_log() {
    let args = json!({
        "path": "/Users/ada/Private Clients/sales 2026.csv",
        "paths": ["s3://bucket/q1/east.parquet?versionId=7", { "path": "C:\\data\\west.xlsx" }],
        "connection": "warehouse",
        "sql": "SELECT iban FROM data WHERE name = 'Ada Lovelace'",
        "values": ["DE02120300000000202051"],
    });
    let found = sources(args.as_object());
    assert_eq!(
        found,
        ["sales 2026.csv", "east.parquet", "west.xlsx", "warehouse"]
    );
    let text = line("read_table", &found, Duration::from_millis(42), "ok", 1);
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["tool"], "read_table");
    assert_eq!(parsed["ms"], 42);
    assert_eq!(parsed["outcome"], "ok");
    for secret in [
        "Users",
        "ada",
        "Private",
        "SELECT",
        "Lovelace",
        "DE0212",
        "versionId",
    ] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
    assert!(sources(None).is_empty());
}
