//! Shared business fixture and expected contract for the real CLI and MCP processes.

use std::path::Path;

use serde_json::{Value, json};

pub const SOURCES: [(&str, &str); 3] = [
    (
        "orders.csv",
        "SKU,Market,Note\n1,EU,A\n1,EU,B\n2,EU,C\n,EU,D\n3,NA,E\n",
    ),
    (
        "prices.csv",
        "SKU,Market,Price\n1,EU,10\n1,EU,11\n1,EU,12\n4,EU,13\n4,EU,14\n,EU,15\nother,EU,16\n",
    ),
    (
        "stock.csv",
        "SKU,Market,Stock\n1,EU,20\n1,EU,21\n2,EU,22\n4,EU,23\n8,EU,24\n,EU,25\n",
    ),
];

pub fn seed(dir: &Path) {
    for (name, csv) in SOURCES {
        std::fs::write(dir.join(name), csv).unwrap();
    }
}

pub fn assert_untouched(dir: &Path) {
    for (name, csv) in SOURCES {
        assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), csv);
    }
}

pub fn expected() -> Value {
    json!({
        "dry_run": true,
        "how": "left",
        "keys": ["SKU", "Market"],
        "inputs": [
            { "rows": "5", "null_key_rows": "1", "repeated_keys": "1" },
            { "rows": "7", "null_key_rows": "1", "repeated_keys": "2" },
            { "rows": "6", "null_key_rows": "1", "repeated_keys": "1" }
        ],
        "steps": [
            { "right_input": 2, "left_rows": "5", "right_rows": "7", "left_unmatched": "3", "right_unmatched": "4", "result_rows": "9" },
            { "right_input": 3, "left_rows": "9", "right_rows": "6", "left_unmatched": "2", "right_unmatched": "3", "result_rows": "15" }
        ],
        "result_rows": "15"
    })
}
