# Changelog

## 0.23.1 – DBMaster (2026-12-23)

- Integrate upstream 0.23.1. Most of it stops a save, a conversion or a change of type from altering values without a word.

- Convert again from the original: Parquet and Arrow files with times finer than a millisecond, ORC files with decimals between -1 and 0, tables with dBASE `F` fields or shapefile attributes, and JSON, JSON Lines, YAML or TOML files written from binary cells. Up to 0.23.0 they lost part of these values.

- Use HTTPS for Elasticsearch, OpenSearch and ClickHouse when the host has no `http://` in front. A password goes over plain HTTP to another computer only if the connection allows it.

- Ask before a save leaves cells empty because their values do not fit the type of the column.

- Write every save to a new file first. The old one is replaced only when the new one is complete.

- Keep the extra values of CSV rows longer than the header in added columns on every read, not only after a repair. The repair prompt no longer comes up for such rows.

- Keep the fields of a CSV text column as the file writes them, codes next to plain numbers included. `7` below `0007` stays the text `7`.

- Update a renamed column of an Excel table everywhere the workbook uses it.

- Draw JSON and YAML files as a graph, list every dataset of an HDF5 file and let Classify with Jev use a server of your own.

- Compare times in two time zones by the moment when joining tables. The join previews count the same way as the join.

- Join decimal columns by their exact digits instead of rounded floats.

- Name DBMaster in the Danish, Estonian, Finnish, Japanese, Korean and Swedish texts that still named the upstream app.

## 0.23.0 – DBMaster (2026-12-23)

- Keep dates and times written with a `T` or a time zone when saving to Parquet or Arrow. Up to 0.22.2 they became empty cells; convert such files again from the original.

- Ask in the search bar answers again. The question has a field of its own beside the search text, Enter sends it, earlier questions are in the search menu, and the hint says whether example values leave the computer.

- Keep Excel date cells outside the calendar as their number. A negative time difference used to turn into 1899-12-31 and a day past 9999-12-31 into that date, and the next save wrote it.

- Say why when a model returns no answer, for example because it ran out of tokens.

- Name the cell when an edit cannot go into the workbook because it holds a formula.

- Install on a Mac with one line: `get-dbmaster.sh` now finds this project's releases.

- Compare update tags by version and build, and show the version instead of the tag.

- Give libraries and database connections made in the same moment ids of their own. On a Mac two could get the same one, so a query over two libraries skipped the question about their shared source.

- Bring back View image and Import image in a cell's right-click menu. Import adds a file or web address to the album of an open SQLite database.

- Keep the zeros of codes with a stray space, such as ` 007 `.

- Read a UTF-16 CSV through every way of opening a file.

- Show errors while opening or saving a workbook in the chosen language.

- Zoom only the table again. Menus, tabs, the ribbon and the status bar keep their size, and each pane keeps its visible row.

- Check for Updates on a Mac opens the DBMaster releases. The former install command looked for an archive that was never published.

- Show the active file and worksheet next to DBMaster. Underline Excel link labels, preview their targets on hover and follow HTTP(S) or open worksheet references with Cmd/Ctrl-click or Open.

- Browse 42 mark themes with ten base colours and five shade rows, generate custom HEX grids, switch 24 code formats, save up to 64 local pairs, recall ten recent pairs and set custom shortcut colours.

- Keep incomplete mark codes when switching formats. Copy valid colours in the selected format only.

- Edit mark fill and text side by side from the ribbon, Edit or context menu. Add live WCAG contrast and automatic text. Export both colours to new XLSX and PDF files. Reuse the existing `color` 0.3.3 dependency directly.

- Integrate upstream 0.23.0 with DBMaster lead search and Excel fill marks. Cell edits can be patched into the original workbook without regenerating the other sheets.

- Use DBMaster for the desktop app, project, binaries and command examples. Existing settings remain available.

- Show the cell fill colours of `.xlsx`/`.xlsm` workbooks as marks in the nearest palette colour. White and near-white banding stays unmarked; `.xls` and `.ods` still open without colours.

- Name the ribbon toggle and compact search options for screen readers. The ribbon toggle works with Enter and remembers its state after restart.

- Right-click a lead's row number to reach its email addresses, phone numbers and websites together, even in a wide table.

