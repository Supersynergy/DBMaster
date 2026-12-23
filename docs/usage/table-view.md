# Table view

The Table view is Octa's default for almost every format: Parquet,
CSV, SQLite, Excel, you name it. It's a spreadsheet-like virtual
renderer that streams large files smoothly and supports inline
editing, multi-cell selection, sorting, filtering, and clipboard
operations.

![Table view](../assets/screenshots/hero-table-view.png)

## Navigation

- **Arrow keys** move the selected cell.
- **Scroll wheel** scrolls vertically. **Shift+Scroll wheel** scrolls
  horizontally.
- **Ctrl+Shift+Up / Down** jumps the selection to the first / last
  row of the column.
- **Ctrl+Shift+Left / Right** jumps to the first / last column.
- **Ctrl+G** ([`GoToCell`](../reference/shortcuts.md#navigation-in-the-table))
  focuses the navigation field in the status bar. Type `R5:C3` to
  jump to a cell, `R5` to jump to a row, `C3` for a column, or a
  column name (e.g. `created_at`) to jump to that column's first
  cell.
- **Go to**, highlight search and problem navigation bring the selected
  visible row into view even after zooming or resizing rows. A jump does
  not clear an active filter.

## Selection

- Click a **cell** to select just that cell.
- **Ctrl+click a cell** to toggle it in a disjoint multi-cell
  selection. The first toggle promotes whatever cell was already
  selected into the set, so a single click + a few Ctrl+clicks
  builds an arbitrary cell selection without dragging.
- Click a **row number** (grey column on the left) to select the
  entire row. **Ctrl+click** adds rows to the selection;
  **Shift+click** picks a contiguous range.
- Click a **column header** to select the entire column. The same
  Ctrl / Shift modifiers extend / range-select columns.
- **Ctrl+A** selects all rows (when no text editor is focused).
- **Ctrl+Up / Down** (and **Ctrl+Left / Right**) extend the
  selection by one row/column from the current anchor.
- **Ctrl+PgUp / Ctrl+PgDn** scroll the table by one viewport and
  advance the selected cell by the same number of rows
  (spreadsheet-style page navigation).

The active selection drives clipboard operations:
[**Ctrl+C**](../reference/shortcuts.md#clipboard) copies whatever
is selected (single cell, multi-row block, multi-column block, or
a free multi-cell selection) as tab-separated values. Tabs and line breaks
inside a cell are quoted so they don't turn into extra rows or columns.
A single-line cell copied on its own stays plain text.

A copy takes the rows the table shows. Rows the current filter or search
hides and rows you hid stay behind, so a selected column copies only the rows
on screen, and a block of cells across a filtered table comes out without
blank lines for the rows in between. Hidden columns come along, as in a
spreadsheet, unless you switch off **Copy hidden columns** under **Settings >
Table View**. **Ctrl+X** empties exactly the cells it copied, and one Ctrl+Z
puts them all back. The same rule holds for every **Copy as** format below.

A cell holding a tab or a line break is copied in quotes, the way a
spreadsheet copies it, so it pastes back as one cell, in Octa or in a
spreadsheet. Pasting reads such quoted cells too.

**Ctrl+V** pastes tab-separated text (what a spreadsheet copies) starting at
the selected cell. Quoted fields keep their contents in one cell.
One Ctrl+Z takes the whole paste back. When the block
has more rows or columns than the table, the table grows to fit it, the way a
spreadsheet does: new rows at the end, new columns named `col4`, `col5`, ...
A smaller block leaves the cells past it as they were. Two kinds of tab stop
at the table's edge instead: a database tab (new columns would change the
table on the server) and a table whose rows are still loading (rows added at
the end of what is loaded would land in the middle of the file).

### Fill down

Select at least two visible cells in a column, or select one or more
column headers. Choose **Edit > Fill down values** to repeat the top selected
value in each column. It overwrites the selected cells below, including
clearing them if the source is blank. Hidden rows and columns and
unselected cells stay as they are. This copies values, not formatting
or formulas. Undo the whole fill in one step.

You can also find **Fill down values** through **Find a command** and assign a
shortcut in Settings. The existing Duplicate row shortcut is unchanged.

### Fill right

Select at least two visible cells in a row, or select two column headers.
Choose **Edit > Fill right values**. Each row copies its leftmost selected
value to the other selected cells. A blank source clears them. Hidden
rows, hidden columns and gaps in the selection stay untouched.

This copies values, not formulas or formatting. One Undo restores the
whole fill. Find the command by name or bind it in Settings. Reload keeps
its existing shortcut.

### Calculate a formula for specific rows

Open **Columns > Insert column**, or find **Formula row scope** through
**Find a command**. Enter a formula starting with `=` and choose the
output rows:

| Scope | Output rows |
| --- | --- |
| Selected visible rows | Selected rows or rows with selected cells; without a multi-selection, the visible current cell's row |
| Visible filtered rows | All currently visible rows, excluding hidden rows |
| Current loaded page | All rows loaded in the current window, including rows hidden by local filters |
| Whole loaded table | The complete table, when the tab has loaded the whole source |

**Preview (sample)** shows the selected scope, its row count and up to
three results. Use **Add** to calculate for the previewed rows. Changing
the target rows, the input or the output type requires a fresh preview.
References such as `A1` still start at the first row of the loaded page;
none of these scopes renumber formula references. On a complete local
table, rows outside the scope stay blank in the new column and one
**Undo** removes the entire column. A partial window or a live database
view opens a separate result tab with row positions from the loaded
view. It does not change the source or request more rows.

### Calculate on a full DuckDB source

Open a local DuckDB base table, then find **DuckDB full-table formula** in
**Find a command**. Use **COUNT(*)** for the number of source rows or choose
**COUNT**, **Unique (COUNT DISTINCT)**, **SUM**, **AVG**, **MIN** or **MAX** with a column.
**COUNT** counts values other than NULL. **COUNT(DISTINCT)** counts each
different non-NULL value once, using DuckDB's comparison rules for the column.
An empty string counts; the formula does not clean or normalise names.
An exact distinct count has a memory limit and does not spill to disk.
If a wide count runs out of memory, eligible text or integer columns are
counted in several disjoint passes. Generated columns and columns in tables
with a declared collation do not use this fallback. No partial count is shown.
Sums and averages require numeric columns;
minimum and maximum also support dates.

Choose **Whole source table** even if it is only partly loaded. In paged
DuckDB tables, **All rows kept by the DuckDB filter** uses the applied
filters across all pages. Pending or unsupported filters block that
scope. A local filter on an ordinary loaded tab is not sent to DuckDB.
You can choose the whole source explicitly instead.

The result tab records the scope, function, exact row count and native
DuckDB result type. Wide integers and decimals are not rounded to fit a
spreadsheet number. Averages follow DuckDB's type rules. The query
runs locally and read-only; it does not change the file or send anything
to a remote database. Changed or edited sources and a non-empty DuckDB
write-ahead log are refused rather than using a different snapshot.

### Match an event to a historically valid record

Use **Time-valid relationship** in the Relationship map or **Find a
command**, starting from the event table. Choose a complete history
table and at least one exact key pair. Text and numeric keys are
distinct: a text ID such as `001` is never a number. Choose the event
date and the two date columns delimiting each historic period. An event
on the start date is included, but one on the end date is not. A NULL
end in a present cell leaves the period open. Invalid dates and
reversed or empty periods cannot prove a match.

The result shows each checked event and whether its date fell in a
unique period, a gap or multiple periods. An invalid period for the
same key blocks a unique result even when a different period appears
to match. Sources and row numbers identify the evidence; up to two
history rows show their bounds. You can include a value such as the
company name from a unique hit. An ambiguous row gets no chosen value.

Check all events, including hidden rows, or only the visible current
event. Both tables must be fully loaded and stay unchanged during the
check. Tables with partial coverage are refused. Reports are limited to
250,000 events and 2,000,000 history rows, with additional bounds on
memory use. Nothing is written back. An open event tab remembers its
last choices for the session.

### Review conflicting values by source priority

Open **Review source priority** in **Find a command**, or turn on
**Verify identity and use source priority** in **Merge versions**.
Choose complete open tabs or local CSV, TSV, Parquet or Excel files,
then choose the exact key columns. For a database table or a specific
Excel sheet, open it as a tab first. In this mode, position and
duplicates cannot identify a record, and numbers never stand in for
text IDs. Mismatched source types or a changed source block the merge.

Rank the sources, with 1 highest. Preview the suggestions and confirm
the ranking before opening the merged table. A source without a value
does not decide the conflict. NULL and empty text remain separate
values. Equally ranked conflicting values and decisions about deleting
entire rows still need a manual choice. Manual choices take precedence;
changing the ranks or keys clears the priority approval.

**Source evidence** lists each original alternative, source, rank and
decision. Opening the resolved merge also keeps the evidence in a
separate tab. Neither tab writes back to any source. The existing
manual merge and Git-index workflow are unchanged.

### Check formula dependencies before applying

In the relationship formula form, open **Show formula dependencies**
before adding or refreshing a column. The arrows point from a formula
to what it reads, including keys, output values used downstream and
filter columns. The details show the actual tab and column. Two tabs
with the same display name do not count as the same source.

For a verified plan, the calculation order lists dependent formulas
after their inputs. A group of formulas that depends on itself, an
unverified binding or an incomplete graph blocks the operation.
Refreshing an existing column can expose a cycle when another formula
has taken the place of one of its inputs. A prospective cycle is not
proof that the original values had a cyclic history.

Use **Formula dependencies** in **Find a command** to inspect a
relationship formula from the current session in read-only mode. These
checks cover tracked relationship formulas, not the contents of Excel
workbooks, scripts or SQL expressions. The graph itself does not rerun
any formula or change its result.

### Compare and restore named formula versions

Open **Find a command > Formula versions**, name the active stand, then
choose **Save active version**. A stand includes the tracked relationship
formulas in all open tabs for this session. To try a different value column
or aggregation filter, select a saved version, open **Create a variant from
this version**, choose the formula, change its input, and save under a new name.

Choose **Preview version** to compare definitions, calculation order, and
affected row counts. **Apply previewed version** recalculates the entire
group on current data. To roll back, preview and apply the previous named
stand. This does not restore old records or write back to sources. A changed
group, replaced input, manual result edit, cycle or read-only output blocks
the whole apply. The group operation does not enter ordinary table Undo:
use the previous named stand to roll back definitions and results together.
Delete obsolete saved definitions to make room for a new stand; this does
not change any table. Versions disappear when DBMaster closes.

### Set formula test cases before applying

Select a row in the destination table, then choose **Check relationship
changes** from **Find a command** and open **Formula test cases**.
Give the case a name and choose its expected value and status. You can
take both from the saved result, or enter a typed scalar and choose a
specific status. Text `11` is not the integer `11`; NULL is not empty text.

Refresh and formula-version previews check these cases using recalculated
values, including new upstream results in a multi-tab version. If a case
fails, the whole apply is blocked. A missing, ambiguous or moved source row
and a manually edited result or status are not treated as passing.
After adding or removing a case, preview again. Cases are checks on the
tracked formula in this session, not a snapshot of the table or a separate
set of cases per named version.

### Export a model package without records

Use **Find a command > Export model package**. Include the current single
lead search, the tracked relationship formulas, or both. A package retains
selected source roles, field mappings, nested search rules and formula
dependencies. Search text, scope filters and typed comparison values become
parameters to fill later. File paths and table bindings must be supplied
again; no records, credentials, saved result values or test cases are written.

Preview the exact JSON before saving. Local source labels in the preview
are not in the file. Only model column names, data types and structural
settings are retained. The export only writes a new local JSON file; it
cannot overwrite an existing file. This command exports the model, not the
results, and does not apply or import it.

To keep reusable names, enable **Named parameters (V2)** and make a
preview. The proposed names come from each input's role, not the
current value. Edit them and preview again before saving. Names
must start with a lowercase ASCII letter, be unique and use up to 40
lowercase letters, digits or underscores. Do not put customer data in
names. Values still have to be provided on import. Leave the option
off to export the older V1 format.

### Preview and import a model package

Choose **Find a command > Import model package**. Open a version 1 or 2 JSON
package, then bind each source role to an open tab or file, and each required
column to a compatible column. **Suggest exact column matches** fills only
unique names and types and never chooses the source tabs. Fill the typed
parameters explicitly. V2 shows the saved names next to the type and purpose.
None of these steps writes to the tables.

Preview shows new formula values and statuses in dependency order. The
read-only lead preview compares the same lookup with current mappings and
then with imported mappings and formula outputs. Whole files and larger
loaded tabs run in the background. Clean, paged CSV and TSV tabs without
calculated model outputs are compared across the original file, not just
the visible page. Edited tabs still use the loaded rows. When both are selected, they share one
ranking. The preview uses the lead view's grouped rows, result filter and
sort order. Review shows only ambiguous rows. The change count is for
visible evidence, not for individual row cards. Position changes are listed separately for cards that can be matched unambiguously, with up to three examples. A separate count shows cards whose
verified company or city context changes. Examples identify the card and the
kind of context, without repeating contact values. Cancel stops the preview
without applying the model. Changed
sources invalidate the preview. If relevant rows were not covered, no change
count is shown. A source notice indicates which mapping could not be checked,
and names files or tabs that were omitted by the preview limit. Conflicts are
listed separately and block the whole import. After confirmation,
DBMaster adds only new result columns and installs the lead model for this
session. It does not start the search or write to the original files.

### Search companies by a former name

Open Lead search and choose **Company aliases**. Enter the current company
name and one alternate or former name per line, then save the local group.
Search one spelling to find the other known spellings in the company field.
The source value and original-row link are unchanged. An alias hit is
labelled separately from a spelling correction and does not change exact
identifier priority. A name assigned to multiple companies is not expanded.
The alias list is local to this installation and is not included in exported
model packages. Alias expansion applies to a single lookup, not to the
separate batch input or nested rule terms.

### Search one lead result type

In the single-query Lead search, choose **People**, **Companies**, or
**Locations** under **Result type** before searching. DBMaster selects the
matching fields before ranking and limiting results, using the field
roles configured for each source. A location must match exactly after
normalization. A name or company can tolerate a typo; a company can also
match a registered alias.

**All** keeps the standard exact email and ID phase. If you enter only
details, the selected type's detail supplies the search term and the
others remain same-row filters. In a rule-only search the selected type
limits displayed witnesses without changing the rule. Saved searches
and portable lead models keep the selection; old saves default to **All**.
The batch form keeps its own search mode.

### Copy what the table shows

**Copy** and **Copy as** leave out filtered or hidden rows and hidden
columns. Hidden rows and columns close up in the output. Within a free
selection, visible cells that were not selected stay blank. **Cut** clears
only the cells it copied. One **Undo** restores the whole cut. Paste still
starts at the destination cell; it does not skip hidden destination cells.

### Copy as

**Copy as** (under **Edit**, and in the cell / row right-click menu) copies
the same selection in another format. Pick one of four:

- **Markdown table**: a GitHub-flavoured Markdown table with the column
  headers. Pipe characters and line breaks in cell values are escaped so the
  table stays well-formed. Handy for a pull request, issue or Markdown doc.
- **IN list**: the selected values as a SQL list, ready to paste after
  `WHERE id IN` in any database tool:

  ```sql
  ('A-17', 'B-22', 'C-09')
  ```

  Empty cells are left out and a value that appears twice is listed once.
  Text is quoted, with any `'` inside it doubled. Numbers stay bare, but only
  when every value is a number: one text value quotes them all, so a code
  column holding `007` keeps its leading zero.
- **JSON**: an array with one object per row, keyed by column name. Numbers
  and true or false stay typed, empty cells become `null`, and a repeated
  column name gets `_2`, `_3` and so on. A struct or list cell stays a
  structure.
- **SQL INSERT statements**: one `INSERT` per row with quoted names and
  values. The table is named after the database table, otherwise after the
  file (made into a plain identifier), otherwise `data`.

Markdown, JSON and INSERT take the selection the way Ctrl+C does and include
the column headers: selected rows, else selected columns, else the cells,
else the single cell. Cells outside a free multi-cell selection count as
empty. HTML is not offered, because the clipboard can only carry plain text
here. Each format has an unbound shortcut under **Settings > Shortcuts**.

### Selection statistics

The status bar shows **Count** and, for numeric values, **Sum** next to
the navigation box. Open that summary for **Avg**, **Min** and **Max**.
It covers the selected cells in the loaded, visible part of the table.
Filtered or hidden rows and folded columns do not contribute. **Count**
excludes empty cells; the numeric statistics ignore non-numeric values.

## Invisible characters

**View -> Show invisible characters** marks the whitespace inside text
cells, so a value that looks right but does not match can be explained
at a glance:

| Marker | Stands for                                                                          |
|--------|-------------------------------------------------------------------------------------|
| `.`    | a space                                                                             |
| `->`   | a tab                                                                               |
| `_`    | an unusual space: non-breaking, narrow, em or en space, ideographic space           |
| `\|`   | a character with no width: zero-width space or joiner, byte order mark, word joiner |
| `CR`   | a carriage return                                                                   |

Spaces at the start or end of a value, and every unusual character, get
a coloured background: those are the usual reasons why `Berlin` and
`Berlin` count as two cities. A space between words and a tab are only
marked, so you can tell whether a gap was made with spaces or with a tab.
The switch is remembered between sessions and changes nothing in the data.

## Sorting

Use the arrow button in a column header to cycle through ascending,
descending and the previous row order. Paired arrows indicate an unsorted
column. A single arrow shows the direction of the primary sort. You can
focus the button with Tab and activate it with Enter or Space. Editing another
column keeps the indicator. Clearing the sort moves edited cells back with
their rows. Editing the sort key or changing the row or column structure
resets the indicator.

On a database tab that holds only part of its table, the database sorts
the whole table, and the rows are fetched again in that order; see
[Analyses on live databases](analyses-on-live-databases.md#sorting-filtering-and-sampling).

### Sort text: letter by letter or natural

**Settings -> Table -> Sort text** decides how text sorts. The default,
**Letter by letter**, compares character by character, so `file10` comes
before `file2`. **Natural** counts the numbers inside text as numbers:
`file2` comes before `file10`, and `v1.9` before `v1.10`. Numbers and dates
sort the same either way. A database tab sorted on the server and a large
file keep letter order, and the status line says so while Natural is on.

### Sort by several columns

For a multi-level sort, open **Columns -> Sort by columns...**. The
dialog holds an ordered list of sort keys, each a column and a
direction (ascending or descending). The first key is the primary
sort; later keys break ties. Use the **^** / **v** buttons to reorder
the keys, **Add column** for another key, and **x** to remove one.
**Apply** sorts the table in place.

### Sort by your own order

Some values have an order of their own that neither A to Z nor
numbers give you: `Low, Medium, High`, `Bronze, Silver, Gold`, weekdays,
month names. Click **Custom order** beside a key in **Sort by columns...**
and a list of that column's values opens under the keys. Drag a value by
its handle, or use the arrows, to put it where its rows should go.

- **Weekdays** and **Months** put the values in calendar order, Monday
  and January first. They find short and long names (`Mon`, `Monday`,
  `Sept.`) in the language Octa is set to and in English. Values that are
  no day or month stay behind them.
- **Usual order** drops the list and sorts that key the usual way again.
- Values are matched ignoring upper and lower case.
- A value that is not in the list, for example one that turns up in next
  month's file, comes after the listed ones, in the usual order.
- **Descending** turns the list around; the values not in it still come
  last.
- The list shows at most 1,000 values. A column with more is no list to
  arrange by hand.

The order is part of the sort, so a [recipe](recipes.md) records it and
replays it on the next file, and the
[`read_table`](../mcp/tools/read_table.md) and
[`convert`](../mcp/tools/convert.md) tools take it as `order`.

**Custom order** is greyed out on a database tab sorted by the server and
on a file opened in large-file mode: those are sorted where the rows are
stored, and that knows only the usual order.

### Sorting from the menu

**Edit -> Sort rows -> Sort A -> Z** and **Sort Z -> A** sort the rows by the
column of the selected cell. They do the same as clicking that column's
header, and they are greyed out until a cell is selected.

### Sorting the columns themselves

**Columns -> Sort columns A -> Z** and **Sort columns Z -> A** reorder the
columns by name and leave the rows as they are. Handy for a wide file whose
columns arrived in no particular order. Both need at least two columns.

## Named views

Choose **View > Named views...** in a complete local table. Give the current
view a name and save it. After restarting DBMaster, reopen the same file and
sheet, then click the view's name. It restores column value, comparison and
colour filters, row sort order and hidden columns without changing the file.
When a reopened file has no colour marks or rules, the filter uses the
matching rows saved with the view. It does not repaint cells.

Views are stored locally for this file and sheet, independently of whether
DBMaster reopens the previous session. If the column layout changes, the view
won't be applied. Search, individually hidden rows and temporary mark or
duplicate filters aren't saved in a named view.

## Resizing columns

- **Drag the right edge** of a column header to resize it. Minimum
  width is 60 px; no upper limit.
- **Double-click the seam** between two column headers to auto-fit
  the left column to its widest visible value (header included).
- **Ctrl+Shift+W** (remappable) fits **every** column to its content.

Best-fit looks at every row the table shows, not a sample, and makes
room for the whole title and type in the header.

## Resizing rows

Rows resize the same way columns do, in the row-number gutter down the
left edge:

- **Drag a row's bottom edge** in the gutter to give that row its own
  height. The cursor turns into a vertical resize arrow over the seam.
- **Double-click that seam** to fit the row to its content, the same
  gesture as on a column-header seam.
- **Edit → Auto-fit all rows** fits every row at once, the twin of
  **Auto-fit all columns**. Its
  [shortcut](../reference/shortcuts.md#view) is unbound by default; give
  it a key under **Settings → Shortcuts**.
- **Drag the bottom edge of the `#` corner** to set the height of
  **every** row at once; double-click the corner seam to fit them all,
  hand-dragged rows included.

Heights are per tab and session-only, like column widths, and the "set
every row" corner stores one number rather than an entry per row, so it
costs nothing on a table with millions of rows.

Fitting a row means showing its whole value, so any of the fit gestures
switches **Settings → Table → cell line breaks** on if it was off; long
values then wrap inside the cell and each row takes the height they need.
The status bar says so. A row is measured when it first comes into view
and counts as one line until then, so on a long table the scrollbar
settles as you scroll.
Dragging a row taller by hand leaves that setting alone: with line breaks
off the extra space simply stays empty, as a column dragged wider than its
content does.

A wrapped cell breaks **anywhere**, not only at spaces. A minified JSON
value has no spaces to break at, so word wrapping alone would run it past
the column edge until the first space, which reads as not wrapping at
all. A table with a **single column** also caps that column's width to
the window: there is nothing to scroll sideways to, so a wider column
would only push its own text off the right edge.

## Reordering columns

**Drag a column header** sideways to reorder. The cursor changes to
a hand when you're over a draggable region; a drop indicator shows
where the column will land.

To rename a column, **double-click its header**. **Right-click** a
header for the data-type submenu (Int64 / Float64 / Utf8 / etc.),
which re-types the column in place, with values that can't convert
becoming nulls.

## Editing cells

**Double-click** a cell to edit it; **Tab** / **Enter** confirm and
**Escape** cancels. How values parse per column type, inserting and deleting
rows and columns, and undo / redo are on the [Editing page](editing.md).

## Zoom

The zoom level always shows at the right end of the status bar, 100%
included, between a **-** and a **+** button. Click either to zoom out or in
by one step, or click the percentage to go back to 100%. Under **View**,
the zoom section identifies the table as the target. It has the same buttons
and a **Reset (100%)** command. The zoom buttons in the ribbon and status
bar also name their actions for screen readers. The keyboard
does the same: <kbd>Ctrl</kbd>+<kbd>+</kbd> and <kbd>Ctrl</kbd>+<kbd>-</kbd>
step between 25% and 500%, and <kbd>Ctrl</kbd>+<kbd>0</kbd> goes back to
100%. A step is 5% unless you change it under
[**Settings > Appearance > Zoom step**](../reference/settings.md#appearance),
anywhere from 1% to 25%. Zoom changes the table's text and automatic row
and header heights. Menus, the ribbon, tabs and the status bar stay the same
size. Zoom keeps the current row in view, separately for each split pane.
DBviewy remembers the zoom when you restart. To change the base text
size of the whole app, use **Font size** under
[Settings > Appearance](../reference/settings.md#appearance).

## Number display (separators and rounding)

Numeric columns (`Int*`, `Float*`) render with **thousand separators**
by default, e.g. `1,234,567.89`, and so do the numbers in
[SQL results](sql.md#result-rendering). This is a display-only convenience:
saved and exported files, the CLI, and the MCP server always carry the
raw values. Turn it off, or switch between **English** (`1,234.56`) and
**European** (`1.234,56`) grouping, under
[**Settings -> Table View**](../reference/settings.md#table-view)
(**Thousand separators** and **Number style**).

For a per-column rounding format, right-click a numeric column
header and pick **Number format...** (also available as
**Columns -> Number format...** for the selected column). The dialog
applies changes live as you edit (no Apply step), and is movable
and resizable. Choose:

- **Decimals** - type a number, or leave empty for `Auto` (natural
  precision). A positive count fixes the digits after the decimal point
  and pads with trailing zeros (so `2.5` shows as `2.50` at two
  decimals). A **negative** count rounds *before* the decimal point,
  e.g. `-2` rounds to the nearest 100.
- **Rounding** - `Normal` (round half away from zero), `Up` (toward
  positive infinity), or `Down` (toward negative infinity).
- **Apply to columns** - a checklist of every numeric column lets one
  format configuration round several columns at once. Selecting multiple
  columns before opening the dialog pre-checks them; **All** / **None**
  toggle the whole list. Unchecking a column drops its format. Drag the
  dialog taller to see more columns at a time.

Number formats are display-only and per tab (session-only). When
you **Save** a tab that has a rounding format, Octa asks whether the
file should carry the rounded values or the full-precision
originals - see [Saving](saving.md#rounding-on-save).

## Lazy row loading (large files)

Above the large-file threshold (2 GiB by default), DuckDB files
(`.duckdb`, `.ddb`) open read-only, straight from the original database.
Choose one or more tables if the file contains several. Each tab loads
100 rows at a time; search, filters and sorting query the full table.
There is no full import or temporary Parquet copy.

For streaming formats (Parquet, CSV, TSV), Octa loads the first
**2,000,000 rows** at open and keeps loading the rest in the
background as you scroll. The status bar shows a busy spinner during
background load.

The 2 M default is the **initial-load row cap**, configurable under
[**Settings → Performance → Initial-load row cap**](../reference/settings.md#performance).
Raising it improves first-paint completeness on giant files at the
cost of more memory; lowering it makes the initial open faster. Tick
the **Unlimited** checkbox next to the input to load every row up
front (recommended only when you have RAM to spare).

Parquet files with very many row groups (> 32,767) fall back to a
DuckDB-backed reader automatically, so they open without manual
recompaction.

Files smaller than the cap load entirely on first open, with no
streaming.

## Take a value from a related table

Open the destination and reference as separate, fully loaded tabs. In the
destination choose **Insert Column → Look up a value from another tab**.
Pick the key in each table and the value column in the reference. For
example, choose the company ID on both sides to bring a company's segment
into a lead list. The lookup is exact: text “001” is not the whole number
1, and text is matched as stored, including case and surrounding spaces.

**Check relationship** previews matches with their reference row and shows
counts for missing and ambiguous keys. Duplicate IDs never pick the first
row. By default an ambiguous match blocks insertion; you can explicitly
leave the value NULL instead. Missing and blank keys can also be set to
block insertion. A status column distinguishes these cases from a matched
reference row whose value is NULL. A change to the checked data requires
a new preview. The lookup, refresh and model previews label result types:
text “0”, numeric zero and NULL are distinct. A matched empty string is
shown as empty text, not NULL. Date, timestamp and boolean lookup results
keep their original type when applied, refreshed or imported from a model.

**Add** inserts both columns as one undoable edit in the destination
tab. The reference tab and the original files are not changed. The
result is a snapshot, not an automatically refreshed cross-sheet
formula. For a database-backed destination with a new schema, export
the result separately. A partial page cannot stand in for a complete
reference or destination. API tabs are excluded because DBMaster cannot
verify that they contain every page.

### Count or sum related rows

In the same dialog, choose **Count rows** or **Sum values** to use a
one-to-many relationship. For example, count a company's open cases by
filtering the reference tab on its status column. The optional **Filter
reference rows** test compares one typed value exactly: text, whole number,
boolean, or NULL. Text is not converted into another type.

To go straight to grouped counting, open **Find a command** and choose
**AND/OR groups for related rows...**. The command opens a draft for the
active table. With one fully loaded reference tab it selects that tab;
with more than one, choose the reference yourself. Nothing is written
until you check the relationship and add the output.

Choose the filter column first. The comparison menu only offers typed
comparisons supported by its declared type. Switching columns does not
replace a comparison you already chose.

Use **Timestamp threshold** for timestamps without a time zone, for example
`2026-03-01 09:30`. Date, time and fractional seconds are compared together.
Text, dates without a time, and zoned timestamps are not converted.
Find the grouped editor by searching for **Timestamp threshold**.

Use **Clock threshold** to compare declared time-of-day columns, for
example to count open requests before `09:30`. A night shift can combine
`>= 22:00` and `< 06:00` in an OR group. Durations, dates, timestamps and
text are not converted. Fractional seconds are compared without rounding.
Find the grouped editor by searching for **Clock threshold**.

Use **Date threshold** for a typed date column. For example, count open
invoices on or after `2026-03-01`. Use a date in year-month-day order.
Text and timestamp columns are not converted to dates. Find the grouped
editor by searching for **Date threshold** in Find a command.

Use **Decimal threshold** for a Decimal128 reference column. For example,
count open invoices where the amount is greater than `10.05`. Use a point
or comma, without thousands separators. DBMaster compares without rounding,
even if the threshold has more fractional digits than the column. It does
not convert a text or floating-point column into a decimal column.

Enable **AND/OR groups** to combine typed comparisons, for example
`status = "open" AND (region = "DE" OR region = "AT")`. The group menu
also offers **Text: contains** and whole-number comparisons `<`,
`<=`, `>` and `>=`. Contains takes a non-empty literal, with case
and accents preserved. The number comparisons do not convert text
or decimals to integers. A row is counted
once even if it matches both branches. The preview numbers the
conditions and shows which ones contributed for sample rows. You can
use up to six conditions in four group levels. Grouped filters stay in
DBMaster; exporting them as a model package is not supported.

Counting uses every included row. It returns zero for no related rows or
no rows that pass the filter; the status tells these cases apart. Summing
uses the stored decimal digits. NULLs and empty text do not contribute,
and an all-blank group produces NULL, not zero. Invalid amounts or sums
that cannot be represented exactly block insertion by default. You can
explicitly choose NULL plus status for those groups instead.

The preview shows example reference row numbers, how many rows joined,
and how many passed the filter. With sums it also shows the number of
numeric values (including how many are zero), NULLs, empty text and invalid
amounts, with an example reference row for each kind present. The amount and status columns
are inserted together. If the checked keys, filter cells or amounts change
before you add the columns, DBMaster asks you to check the relationship again.

### Check changes before refreshing a relationship calculation

With the destination tab active, open **Find a command** and choose
**Check relationship changes...**. Or open **Insert column**, choose
**Look up a value from another tab** and select an existing output.

**Check changes** uses the original lookup, count or sum, including
the reference filter. It shows counts and examples of old and new values
and statuses without editing the table. **Apply** changes only eligible
rows in the destination tab. If either the result or status differs
from the last calculated pair, both cells are protected. Undo after
applying restores the preceding values; those restored pairs are also
protected if they differ from the last calculation.

The original tabs, destination keys and result columns must still match.
A moved or renamed input can still be used when its identity is verifiable
from this session's edit history. Check the old and current input names and
the type in the preview before applying. An identically named replacement,
duplicate current name, or changed input type cannot take its place.
Model package export uses the current verified input names. Imported models
still need explicit bindings on the new tabs. Renamed or re-created outputs
need a new calculation. If the destination key order has changed or a new total would
lose digits in the existing column, create a new result instead. If
an input or output changes after the preview, check again before applying.
The recipe is kept only for the current session, not in the file. The
reference stays unchanged. Apply does not save either tab to disk.

### Show the sources of a calculated result

Select a row in the result tab. Open **Find a command** and choose
**Show formula lineage**, then select the saved result and press
**Show formula lineage** in the dialog. The evidence opens in a separate
tab and also works in read-only mode. It shows the result and status, the
input key, the matched reference rows, and the value and filter cells
that were read. A row excluded by a filter does not supply a value. A
duplicate lookup key shows candidates without choosing one.

If an input is itself a tracked relationship formula, the report steps
into its confirmed inputs. It does not substitute a different relationship
or infer missing history. Changed snapshots, superseded formulas, manual
overrides and missing tabs are marked as unproven, even if a recalculation
would return the same value. A refresh with changed inputs confirms only the
rows it actually rewrote. Re-created input columns and restructured rows
do not inherit proof. The report uses current session evidence, not saved
formulas from arbitrary workbooks. Long paths and large groups show
explicitly limited evidence rather than claiming every row was shown.

## Lead lookup across DuckDB tables

Choose **Lead lookup** in the **Multi-search** panel (**F6**).
**Sources and scope** lets you select open files or tabs and narrow by exact
schema, table or sheet name, and identity column. Blank fields do not restrict
the search. DuckDB and eligible local SQLite files are searched read-only
across their ordinary tables, including rows beyond the current page.
SQLite uses schema `main`. Views, virtual tables and generated columns
are not queried. Unsaved changes in any open tab for that SQLite file
switch its search to the open tabs rather than the file on disk.

A local XLSX or XLSM can search all its eligible worksheets from one
opened tab. To restrict it, enter a sheet name under **Table/sheet**.
Stored text IDs keep their leading zeroes. A formula contributes only its
saved result, without recalculation. A missing result cache in a relevant
cell prevents a complete check. Unsaved edits in an open tab switch that
workbook's search to its open tabs. Older Excel formats use loaded rows.

For an eligible local CSV or TSV, DBMaster can read beyond the loaded
page without loading the file into a tab. The file must have matching
headers and a consistent record width. CSV, TSV and TAB accept UTF-8 or
UTF-16 (little- or big-endian with a byte-order mark). This also works
when opening a file in a table tab or loading it with regular `--sql`
file import. UTF-16 tabs load more rows by replaying the input rather
than seeking UTF-8 offsets. Saving to an existing marked UTF-16
destination preserves its byte order; a new CSV or TSV uses UTF-8.
You can also add those files compressed with gzip or Zstandard. DBMaster streams them
without extracting them to disk. The decompressed-size limit in
**Settings → Performance** applies. Opening an original row may take
longer near the end of a compressed or UTF-16 file because the stream
is read again. Eligible local Parquet files
can also be searched across all row groups. DBMaster decodes the identity
and rule columns, not the whole table. It preserves text IDs and exact
integers, including unsigned 64-bit IDs. A relevant unsupported cell
type or an invalid read makes coverage incomplete. Files with pending
local edits search their loaded rows instead. **Search coverage** flags
partial tables and sources that change while the search is running.

Enter an email, record ID, company, or person name. Person fields can match
`Schmidt, Anna` with `Anna Schmidt` in single and batch searches, including
when a name contains a typo. The result retains the spelling in the source.
This is name evidence, not proof of identity. Company names, emails and IDs
do not use this name-order rule.

Open **Detailed search**
to combine name, company and city. You can leave the main input blank in this
mode. Every supplied criterion must match the same row before ranking:
names and companies allow a few edits; city uses normalized equality.
Coverage lists sources missing a required field. Invisible rows outside the
current page can still rank for DuckDB, SQLite, Parquet and eligible
Excel or CSV/TSV files. SQLite, Parquet and workbook matches identify the
source and field without jumping to a row.
CSV/TSV matches can open the source tab without jumping to a row on disk.

In an email column, a comma- or semicolon-separated list of bare addresses
can provide exact evidence for a whole address. Every entry must be an
unquoted address with a dotted domain. The stored cell can be up to 2,048
UTF-8 bytes, including any outer spaces. The original cell can be checked at the source.
Lists never offer a contact shortcut.

Recognized email and ID columns are checked exactly first. Email ignores case and outer spaces;
IDs preserve case and leading zeros. A long technical identifier with an
exact ID match still checks for the same normalized name, but skips
fuzzy name scoring. Names can otherwise match accents, punctuation and a
small number of character edits, including adjacent transpositions.
For very short names, DBMaster only suggests a swap of two neighbouring
letters in a three-letter A–Z name. For example, `SKA` can suggest `SAK`,
but not `SKY` or `SK`. This also applies to batch searches and name criteria.
Each result says why it matched and names the file, schema, table and column.
The list shows up to 60 results. **Exact** and **Similar** filter the
results. With **Evidence kind**, narrow the displayed results to emails,
IDs, companies, people, cities or email domains. You can combine that
choice with **Result source** without running the search again. The
single-search review table uses the visible evidence, but conflicts
with hidden evidence still count. The separate candidate comparison
shows all evidence for its two selected rows. In a batch, the kind filter only affects
the evidence for the selected input; its status and batch export stay the same.
**Original row** selects the verified row, including a DuckDB row
outside the currently loaded page. DuckDB opens a read-only page at that row.
In a loaded tab, reordering is fine; changed or indistinguishable duplicate
rows are not selected. Existing filters stay in place. If a row is hidden
or the file has changed, verify it in the source or run the search again.
**Source tab** still opens a loaded tab when the row cannot be verified.
The **Cancel** button interrupts the query.

On systems where DBMaster can check file identity, repeated simple DuckDB
name or company searches can reuse recent fuzzy matches for an unchanged
source. This also applies if two queries have the same normalised spelling.
IDs and emails are checked anew. Detailed filters, rule searches, and
loaded tables do not use this shortcut. Changes to the DuckDB file or its
write-ahead log invalidate the saved matches. The bounded cache is kept in
memory for this session; it does not write an index to disk.

### Check a list of IDs or emails

Open **Lead batch search** under **F6 → Lead lookup**, or find it by name in
**Find a command**. When switching from an explicitly typed company or person
search, an empty batch form takes that query and keeps the selected sources
and fields. It waits for you to start the search. Email and non-name queries
can likewise fill the exact mode. A previous batch draft is not overwritten.
Choose **Mixed list** for up to 32 emails, IDs, company names and person
names in the same paste. Exact emails and IDs come first for each input.
Name suggestions, with their own sources, come afterwards. An email or
a machine-like ID is not treated as a name. Sending a recipient to the
mail app still requires a separate exact search.
Use **Detailed search** or the nested AND/OR rule builder to narrow
every input to matching source rows. The conditions must hold on the
same row and are checked before results are ranked. Missing filter
fields leave source coverage incomplete. Select a result to see which
rule branches its original row satisfied. The redacted review export
uses numbered conditions instead of private rule values. Contact actions
require an unfiltered exact search.
In exact mode, paste one ID or email per line, up to 500. Use **Search**
or Ctrl+Enter (Cmd+Enter on macOS). Exact IDs keep their case, spaces and
leading zeroes, including when a batch mixes text and integer IDs; email ignores case and outer spaces, not accents. A mixed-alphabet batch can skip unrelated ASCII addresses in open tables
and file scans without changing the exact comparison. A
verifiable exact email in an open tab can open the original row, including
an address with non-ASCII characters. If the same input matches an
email field and a literal ID, the email evidence is shown first. Two fields
on one verified row count once, but another matching row still makes the
result ambiguous. The preview and review export use the same order.
Repeated input lines
stay visible and share the same check. File-only CSV and TSV batches can read
complete files even when the search panel is not redrawing. If you have
unsaved edits, the search uses the loaded table instead. Switch **Mode** to **Company names**
or **Person names** to check up to 32 names at once. The result uses the
same normalisation and edit distance as single search. While a batch is
running, completed tables or sources can show up to twelve preliminary
matches, one per distinct input. Their order may change. The preview
cannot be used to open original rows, export or take contact actions.
The closest
matches appear first with their source, field and character distance.
The company batch also uses saved company aliases. Normalised exact
names rank before explicit aliases, which rank before spelling
suggestions. Ambiguous alias names are not expanded. Changing the
local alias list makes earlier company batch results stale.
For compatible DuckDB tables, repeated raw spellings are processed once
whilst the original rows for each retained witness remain available. On
DuckDB scans that use either name dictionary, the text filter runs on those
groups rather than on every repeated source row. This also covers eligible
nested names and byte-exact grouping under a non-binary collation.
An exact **ß/ss spelling variant** outside the ordinary name edit budget can
appear separately with its original source. It has no rank or score and
does not change existing matches. Names are suggestions, not confirmed identities. When the first two hits share one
spelling, the best different spelling is shown separately if available.
The original two witnesses remain visible. Use **Filter by status** to show
one result, items that need review, missing results or incomplete checks.
An incomplete check is not a confirmed miss, even when it already has a
suggestion. The filter keeps input line numbers and duplicates. The default review export includes the whole batch. In the export dialog, use
**Preview visible batch rows** to include only the filtered input lines and
their evidence. Source coverage still describes the whole search. A term with no letters
or digits is marked as uncheckable. Clear any detailed filters or rules
from single search before running a batch.

Choose up to 32 sources and use the schema, table and identity column scope
to narrow the check. DuckDB and eligible SQLite files check the original
base tables. SQLite also checks its write-ahead log before accepting a
result. XLSX and XLSM check the selected worksheets in the file.
Eligible local CSV, TSV and Parquet files are checked to the end and
their file version is verified.
An invalid record or a changed source prevents a complete check. Other
tabs check loaded rows including pending edits. A missing result is only reported
when the selected scope could be checked. If some sources lack identity
fields, contain only loaded pages or fail to read, remaining entries are
marked as not fully checked. Multiple matching records are not merged.

Select a result to see the closest matches and their reasons. The name
modes may show an extra witness when the two best field matches do not
prove that they refer to different rows. Use **Original row** for a
verified native witness or a verifiable ID, company or person match in
an open tab, including unsaved edits. The name modes show company and city
while their original row and field bindings still match. If the tab was sorted,
DBMaster finds the original row again; it stops if the row changed or
identical rows cannot be distinguished. **Source tab** opens the tab without
selecting a row. The list and results stay in memory; no source is modified.

This mode detects standard identity headers; it does not guess whether
arbitrary notes or text columns contain an ID. Use **Map identity fields** to change the automatic role of a field in a
selected file and table or sheet. Choose ID, email, company, person, city
(context only), or ignore. **Save mapping** stores column names in local
DBMaster preferences; it does not change the source or save cell values.
Mappings on tabs without a file last only for the session. A new search
applies your changes. Reset individual fields to **Automatic** to undo an
override.

Where DBMaster can verify a matched source row, it adds company and city
from that row. Hover over the context to see its source field. Field matches from the exact
same verified row share a card. Records sharing an email are still separate:
a shared inbox does not establish someone's identity. **Review** shows
these records, equal names, and repeated IDs without a shared namespace.
A shared-address or scoped-ID group highlights different reported names,
companies and cities. When a name is the search term, verified email and
configured ID fields on the matched row can still supply comparisons.
In loaded tables a scan position can distinguish rows for this display;
it is not a bookmark for opening a row.

For IDs issued by the same system, name the system under **ID namespaces**
in the field editor. Equal IDs are compared only for the same, case-sensitive
namespace. Leave the namespace blank for unrelated imports or unknown
origins. DBMaster saves labels locally, not the IDs themselves. These groups
compare only retained search evidence and never merge source records.

The **Rule builder** combines conditions for name, company and city using
nested **AND** and **OR** groups. For example, require a company similar to
“Martha Corp” and either Berlin or Hamburg. You can run rules on their own
or use them to narrow a search term. Conditions are checked before ranking
and refer to the same source row, not to values from different records.
Each result shows the branches that passed. A missing field cannot match;
other branches of an OR can still pass. Search coverage lists missing
fields per source. A rule can contain up to 12 conditions in four levels.

Use **Saved searches** to name a search and explicitly save its terms, detail
filters and rules, selected files and sheets, result filter, and sort order. Templates
stay in local DBMaster preferences; they do not save matched rows. Reopen
the original sources, then choose **Apply** to review the settings or **Run**
to search. A missing file, closed sheet, or ambiguous duplicate tab prevents
the template from running. **Detach template scope** lets you change sources
deliberately. Unsaved tabs cannot be included in a saved template. If a
file link now points to a different file while its old tab is still open,
reopen the intended file; the old tab will not substitute for it.

Sort retained result cards by **Match quality**, **Source**, or **Company**.
Exact email and ID matches still appear before name matches, and exact
names remain ahead of similar names. Sorting changes the display, not which
candidates are kept.

Regular **Multi-search** remains available for literal and regex searches,
and for other formats.

### Export results for review

In **Lead lookup** or **Lead batch search**, choose **Lead review export**
and **Open preview tab**. A single-search report uses the currently visible
matches, including their filter and order. A batch report includes an
additional spelling as a witness with a blank `witness_rank`, after the two
ranked witnesses. The batch report keeps the input
order, including repeated lines, no matches and incomplete checks. Both
include source coverage and the reasons for matches.

By default, the report omits inputs, match values, source names and paths.
Source aliases link rows within the report. Select **Include private values**
only if the recipient should see those values. Formula-like text and links
are prefixed with `text: ` so spreadsheets treat them as text.

The preview is separate from the source and does not create a file. To keep
it, use **Save As**. Choose Excel to preserve leading zeroes in IDs. The
report reflects the last completed search; run it again to refresh the data.

## Right-click context menu

Right-click a cell, a row number or a column header for the actions that
apply there (copy, mark, insert, delete, move, rename, change type, hide,
filter, value frequency, number format). The full list is on the
[Editing page](editing.md#right-click-context-menu).
On a cell that holds raw bytes, **View contents...** shows what is inside:
see [Binary cells](binary-cells.md).
On a cell whose text is the path of a file, **File** acts on that file:
see [File paths in cells](#file-paths-in-cells).

## Fill a selection with one value

Select cells or column headers and choose **Edit > Fill selection with
value...**. The same action is available in **Find a command**. This
works with scattered cells, including the result of **Select blank
cells**. A filter or hidden column does not add targets, and selecting
row headers alone does not authorise writing into whole rows.

The preview shows the selected scope, the number of cells that will
change and up to three before/after examples. Enter a literal value.
It must fit all selected column types; a bad value prevents the entire
fill. For example, `001` stays `001` in a text column, and a date like
`2024-02-29` stays a date in a date column. A blank input does not clear
cells. In a text column, pasted line breaks and tabs stay part of the
cell value. Use **Shift+Enter** to type a line break. Unlike a cell edit,
this command does not evaluate formulas.

Choose **Fill** to apply. Nothing changes if you cancel or if the
selection, values or permissions changed since opening the preview.
One undo restores all changed cells. Write-back to a database still
requires a separate Save. The preview is limited to 50,000 cells and
8,192 bytes per input. Oversized input is rejected, not shortened. Very
large selections may also exceed the preview's memory limit.

## Selection stats

Selecting more than one cell adds a pill to the right side of the
status bar summarising the selection:

- For numeric selections: **Count**, **Sum**, **Avg**, **Min**, **Max**.
- For mixed or non-numeric selections: just **Count**.

The selection sources fall through in the same order Ctrl+C uses:
multi-cell (Ctrl+Arrow) first, then row selections, then column
selections. A single-cell selection keeps the existing Cell / Type
info pill instead.

## Focus cell guides

Choose **View > Focus cell guides**, or search for it in **Find a command**.
Two lines trace the row and column of the active cell. The outline moves
with your selection as you use the arrow keys or click a cell. The lines
do not select the rest of the row or column, change cell colours, or edit data.
The guides also work in read-only tables.

The switch is off by default and applies only to the current tab in this
session. Each split pane shows guides only while the active cell is visible
in that pane. If filtering or hiding removes the cell from view, the guides
disappear. Table zoom changes their position with the grid, not the menu.

DBMaster's guides are inspired by [Focus Cell in Excel](https://techcommunity.microsoft.com/blog/ExcelBlog/focus-cell-is-now-generally-available-everywhere/4303454).

## Freeze columns

Right-click a column header and pick **Freeze columns up to here** to pin
that column and every column left of it, exactly like freezing panes in a
spreadsheet. The pinned columns stay visible at the left edge while the
rest of the table scrolls horizontally underneath, so an ID or name column
never scrolls out of sight in a wide table. A thin separator marks the
boundary; **Unfreeze all columns** in the same menu reverts.

The freeze is per tab and session-only, like column widths. If the window
gets too narrow to keep the whole frozen band and still scroll, Octa
temporarily pins fewer columns and restores the full band when there is
room again.

## Split view

**View → Split view** cuts the table into two bands, one above the other,
so you can keep row 12 in sight while you read row 900,000.

**View → Split side by side** does the same the other way round: two bands
next to each other, so you can read the first column beside the last one.
Freezing columns solves part of the same problem by pinning the leading
columns; this frees both bands to sit anywhere in the table.

The two entries are checkboxes and are mutually exclusive: clicking the one
that is not showing switches orientation in a single click, and clicking the
active one turns the split off.

**Every band scrolls on its own, both up and down and left and right.** Two
bands showing the same cells would be no use, so nothing is locked together:
band 1 can sit on the first columns of row 12 while band 2 reads the last
columns of row 900,000. Each band has its own scrollbars, and dragging one
moves that band alone. Drag a divider to resize the bands either side of it;
no band can be squeezed below about 80 pixels.

**Hold Alt and the wheel moves every band at once**, which is the way to walk
several bands down the table in step, and the way to compare the same rows
across bands after lining them up. Alt+Shift+wheel does it sideways. Each band
still stops at its own end rather than being dragged past it. Alt is the free
modifier here: Ctrl+wheel zooms and Shift+wheel scrolls sideways, both of them
egui conventions Octa leaves alone.

**View → Add pane** cuts one more band out of the split, up to **6**, and
**Remove pane** takes one away down to two. Both are greyed out until the
view is split, and at their limits. Changing the count re-spaces the dividers
evenly, since positions dragged for four bands mean nothing for five. The
orientation entries keep the count, so four stacked bands become four
side-by-side ones in one click.

Every band is the same table: same columns, widths, frozen band, filters,
sort, marks and edits, and the selection spans all of them, so a range from
row 12 down to row 900,000 is one selection.

The keyboard and the mouse wheel act on the band the pointer was last over,
so one arrow press moves one selection and one wheel notch scrolls one band.
The split is per tab and session-only, like column widths, and applies to
the table view only.

## Hide and show columns

Click the inward chevrons at the top right of a column header to hide it.
The outward chevrons in the top-left corner restore all hidden columns.
The last visible column stays on screen. Both controls accept Tab and Enter or Space. You can also use **Hide column**
in the header context menu and **Columns → Show hidden columns**. Save and
Save As include hidden columns.

To hide several at once, select the columns (Ctrl+click or Shift+click
their headers) and pick **Columns → Hide selected columns**, or
right-click one of the selected headers. With no column selected, the
entry hides the columns of the selected cells. One column always stays
visible.

Hidden state is **per tab and session-only**, so closing the tab or
reopening the file clears the hidden set. Use it as a
viewport-management tool, not a schema modification.

## Hide and show rows

Right-click a row number or a cell and pick **Hide row**. To hide
several, select the rows first (Ctrl+click or Shift+click their row
numbers) and pick **Hide selected rows** from the same menu or from
**Edit → Hide selected rows**. With no row selected, the Edit menu
entry hides the rows of the selected cells.

Hidden rows work like hidden columns:

- The data stays in the table. **Save** writes every row. **Save as**
  asks whether to write the visible rows or all of them, as it does
  for a filter.
- A hidden row stays hidden when you sort, or insert and delete rows
  around it.
- Copying a column, the status bar counts and the other views follow
  what is shown.

The status bar shows **Hidden rows** with their count while any are
hidden. Click it, or pick **Edit → Show hidden rows**, to bring them
all back. While rows are hidden, the second row-number column counts
the rows you see, so the gap in the original numbers is easy to spot.

Hiding is per tab and session-only. It is not offered on a table that
is read page by page (a very large file).

## Copy column name(s)

Right-click any column header and pick **Copy column name(s)** to
copy the header text to the clipboard. If you have multiple
columns selected (Ctrl-click their headers) and right-click one of
them, all selected names are joined with newlines. Useful for
constructing SQL `SELECT` lists or scripts from the columns Octa
sees.

## Top bar

The search field sits in the middle of the top bar. At the left,
**DBMaster** opens common actions, including Settings and About. The
button at the right collapses the ribbon and its tool menus. Use Tab
to focus the button, then press Enter. The setting is kept when
you restart. The same tools remain available from the DBMaster menu.
At narrow widths, Smartchat moves below the search instead of compressing
it out of sight. Search options still show whether you searched the
whole source or only the loaded rows.

## Clickable links

The top row beside **DBMaster** shows the active file and, for Excel, its sheet
when space permits. Hover over the name for the source path.

For `.xlsx` and `.xlsm`, a short label can hide a web address or a reference to
another open sheet of the same workbook. Hover over the underlined label to
check its destination. Use **Cmd+click** on Mac, **Ctrl+click** elsewhere,
or right-click and choose **Open**. Opening the workbook alone follows no links.

When a cell holds a web address (`http://` or `https://`), Octa shows it as an
underlined link. **Ctrl+click** opens it in your browser; a plain click still
selects the cell as usual.

Because Ctrl+click also toggles a cell in a multi-cell selection, on a link cell
the Ctrl+click opens the link instead of toggling that one cell. You can turn the
whole feature off with **Settings > Table View > Clickable web links**.

### Email and phone cells

In a lead table, **Cmd+click** on Mac (**Ctrl+click** elsewhere) passes a
single email address or phone number to the system's associated app. You
can also right-click and choose the exact address or number from the cell.
Plain clicks select cells; they never open Mail or dial a phone. DBMaster
does not send a message or place a call itself.

Local numbers work in fields such as `phone`, `Telefon` and `mobile`.
An explicit `tel:` link can be used in any column. A German `+49 (0)`
prefix is dialled without the optional zero. Regular numeric cells and
ID fields are not treated as phone numbers. Import the phone column as text
to preserve a leading zero. In `emails_found`,
`phones_found` and similar contact columns, JSON arrays offer one choice
per valid entry. Choose an entry even if only one is valid. The source
cell remains unchanged, including on read-only tabs. Choose the default
phone or mail app in your operating system. Contact links follow the same
**Clickable web links** setting as website links.

### Reach a lead from the row number

In a wide lead table, right-click the **row number**. **Email / Phone**
collects contacts from this row, for example `email`, `telefon`,
`emails_found` and `phones_found`. **Open in browser** is available when
there is a site in a field such as `domain`, `website` or `final_url`.
The tooltip identifies the source column. Repeated destinations appear once.
The actions use the row you clicked, even when the table is filtered or
sorted. Free-text notes and identifiers do not supply actions.

With row numbers hidden, select a cell in the lead's row, press **Cmd+K**
(**Ctrl+K** elsewhere) and search for **Lead contacts**. Tab to the address,
number or website you want and press Enter. Escape closes the chooser
without opening anything.

## File paths in cells

When a cell's whole text is a local file path, its right-click menu gains a
**File** section. Recognised forms: an absolute path (`/Users/me/report.pdf`,
`C:\data\sales.csv`), a home path (`~/Downloads/x.png`), a `file://` address,
or a relative name resolved against the folder of the file you opened - so a
CSV that lists `images/photo.png` finds the picture sitting next to it.

- **Open** hands the file to its default app: Preview for images, QuickTime
  for media, the file manager for a folder.
- **Show in file manager** selects the file in Finder, Explorer or the
  desktop's file manager.
- **Open in new tab...** loads the file as a table when one of Octa's readers
  claims it; it greys out for files that would only open as plain text.
- **Copy path** puts the resolved absolute path on the clipboard.

Entries grey out with the reason when the file no longer exists. Detection is
deliberately strict - the cell's whole trimmed text must be the path, so a URL
inside a sentence or a bare number never triggers the section.
## File paths in cells

When a cell's whole text is the path of a file or folder on this computer,
right-click it and choose **File**:

- **Open file** hands it to the app your system uses for that kind of file:
  a picture to the image viewer, a PDF to the PDF reader, a folder to the
  file manager.
- **Show in file manager** shows it in its folder, selected. On Linux that
  works with Files, Dolphin, Nemo, Thunar, Caja and the other file managers
  that take part in the freedesktop file manager interface; where none does,
  the folder opens with nothing selected.
- **Open file in new tab...** reads it into Octa, like any file you open.
- **Copy file path** puts the full path on the clipboard.

A path counts when it is absolute (`/data/report.pdf`,
`C:\data\sales.csv`), starts with `~/` or `file://`, or is a name relative to
the folder of the file the table came from, so a CSV that lists
`images/photo.png` finds the picture beside it. A relative name needs `./` or
`../` in front or an extension holding a letter (`photo.png`, not `3.14`).
A path in quotes, the way Windows' **Copy as path** puts it, counts too. The
cell's whole text must be the path: a sentence that mentions one never
counts. A relative name in a table read from cloud storage or a web address
names no file, since there is no folder on this computer to look in.

When the cell names no file, **File** is greyed and its tooltip says so. When
the file does not exist, everything but **Copy file path** is greyed. Each
entry also has a [shortcut](../reference/shortcuts.md), unbound until you give
it one, that acts on the selected cell.

## See also

- [Search & Filter](search-and-filter.md) narrows the table to rows
  that match a pattern.
- [Editing](editing.md) covers structural row/column operations plus
  undo semantics.
- [Colour Marking](colour-marking.md) highlights cells, rows, and
  columns.
- [Saving](saving.md) writes back to disk, with format-specific
  notes for databases.

## Search unopened files for leads

Choose **Lead lookup** on the start screen or find it with Ctrl+K. This
opens the panel but does not start a search. In **Sources and scope**, choose
**Add files...** to include CSV, TSV/TAB, DuckDB, SQLite, XLSX/XLSM, Parquet, JSONL or NDJSON without
opening new tabs. Each DuckDB or SQLite table or Excel sheet keeps its own source
label. Exact evidence and name suggestions use the usual ranking. On macOS
and Linux you can inspect a supported match's original record for these
formats. The preview does not authorise contact actions. Right-click a source to remove it from
the search list without deleting the file. An open tab for the same file
takes precedence.

In completed lead and batch results, select a local file under **Result source**, then choose **Show in file manager** to locate it on disk.
The action does not open a new tab or rerun the search.

## Pick a lead search scope from the field catalogue

In **Map identity fields**, choose a source and load its catalogue. This
reads the field layout of even unopened files, including CSV and TSV.
Select a table and optionally a column, then choose **Use as search
scope**. The next search uses that source and exact table or field without
saving a mapping or changing the data. A pinned scope cannot be replaced
until you detach it. If the selected file or alias changes, reload first.

## Combine exact search ranges

The field catalogue's **Add search range** includes the selected source,
table and optional identity column in a session list. You can combine
ranges from different databases or from separate tables in one file.
The names in the catalogue list are matched literally, including case
and spaces. Manual text filters are case-insensitive and trim the input;
they apply on top of the list. When first entering list mode,
the previous single schema, table and column filters reset; other
criteria stay in place. Remove a range without deleting any data. An
empty or unavailable list does not fall back to a search of all sources.
Turn off the range list before saving a template or model.

## Find leads by email domain

Select **Email domain** in the single lead search, then enter a domain
such as `example.com`. This checks the domain in email columns across the
selected sources. It does not include subdomains or longer lookalikes.
Same-row filters such as city still limit the results. A domain result is
not proof that two leads are the same person, and never enables a contact
action. This mode is not saved in search templates or portable models.

## Search JSON Lines lead exports

Add **JSONL** or **NDJSON** through **Add files** to search it without opening
a table. The catalogue inspects every object, including fields that first appear
late in the file. The search recognises nested object fields, literal text and
integer IDs. Arrays and decimal or exponent numbers are not name or ID
evidence. A malformed record is not silently skipped. Use **Original row** to
check the matching object in a read-only view. JSONL proofs are not used to
launch a contact action or save an identity decision.

## CSV files with a separator declaration

An unquoted first line such as `sep=;` declares the delimiter for a
spreadsheet CSV file. DBMaster skips that line, even with a UTF-8 BOM, and
keeps the original source positions when reopening a lead record.

## Filter results by source

Use **Result source** to show returned evidence from one file or table without
running a new search. Conflicts still reflect all the returned evidence.
The single-search review table takes the shown results. In batch search,
select an input first. The filter only changes that input's evidence list;
its status and export still use all evidence.

## DBMaster start and whole databases

Open a file, create a table or filter your recent files. Folder names and
sizes distinguish similarly named files. The recent-file filter ranks direct
filename matches ahead of path matches and typo suggestions. Unavailable
entries are grouped separately. Signed local builds receive updates via
their managed DBMaster folder, not the online release check. **Browse folder** opens the DBMaster sidebar.
**Open folder in file manager** asks for a folder and opens it in Finder,
Explorer or your Linux file manager. **Show in file manager** on a recent
file reveals its location without opening it in DBMaster.

For a local SQLite or DuckDB file with several tables, choose **Open all
tables** (Ctrl+Enter) in the table picker to open the entire database as
separate tabs. The ordinary Open button still opens just the selected table.
This uses the same reader as opening each table separately: it loads full
tables into memory, so select a single table for a very large database.
Opening does not change the database on disk.
