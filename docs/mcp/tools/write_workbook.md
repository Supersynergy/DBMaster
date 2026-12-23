# `write_workbook`

Write several tables into one `.xlsx`, one worksheet per entry.

A **write** tool: it is dropped when the server runs with `--mcp-read-only`,
and it refuses to run on a read-only assistant profile.

Use this instead of calling [`convert`](convert.md) once per table when the
user wants a single file. Five separate spreadsheets is not how anyone sends a
workbook to a colleague.

## Input schema

| Name       | Type     | Meaning                                    |
|------------|----------|--------------------------------------------|
| `out_path` | string   | Destination `.xlsx` path.                  |
| `sheets`   | object[] | One entry per worksheet, in workbook order |
| `pivot`    | object   | Optional native Excel pivot table, below.  |

Each entry in `sheets`:

| Name       | Type   | Meaning                                                 |
|------------|--------|---------------------------------------------------------|
| `path`     | string | Source file for this sheet. May be a cloud URL.         |
| `open_tab` | string | Use an open GUI tab instead (name, `@active`, or `#2`). |
| `table`    | string | Sheet or table name for a multi-table source file.      |
| `name`     | string | Worksheet name. Default: the file stem or the tab name. |
| `marks`    | object[] | Optional exact-text rules: `column`, `equals` and `colour`. |
| `row_rules` | object[] | Optional AND/OR groups: `conditions`, `combine`, `colour`. Do not mix with `marks` on the same sheet. |

`pivot` adds a real Excel pivot table over the **first** sheet, on a sheet of
its own after the data:

| Name    | Type     | Meaning                                                    |
|---------|----------|------------------------------------------------------------|
| `on`    | string   | Column whose values become the pivot's columns.            |
| `value` | string   | Column the pivot aggregates.                               |
| `agg`   | string   | `sum` (default), `count`, `avg`, `min` or `max`.           |
| `group` | string[] | Row fields. Default: every column except `on` and `value`. |

Excel builds the pivot's numbers when it opens the file, so other programs may
show it empty until it is refreshed. To get the numbers themselves, use
[`pivot`](pivot.md). See [Pivot](../../usage/pivot.md#save-as-an-excel-pivot-table).

## Example call

```json
{
  "out_path": "quarter.xlsx",
  "sheets": [
    { "path": "sales.csv", "name": "Sales" },
    { "path": "returns.parquet", "name": "Returns" },
    { "path": "stock.json" }
  ]
}
```

To colour rows with an exact text value, add rules to the relevant sheet:

```json
{
  "out_path": "exceptions.xlsx",
  "sheets": [{
    "path": "invoices.csv",
    "marks": [
      { "column": "Status", "equals": "Overdue", "colour": "red" },
      { "column": "Status", "equals": "Review", "colour": "yellow" }
    ]
  }]
}
```

Column names and text values are case-sensitive; palette colour names are
not. Blank cells and non-text values do not match. A marked report needs
all rows and a new local `.xlsx` path. Rules produce static fills, not live
Excel formulas. Reports using legacy `marks` include `marked_rows`,
the match count for that form on each sheet.

### Grouped rules and dry run

The `row_rules` entries use [the same JSON format as the CLI](../../usage/colour-marking.md#combine-conditions-in-a-report).
The first matching group wins. Existing manual fills take precedence over
grouped colours. For example, count open invoices due before a cut-off:

```json
{
  "out_path": "exceptions.xlsx",
  "dry_run": true,
  "sheets": [{
    "path": "invoices.csv",
    "row_rules": [{
      "colour": "red",
      "combine": "and",
      "conditions": [
        {"column": "Status", "op": "eq", "value": "Open"},
        {"column": "Due date", "op": "not_empty"},
        {"column": "Due date", "op": "lt", "value": "2026-11-27"}
      ]
    }]
  }]
}
```

A dry run reports `written: false`. Its `matched_rows` array is aligned
with the sheet names. `rule_hits` is an array of counts for each sheet,
in first-match rule order. An unmarked sheet has an empty list and zero
matches. The output path is reported as requested; no workbook is
created or replaced. Omit `dry_run` to write a new local workbook.
This tool is unavailable on a read-only server, even in dry-run mode.

## Response shape

```json
{
  "path": "/home/you/quarter.xlsx",
  "sheets": ["Sales", "Returns", "stock"],
  "rows": [1200, 87, 340]
}
```

`sheets` is what the workbook actually contains, which may differ from what was
asked for: sheet names are corrected to Excel's rules before writing, at most 31
characters, no forbidden punctuation, and duplicates numbered `Report`,
`Report_2`. A write therefore cannot produce a workbook Excel refuses to open.
With a `pivot`, its sheet (`Pivot`) is the last name in `sheets`; `rows` lists
the data sheets only.

## Notes

- **Every source is read before anything is written.** A workbook half-written
  because the fifth source was unreadable is worse than no workbook at all.
- Multi-table sources contribute their named `table`, or their first table if
  `table` is omitted.
- The GUI equivalent is **File > Export workbook...** and the CLI equivalent is
  `dbmaster --to-workbook OUT.xlsx FILE...`; see [Saving](../../usage/saving.md).
  The pivot is the Pivot dialog's **Save as Excel pivot...** and the CLI's
  `--pivot-on`.
- A pivot is refused, before anything is written, when its columns are not in
  the first sheet, when it has no rows or more than an Excel sheet holds, or
  when two column names differ only in case (Excel finds a pivot field by its
  name, ignoring case).