- Name the signed macOS release bundle DBMaster.app. Older DBviewy archives still install; replacing an app keeps a rollback copy.

- Show DBMaster in the macOS application menu and About panel. Settings and Open have their usual Mac shortcuts.

- Open email addresses and phone numbers from lead cells in the associated app. Choose an individual contact in a list before opening it.

- Find database names despite swapped or missing letters, accents and German umlaut spellings. Quote a word or phrase to search literally.

- Search database tables with words from the same connection, catalog, schema and table path, in any order. Exact table names come first.

- Add `--mark-summary` to `--to-workbook` and `summary` to MCP `write_workbook`: a first Summary sheet with rows, matched rows and hits per rule for every sheet, without file paths.

- List the key columns and the first changed rows, with old and new values, in the database write-back confirmation.

- Show what each replayed recipe step changed: rows and columns before and after, and changed values in the first 1,000 rows.

- Name the lines with an uneven column count when a CSV or TSV is offered for repair, so they can be found in the file.

- Undo a colour mark on a block of cells, rows or columns in one step instead of once per cell.

- Add `--mcp-log FILE`: one JSON line per MCP tool call with tool, source file names, duration and outcome, never cell contents or full paths.

- Break a line chart at missing values instead of joining across them, on screen and in exports; real zeros stay points.

