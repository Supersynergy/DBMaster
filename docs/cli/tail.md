# `dbmaster --tail`

Print the last N rows of a file, the way Unix `tail` does for text
files, except Octa understands the binary formats too. Default
20 rows.

## Synopsis

```bash
octa --tail FILE [--table NAME] [-n N] [-f tsv|json|csv] [--rows N|all]
```

| Flag                | Default | Meaning                                                                 |
|---------------------|---------|-------------------------------------------------------------------------|
| `-n N`, `--lines N` | `20`    | Number of trailing rows to print. Must be ≥ 0.                          |
| `--table NAME`      | first   | Which table of a file that holds several (SQLite, DuckDB, Excel, HDF5). |
| `-f`, `--format`    | `tsv`   | Output format (see [CLI overview](index.md#output-formatting)).         |
| `--rows N\|all`     | all     | Limit the read to N rows (see Performance).                             |

## Examples

### Default: last 20 rows as TSV

```bash
dbmaster --tail sales.parquet
```

### Custom row count

```bash
dbmaster --tail sales.csv -n 5             # last 5 rows
dbmaster --tail sales.csv -n 1             # just the final row
```

### JSON output for downstream tools

```bash
dbmaster --tail sales.parquet -n 3 -f json
```

## Performance

`--tail` reads the whole file, however long, because the last rows of part of a
file are not the last rows of the file. On a very large file it needs the memory to
hold it. `--rows N` limits that on purpose: it then shows the end of the rows it read,
and a warning on stderr says so.

```bash
dbmaster --tail huge.parquet -n 20 --rows 5000000
```

For non-streaming formats (Excel, SQLite, JSON, etc.) the whole table
is loaded into memory and the last N rows are sliced off.

## Notes

- `-n 0` prints just the header row.
- For multi-table sources (SQLite, DuckDB, Excel, HDF5), Octa loads
  the first table unless `--table NAME` names another.
- Like `--head`, TAB and newline characters in cells are replaced with
  spaces in TSV output; use `-f csv` or `-f json` for lossless output.

## See also

- [`dbmaster --head`](head.md): the first N rows.
- [`dbmaster --sample`](sample.md): a reproducible random sample.
- [MCP `tail` tool](../mcp/tools/tail.md): the same access pattern via
  MCP.
