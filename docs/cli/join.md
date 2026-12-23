# `--join`

Join two or more tabular files on shared key column(s) and print the
matched result to stdout.

```
dbmaster --join FILE --join-file FILE2 [--join-file FILE3 ...] \
     --join-on COL[,COL,...] [--join-type left|inner|right|full|semi|anti|asof] \
     [--join-dry-run] [-f tsv|json|csv]
```

The positional `FILE` plus every `--join-file` value form the input list
(at least two files total). `--join-on` is required.

The key columns need not have the same type in every file. Numbers match by
value (`1` and `1.0`), dates by date, and a number against text is compared as
text, so `1` matches `"1"` and text that is no number simply finds no partner.
Dates and times in two time zones match by the moment, and the key column of
the result is in UTC. With `join_by_moment = false` in `settings.toml` they
match by the clock shown, and the key column names no time zone, see
[Two time zones](../usage/join-tables.md#two-time-zones).

The key columns appear once. Any other column name several files carry
appears once per file, numbered after the first (`city`, `city_2`).

## Join types

- `left` (default) - keep every row of the first file.
- `inner` - keep only rows whose key exists in all files.
- `right` - keep every row of the last file.
- `full` - keep every row of all files.
- `semi` - keep the rows of the first file that have a partner, first
  file's columns only.
- `anti` - keep the rows of the first file that have **no** partner.
- `asof` - the **last** `--join-on` column is matched to the nearest
  earlier value instead of an equal one (the others still match
  exactly), so a trade gets the last quote before it. Rows without an
  earlier partner are kept with empty columns.

Joins run through DuckDB, so they are fast on large files.

## Preview a join

```sh
dbmaster --join orders.csv --join-file prices.csv --join-file stock.csv \
     --join-on SKU,Market --join-dry-run
```

The preview always prints JSON, regardless of `-f`. It uses all supplied
inputs in their original order and does not produce joined rows. The inputs
must be complete; use `--rows all` for capped file reads. All join types
except `asof` are supported.

- `inputs` gives the row count, the number of rows with at least one null
  key part, and the number of distinct non-null keys present more than once.
- `steps` reports the accumulated left and next right row counts, unmatched
  rows from each side and the result count. `right_input` is the one-based
  index of the new input. Unmatched rows are counted before choosing which
  ones the join type keeps.
- `result_rows` is the full count before any output row limit. Counts are
  decimal strings to preserve precision in JSON. If exact counting exceeds
  the engine's signed 128-bit limit, the preview fails instead of rounding.

Like [the MCP preview](../mcp/tools/join_tables.md#dry-run), this uses the same
key conversions as the ordinary join. To produce the result, remove
`--join-dry-run`.

## Examples

```
dbmaster --join orders.parquet --join-file customers.parquet --join-on customer_id
dbmaster --join a.csv --join-file b.csv --join-on id,date --join-type inner -f csv
dbmaster --join customers.csv --join-file orders.csv --join-on customer_id --join-type anti
dbmaster --join trades.csv --join-file quotes.csv --join-on ticker,time --join-type asof
```

## See also

- [`--union`](union.md): stack files vertically instead.
- [Join Tables](../usage/join-tables.md) (GUI) and the
  [`join_tables`](../mcp/tools/join_tables.md) MCP tool.