- Read Excel and ODS error cells as Excel shows them (#N/A, #DIV/0!) instead of an internal name, so they export unchanged.

- Add Reduce motion in Settings > Appearance: animations and smooth scrolling stay off, also after a theme change.

- Save a recipe without data to pass it on: typed cell values and their row IDs stay out, every other step is kept.

- Right-click a pivot value and choose Show source rows to open the rows behind it, checked against the value first.

- Show under each conditional formatting rule how many visible rows it colours and where an earlier rule hides it.

- Save named table views locally and reopen their filters, sort order and visible columns after restarting.

- Mark cells, rows or columns in one click with a ribbon swatch that
  remembers the session's last chosen colour.

- Export statically coloured exception reports with CLI `--mark-rows` or
  MCP `write_workbook`, without writing to the sources.

- Colour an entire row from a condition on one column, with a match
  preview in the dialog and matching fills in formatted XLSX and PDF.

- Combine several conditions in one row-colour rule with AND or OR.
  Incomplete conditions pause the rule without changing cell values.

- Save whole-row colour rules as reusable JSON. Preview and add them to
  another table, or use the same file to run a CLI report.

- Filter a column by the manual or conditional colour of a cell.
  The removable chip shows which column and colour are active. The
  column filter's colour overview counts visible rows by colour and lists
  uncoloured rows separately.

- Preview the row count, repeated keys and unmatched rows before an
  equality join. Comparing two integer columns keeps large IDs exact.

- Preview joins across two or more sources in the CLI and MCP without
  producing joined rows. The JSON report counts each step separately.

- Export repeatable AND/OR colour rules through the CLI and MCP, using
  the same comparisons as the app. Run a dry run to see row counts before
  creating a new workbook.

- Share one vector logo between the README, desktop app and package icons.
- Document DBviewy workflows and the limits of in-place workbook saves.
- Fill blank cells in existing XLSX rows without exporting a new workbook.
- Find prices or numeric tiers with `VLOOKUP` and `HLOOKUP` (German:
  `SVERWEIS` and `WVERWEIS`).
- Find the next smaller or larger numeric key with `XLOOKUP` and `XMATCH`.
  Use binary search when the numeric keys are sorted.
- Calculate invoice ages and weekday groups with spreadsheet date functions.
  Preserve imported XLSX dates as dates when exporting the report.
- Keep tabs, line breaks and quotes inside cells when copying and pasting tables.
- Apply zoom to the table without resizing menus, tabs or the ribbon.
- Keep the visible row in each table pane when the zoom changes.
- Name the table zoom actions in the View menu, ribbon and status bar for screen readers.
- Paste and undo large row blocks without repeatedly rebuilding existing edits.
- Look up a value by row and column with `INDEX` and `MATCH` (`VERGLEICH`).
- Count workdays and calculate deadlines with holidays and custom weekends.
- Reuse totals for repeated criteria when filling a formula column over fixed ranges.
- Count or total invoices by date range, including XLSX timestamps on the last day.
- Correct existing XLSX dates and timestamps without changing the cell format or date system.
- Save clock-time and duration corrections in the original XLSX without changing their number formats.
- Calculate shift hours across midnight with `TIMEVALUE` and `MOD`, or extract clock parts.
- Find minimum and maximum amounts with `MINIFS` and `MAXIFS`, including clock and duration criteria.
- Preview formula results in Insert Column without changing the table.
- Find formula examples by English or German name and use a selected input column.
- Convert imported number text with explicit decimal and grouping separators.
- Discount regular or dated payments with NPV and XNPV (NBW and XKAPITALWERT).
- Filter straight from a table cell without reopening the column's value list.
- Fill selected visible cells with one validated value after reviewing the changes.
  Pasted text keeps line breaks and tabs; overly long input is rejected without truncation.
- Select blank cells in the visible table without changing values or filters.
- Compare duplicate keys field by field, including text with embedded controls.
  A duplicate review tab includes pending edits without changing its source.
- Preview duplicate removals before confirming, including rows hidden by the current filter.
- Keep composite database keys separate when checking a save. Refuse ambiguous or incomplete rereads before updating rows.
- Preserve field boundaries when comparing rows or merging versions. Pair repeated keys in input order.
- Calculate percentiles and quartiles, including p95 response times, with inclusive and exclusive Excel formulas.
- Measure sample and population spread with standard deviation and variance, including running columns.
- Reveal the correct row when navigating filtered tables with zoomed or resized rows.
- Fill down typed values within the visible selection, with one Undo.
- Fill typed values to the right without changing hidden or unselected cells.
- Preview Fill series by column and refuse to write if the target has changed.
- Keep selection statistics compact and exclude hidden rows and columns.
- Check data completeness with `COUNTA`, `COUNTBLANK` and `ISBLANK`, also in German.
- Fill running averages and counts without rescanning earlier rows.

- Integrate Octa 0.22.1, keeping DBviewy's workbook preservation, per-session
  crash markers, assistant integrations, and local table interface.

- Rebuild the menu row: no sideways scrolling at normal widths (a hidden wheel
  scroll remains only for very narrow windows), instant search directly after
  the menus, and one search-options menu instead of eight loose controls.
- Add a collapsible Excel-style editing bar (setting `show_ribbon`, default on):
  quick actions that reuse the menu actions, a name box with cell jump, and a
  formula bar that commits through the same path as an in-cell edit.
- Extract `commit_cell_text` from the table cell editor so the formula bar and
  the cell editor share one parser.
- Add `ROUND`, `ABS` and `MEDIAN` to cell and column formulas, including
  negative rounding precision and decimal ties away from zero.
- Add ROUNDUP, ROUNDDOWN and TRUNC with German names and searchable examples
  for whole quantities, decimal amounts and reporting to tens or hundreds.
- Leave filtered and hidden cells out of all table clipboard formats. Cut
  clears only the copied cells and takes one Undo.
- Give Find a command clearer rows with menu context and aligned shortcuts.
  Render only visible results, and match newly typed text before Enter runs
  a command.
- Move dates by calendar months, calculate month ends and find ISO weeks.
  Choose Date32 to preview and export a calculated column as dates.
- Review bulk replacements before editing a table. See affected cells and
  old and new values. If the target changes, apply nothing.
- Trace the active cell on wide tables with View > Focus cell guides.
  The guides belong to the current tab and work without editing the table.
- Forecast a value from paired measurements with FORECAST.LINEAR, and inspect the fitted line with INTERCEPT and R².
  A forecast column with fixed training ranges fits the line once, even for distinct input values.
- Compare paired measurements with CORREL, SLOPE and sample or population
  covariance. Pick X and Y in Formula examples; missing values never shift the
  remaining pairs out of alignment.
- Average growth factors, equal-distance speeds or trimmed measurements with
  GEOMEAN, HARMEAN and TRIMMEAN, with English and German examples.
- Measure paired differences with SUMXMY2, add squares with SUMSQ, and
  return to the original units with SQRT. Pick the bilingual examples
  in Insert Column.
- Keep the full digits of large integers in Excel exports. The original-workbook
  save refuses edits that Excel would round.
- Map statuses and numbered choices with SWITCH and CHOOSE. The Logic topic
  includes bilingual examples for both and for IF, IFS and IFERROR.
- Preview formula results from the selected visible row instead of going
  back to the top of the table.
- Keep manual cell, row and column colours above conditional rules in styled
  Excel exports.
- Calculate fixed loan payments and savings balances with PMT, PV and FV.
  Type a function name in Find a command to open its example.
- Browse formula examples by topic without knowing the function name.
- Round quantities to full packs or any other increment with CEILING.MATH,
  FLOOR.MATH and MROUND. Find their bilingual drafts in Insert Column.
- Add a target line to a line chart without a helper column. The line
  also appears in SVG, PNG and PDF exports.
- Align category labels with exported line and scatter points, even
  when the first or last category has no numeric value. Keep long
  endpoint tick labels inside the export.
- Open the Value Frequency report as a separate, typed table. Whole-cell
  counts include their running percentage for Pareto analysis.
- Read Value Frequency shares as proportionate bars without hiding the
  exact percentages. Long results scroll with fixed headers.
- See which columns pair in Row Hash Diff before reading the result. The
  picker numbers each pair and asks for matching counts instead of showing
  misleading differences.
- Review the full ordered or keyed comparison with pinned column headers.
  Keyed results keep values under the right headings when columns move.
- Keep zero-padded identifiers such as `0007` as text when opening CSV or
  TSV and converting them to XLSX or Parquet.
- Check imported text with LEN, EXACT and FIND. SEARCH (SUCHEN) finds text
  regardless of case and accepts Excel wildcards. Find all four in Formula examples.
- Explain an empty grid with a removable zero-value filter chip. The same
  strip now includes instant search filters and Filter to marked.
- Rank scores with RANK.EQ or RANK.AVG. A calculated column sorts a fixed
  comparison range once. LARGE and SMALL find a value at a given position.
- Keep fixed Excel-style references such as `$B$1` when filling a calculated
  column. Evaluate against the original table regardless of insertion position.
- Fill single-column running sums such as `SUM(A$1:A1)` in one pass instead
  of rescanning the full range for each row.
- Add `COUNTIF`, `SUMIF` and `AVERAGEIF` with text, number, blank and wildcard
  criteria. Keep quoted identifiers unchanged when filling formula columns.
- Add `IF` and `IFERROR` for numeric formulas. Check both branches for
  syntax errors without reading cells from the unused branch.
- Add `COUNTIFS`, `SUMIFS` and `AVERAGEIFS` to count, sum or average
  cells that meet every criterion.
- Look up a numeric value with `XLOOKUP` or find a position with `XMATCH`.
  Use exact or wildcard matching and choose the first or last result.
- Calculate weighted totals from corresponding cells with `SUMPRODUCT`.
- Support percent, powers and scientific notation in formulas. Keep
  exponents such as the one in `1E-3` fixed when filling a column.
- Combine tests with `AND`, `OR`, `NOT` and `XOR`, and select the first
  matching result with `IFS`.
- Clear existing XLSX cell values without losing their style or changing
  other workbook parts. Refill a cleared final row from the same tab.
- Build the macOS bundle without a Homebrew runtime dependency and check
  all three bundled executables before signing.
- Keep formula-bar drafts attached to the selected cell across focus changes.
  Use the displayed source rows in the ribbon's name box on loaded pages.

- Fix the native macOS About, Hide and Quit labels without moving settings
  or session storage. Load the current DBviewy icon directly in native About.
- Align the local binary and bundle version, and use a dedicated icon resource
  name so AppKit cannot reuse an older octopus icon after an update.

- Centre instant search between the scrolling menus and Smartchat.
- Replace the oversized welcome logo with open actions, twelve recent files,
  file sizes and paths, shortcuts and build details.
- Add Open all tables to the database picker, with Ctrl+Enter support.

- Give DBviewy a navy database and turquoise search-lens logo, distinct from Octa.
- Keep instant search visible outside the scrolling menus, with Ctrl+F focus,
  immediate search updates, Escape and a clear button. Preserve Ask, search
  options and the separate Smartchat draft.
- Document DBviewy additions separately from inherited Octa features.
