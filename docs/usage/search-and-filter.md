# Search & Filter

## Recent files on the start screen

Type a filename or folder into **Filter recent files**. Press Escape in the
field to clear it without losing focus. Select a filename to reopen it or
right-click to copy its path. **Show in file manager** takes you to the file
outside DBMaster; **Browse folder** uses the DBMaster sidebar instead.
In that sidebar, **Open folder in file manager** opens the current directory
in Finder, your Linux file manager or Windows Explorer. For a subfolder,
right-click it and choose the same action. Neither action imports files.
The filter ignores accents. Direct matches come first. A word of at least
four letters or characters (including a letter) can match with one typo
in the filename or one of its three nearest folders. Removing missing entries cleans
the history, not the disk.

## DBMaster instant search

DBMaster pins the search field above the table, outside the horizontally
scrolling menus. It remains centred between the menus and Smartchat, with Smartchat
separate on the right. Type to search immediately, use **Ctrl+F** to focus
the field, and **Escape** or **x** to clear it without changing the data.
The field belongs to the active tab. Search mode, column scope, Filter /
Highlight and Ask remain available in the scrolling toolbar. Ask drafts
are only submitted with Enter and never applied as partial text filters.


DBMaster filters the table in real time, so only rows containing
a match stay visible. The same field doubles as the entry point for
**Find & Replace**.

![Search toolbar](../assets/screenshots/search-toolbar.png)

## Open a verified email recipient

For a complete, exact email search, use **Check email recipient** at
the one verified result. In batch search, select the exact email input
before using the action. DBMaster checks the original field again and
shows the recipient and source. Only **Open mail app** hands the address
to the system mail app. DBMaster does not send anything.

Similar names, ambiguous hits, changed sources, and incomplete evidence
do not enable an action. This applies to supported DuckDB, SQLite, Parquet,
CSV/TSV and XLSX/XLSM originals, or unchanged local loaded sources with
proof of the original email field. For a native Excel hit, the address must
be verified literal text, not a saved result or a cell filled by a formula
range. The action does not infer a recipient from a company, a person's
name or an ID.

## Keep a reviewed lead decision

Compare two verified matches from a complete search of DuckDB, SQLite,
Parquet, Excel or fully checked CSV and TSV files. The sources can use
different formats. A loaded page, unsaved edits or incomplete evidence
do not enable saving. Choose A, choose B or reject both, then use
**Save decision**. This stores
the choice on this device for the same search and records. It does not write
to either database. Changed sources, including changes to SQLite's WAL,
do not reuse the choice. **Manage saved lead decisions** can remove it,
even if the source has changed.

## Exact emails and identifiers

Lead Search compares IDs literally, including leading and trailing spaces.
Email comparisons keep accents and
ignore case and surrounding spaces. A source database collation cannot
broaden either comparison.

## Search one name from a batch

When a company or person batch has finished, select a name and choose
**More name suggestions**. DBMaster runs a fresh single search for that name
and type in the same selected sources. It can show more alternatives than the
batch preview. Use **Lead batch search** to return to the same list and entry.
Exacts-only batches and results from a previous input do not open a new search.

In name batches, suggestions from DuckDB, SQLite and supported CSV, TSV,
Excel and Parquet scans can show the company and city from the verified
original row. Hover over a value to see its source field. Empty or
unverified values and Excel formula results are not shown as context.

## Find a person inside a DuckDB structure

Choose **People** and enter a name. Single Lead Search can use the text
members `raw_data.ceo_name` and `legal_info.gf` in supported DuckDB STRUCT
columns. Add **Company** or **City** conditions to narrow the results on
the same source row. AND/OR groups using those two fields work as well.
Conditions on a second person field do not search these nested members.

The result names the member. **Original row** first checks that member,
then highlights its containing column in the original row. The **People**
batch searches these fields too, without the single search's conditions.
Two matches on the same row do not make a batch entry ambiguous. **All**,
company batches and exact email/ID batches do not search these fields.

## Show separate rows for the same spelling

In single Lead Search, **Match quality** shows identical matched company or
person spellings together. Expand a heading to see the individual rows,
their sources and match reasons. Exact emails and IDs remain separate and
come first. Records are not merged. To see all retained rows in a flat list,
choose **Source** or **Company** as the sort order. The review filter also
keeps individual rows visible. Grouping does not extend the search result limit. When repeated names fill
the fuzzy limit of a DuckDB column, single Lead Search can select other
spellings with verified source rows before filling the remaining places.
The same selection applies within blocks read from supported CSV, TSV,
Excel, Parquet or SQLite sources and loaded tables. Exact hits, searches
with a rule tree and batch searches are unchanged.

## Check which tables were searched

Open **Search coverage** in Lead Search or Lead Batch Search. It shows
one status per table and phase from the last submitted search. A checked
table can return zero hits. A skipped table has no field or rule that
applies to that phase. **Partially checked** means only loaded rows or
available fields could be checked, or a supported check hit a size limit.

If you cancel, the view keeps completed phases, marks the active scan as
interrupted, and lists remaining known tables as not reached. A source
that never opened is listed by filename, without guessed table names.
A failed or changed source is not proof that there was no match.

In single Lead Search, matches shown during a run are preliminary. More
tables can change the ranking, including tables in the same file. A stopped
run leaves incomplete results.
Use **Source tab** to return to an open source. **Original row** is available
after the current run delivers and verifies its results.

## Verify an original Excel lead row

On macOS and Linux, **Original row** opens a supported exact or similar
XLSX/XLSM match in single or batch search. The matching sheet does not
have to be open. DBMaster checks the same workbook, the sheet and the
source cell, then reads that sheet up to the physical row.

The read-only preview puts the matched field first and preserves text
IDs with leading zeros. For a formula cell, it shows the result saved
in the workbook. DBMaster does not recalculate formulas, run macros or
open hyperlinks. A replaced workbook or an unsaved edit in an open
sheet prevents reopening the old result.

## Verify an original CSV or TSV lead row

On macOS and Linux, use **Original row** for a supported exact or
similar CSV or TSV hit from a complete file search. The matching record
can be outside the loaded page. DBMaster checks the file version,
delimiter, header and original cell, then reads the record at the byte
position found by the CSV parser. It does not navigate by a line number
or scan the whole file again.

The preview is read-only. It preserves leading zeros, spaces and quoted
multiline fields. The matched field appears first; other fields may be
omitted if the preview limit is reached. A closed source, edited tab
or replaced file cannot open the old result.

## Verify an original Parquet lead row

On macOS and Linux, use **Original row** for a supported exact or
similar Parquet lead hit in single or batch search. DBMaster checks the
file version, physical row group and typed source cell, then reads that
group for the preview. It does not need to rescan the earlier groups or
load the whole file into the table.

The read-only preview puts the matching field first. Large unsigned IDs
keep their exact decimal digits. The preview reports how many fields
were not displayed because their types or size exceeded its limits.
A replaced or closed source cannot open the old result.

## Verify an original SQLite lead row

On macOS and Linux, select **Original row** in single or batch Lead Search
to inspect a verified on-disk SQLite record. It can come from another table
or from outside the loaded rows. The preview is read-only and highlights the
matched column. A physical row key and the matched cell are checked again;
a row number shown in a search result is not used as a key.

If the source changed, close the preview and run the search again. A closed
source or a row without a supported, bounded key cannot be opened this way.
The preview shortens long values and reports binary values by size.

## Quick start

1. Press **Ctrl+F**
   ([`FocusSearch`](../reference/shortcuts.md#search)), or click
   the search box in the toolbar.
2. Type. The table re-filters on every keystroke.
3. **Escape** clears the search.

The status bar shows the visible row count vs. the total, which is
handy for *"how many rows match `error`?"* without writing SQL.

## Search modes

A dropdown next to the search box switches between three modes:

=== "Plain"

    **Case-insensitive substring match**, the default. `foo` matches
    `Foo`, `bar foo baz`, `foobar`, etc.

    Plain mode is the fastest of the three. Use it for everyday
    "find rows containing this word" queries.

=== "Wildcard"

    `*` matches any sequence of characters (including empty), `?`
    matches exactly one character. Escape with `\*` and `\?` for
    literal asterisks / question marks.

    Examples:

    | Pattern          | Matches                                |
    |------------------|----------------------------------------|
    | `user_*`         | `user_id`, `user_name`, `user_2024_01` |
    | `report-????-Q1` | `report-2024-Q1`, `report-2025-Q1`     |
    | `*.log`          | anything ending in `.log`              |

=== "Regex"

    Full [regex crate](https://docs.rs/regex/) syntax. Case-sensitive
    unless you prefix with `(?i)`.

    Examples:

    | Pattern             | Matches                                     |
    |---------------------|---------------------------------------------|
    | `^foo`              | rows starting with `foo`                    |
    | `\d{4}-\d{2}-\d{2}` | ISO-formatted dates                         |
    | `(?i)error\|warn`   | rows containing `error` or `warn`, any case |

    Compilation happens once per keystroke; invalid patterns leave
    the table un-filtered and show a tooltip with the error.

The default mode is set under
[**Settings → Search & text views → Default search mode**](../reference/settings.md#search-text-views).

## Case, whole word, and scope

Three controls beside the search box refine how matching works. They
apply to both the filter and the in-place highlight.

- **Aa** toggles **case-sensitive** matching. When off (the default),
  matching ignores capitalisation in every mode; when on, `Foo` no
  longer matches `foo`.
- **W** toggles **whole-word** matching. The query is bounded by word
  boundaries, so `cat` matches the word "cat" but not "category" or
  "scatter".
- The **scope** dropdown limits the search to a single column, or
  **All columns** (the default). The dropdown's label always shows the
  current scope, so you can tell at a glance whether you are searching
  one column or the whole table.

## Search history

Recent queries are remembered across sessions. Once you have run a few
searches, a **Recent** dropdown appears beside the search box; pick an
entry to re-run that query. The number of queries kept is the
[**Search history size**](../reference/settings.md#search-text-views)
setting (default 5; `0` disables the history). The list lives in
`state/search_history.json` in the
[config directory](../reference/settings.md).

## Filter or highlight

A toggle button beside the search box controls how matches are shown:

- **Filter** (the default): rows that do not match are hidden, exactly as
  Octa has always behaved.
- **Highlight**: every row stays visible and the matched text is
  highlighted in place, inside each cell that holds it. Nothing is hidden.

Set the default under
[**Settings → Search & text views → Search result display**](../reference/settings.md#search-text-views);
the toggle overrides it for the current session.

The **table** view honours the toggle. The text and tree views always
highlight, regardless of the toggle, because hiding free text or collapsing
tree nodes is not meaningful there:

- Jupyter notebooks
- JSON and YAML trees
- Markdown (preview and editor)
- the raw text editor

This means the search box now works in those views too, where previously it
had no effect.

### Match count and navigation

When matches are highlighted, the search bar shows a count (`current / total`)
and two buttons to step through them. While the search box is focused:

- **Enter** jumps to the next match.
- **Shift+Enter** jumps to the previous match.

The view scrolls the current match into view and emphasises it. In a table the
current match cell is selected; in text views the cursor moves to it; in trees
and notebooks the relevant node or cell scrolls into view.

## What the search matches against

Every column's textual value, joined into one string per row. This
means:

- Numeric columns search against their displayed form (`42` matches
  `"42"`).
- Date columns search against the ISO display (`2024-01-15`); see
  [Date Inference](../reference/date-inference.md) for how text
  formats get promoted.
- Boolean columns search against `"true"` / `"false"`.
- Binary columns search against whichever display mode is active
  (Hex / Binary / UTF-8; configured under
  [**Settings → Table View**](../reference/settings.md#table-view)).

### Which rows the search covered

Octa does not always hold a whole file. A big file stops at the
[initial-load row cap](large-files.md), a live database tab holds one
page, and a search over those rows is a search over a window, not over
the file.

When that is the case the search bar says so in plain numbers, for
example `Only 2,000,000 of 20,000,000 rows are loaded.`, and offers one
button beside it:

- **Search whole file** for a Parquet, CSV/TSV or JSON file. The count
  comes from a query against the file where it lies, so nothing extra is
  loaded, and the matching rows open in their own tab.
- **Count on the server** for a tab from a
  [live database connection](database-connections.md). The count runs on
  the server, which is the only place that knows it, and the matching
  rows open in their own tab.
- **Load all rows** for any other format, which cannot be searched
  without being read. The file is read again with the row limit lifted;
  on a big file that costs time and memory, and the button says so.

The scan asks the **same question the search box asked**: the same mode,
the same `Aa` and whole-word toggles, the same column scope. A count that
quietly downgraded a regex search to a substring match would be a count
for a different question, reported in the same words.

That is also why the button is sometimes **disabled**. A regex or
whole-word search cannot be handed to a live database, because a regular
expression means something different on each engine and some have none at
all; the hover says so. Switch to a plain search to count on the server.

The same note appears above any tab computed from a partly loaded table
(a Summary, a quality report, a correlation and so on), and
[saving](saving.md) such a table asks before overwriting the file.

For column-scoped value filtering, see the
[Column Filter](#column-filter) section below. For typed range or
expression filtering, use the [SQL panel](sql.md):
`SELECT * FROM data WHERE col >= 42` is column-aware in a way the
toolbar text filter isn't.

## Find & Replace

**Ctrl+H**
([`ToggleFindReplace`](../reference/shortcuts.md#search)) or
**Search > Find & Replace** opens the Find & Replace box over the top right
of the view, laid out as in VS Code: the find field on top, the replace field
under it. The box has its own find text. The toolbar's search box is a
separate thing and only ever searches, so a filter set there keeps the rows
it shows while you replace in them.

- Type what to find in the top field. Matches are found in any case unless
  **Aa** is on, and highlighted (in the table, the matched text inside its
  cell). The box counts them (`2 / 5`), and **Enter** or `>` goes to the next
  one, **Shift+Enter** or `<` to the previous one, while the keyboard stays
  in the field.
- **Aa** matches capitalisation, **W** whole words only, and **.\*** reads
  the text as a regular expression.
- The small triangle on the left shows or hides the replace row.
- **Replace**, or **Enter** in the replace field, replaces the selected match
  and selects the one after it. With no match selected, it takes the first
  match after the selected cell. Pressing Enter again replaces match after
  match.
- For a bulk edit in the table, choose **Preview all...**. It shows the
  number of cells, rows and columns that would change, plus the first
  few old and new values. **Apply** edits those cells in one step;
  **Cancel** or **Escape** leaves them unchanged. One **Ctrl+Z** undoes
  the entire edit. If the search, table or visible target changes
  before you apply, reopen the preview.

Both table actions use the rows the filters leave visible and skip hidden
columns. They do not affect rows that have not been loaded. Every match inside a cell is replaced, not just the first one,
and a cell keeps its type where the new text still reads as one, so a number
stays a number.

In a text view (Raw, Markdown, the JSON and YAML trees) the box works on the
text on screen. **Replace** replaces the current match, the one the count
points at, and **All** every match in the document. A replacement that would
leave a JSON or YAML tree unreadable is refused, and nothing changes.

The replacement goes in exactly as typed. Only with **.\*** on do `$1`, `$2`
(or `${name}`) insert what the groups matched; otherwise `$5` is five
dollars. On a read-only tab the Replace and All buttons are greyed out.

**Escape** or the `x` closes the box, and the toolbar search's own highlight
comes back.

In the SQL editor, **Ctrl+F** and **Ctrl+H** open the same box over the
editor: see [SQL](sql.md#finding-and-replacing).

!!! note "Filtered vs. all rows"

    The table preview only includes rows the filters leave visible. To replace across
    the whole table, clear the column filters first.

## Select blank cells

Choose **Search > Select blank cells** or look up the action in
**Find a command**. Select a group of cells, rows or columns first to
limit the search; with just the cursor, it searches the loaded table.
Hidden rows and columns and rows excluded by filters stay out of the
result. Page-based sources search only the current page.

Both missing values and empty text match. A zero, false or text that
contains spaces is not blank. The status line reports how many cells
were selected. Click a cell to clear the selection.

This changes the selection, not the data. If nothing matches, or the
area is too large, the previous selection stays. The command refuses
a scan or output range over two million cells or a result over 50,000
matches rather than selecting a partial result. Ordinary Paste still
starts at the active cell; it does not fill a scattered selection.

## Find duplicates

**Data -> Find duplicates...** (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd>)
finds rows that repeat on the columns you tick, then highlights them, opens
them in a new tab, filters the table to them (or to the rows that occur once)
or drops them. It is described on the
[Editing page](editing.md#find-duplicates).

## Column Filter

Excel-style per-column value-set filter. Pick any column, see its
unique values as checkboxes, uncheck the ones to hide. A **Find** field
narrows a long list. Multiple columns can be filtered at once; column
filters AND with each other and with the text search above.

The **Values / Shapes** switch at the top lists the column's
[shapes](value-shapes.md) instead (`D-80331` is `A-99999`): tick the
shapes to keep, and every value with those shapes stays. It is the same
switch as in the header funnel.

![Column Filter dialog](../assets/screenshots/column-filter-dialog.png)

### Ways to open it

1. **Columns → Filter by value or shape...** in the toolbar.
2. The
   [**Filter by value or shape...** shortcut](../reference/shortcuts.md)
   (default **Ctrl+Shift+F**, remappable).

For one column you already have in view, the **funnel** in its header
(or **right-click the header → Filter values...**) opens the
[value filter popup](filter-facets.md) instead. It writes the same
filter, Shapes included; the window adds the column picker and the
**Find** field.

Each filtered column also gets a removable chip above the grid, in the
same row as the Ask-mode comparison chips and the duplicate-filter chip:
see [The filter chip row](#the-filter-chip-row).

A status-bar **Filter** chip also appears whenever at least one
column has an active filter; clicking it opens the dialog on the
first filtered column.

### The filter chip row

The chips above the grid explain why rows or columns are missing.

- **Search** appears when instant search is filtering rows. It includes the
  column name if the search is scoped to one column. Highlight-only search
  does not get a filter chip.
- **Filter to marked** appears while the colour-mark filter is active.
- **The duplicate filter** says *Duplicates only* or *Unique rows only*.
- **Column filters** appear in column order. One kept value reads as
  `city: Aachen`; other counts read like `year: 2 values` or
  `year: 0 values`. Zero values is an active filter, not a cleared one.
- **Comparison filters** from Ask mode appear under *From your question:*.

Click a chip to remove its filter, or focus it and press **Enter**.
Keyboard removal returns focus to instant search. **Clear all** removes
every filter in this row without altering manually hidden rows or columns,
colour marks, or a highlight-only search.

### Using the dialog

- The top combo picks the column being edited. Switching columns
  commits the in-progress draft to the previous column automatically,
  so you can chain edits without re-opening the dialog.
- **Find** narrows the value list when a column has many unique
  values. Up to 5000 values render at once; a footer hint tells you
  how many more are hidden.
- **Select all** / **Select none** operate on the currently visible
  subset (post-search), not the whole list.
- **Apply** commits the draft. "All checked" and "none checked" are
  both interpreted as "no filter on this column".
- **Clear filter on this column** removes the column's filter
  entirely.
- **Cancel** discards the in-progress draft.

### Count colours in the current view

In **Column Filter**, choose a column and open **Colour overview**.
It counts the visible rows by the colour in that column, with a separate
**Uncoloured** count. It uses the grid's actual manual and conditional
colours, not search highlights or validation warnings.

Select a colour to keep rows of that colour. **Clear** here removes only
this column's colour filter; searches and value filters stay active.
The overview updates to reflect the remaining rows. **Back to filters**
returns to your value or shape draft. A preview or database page must be
fully loaded to use the overview.

### How filters interact

- Filtered columns get a small accent-colored dot next to the column
  name in the header.
- Filters live with the tab. Closing the tab discards them; they are
  not saved to disk.

On a database tab that holds only part of its table, the search box (Plain
and Wildcard), the value filters and the comparison filters run on the
database over the whole table; see
[Analyses on live databases](analyses-on-live-databases.md#sorting-filtering-and-sampling).
On a [large-file](large-files.md#what-the-tab-looks-like) tab the search
box and the column filters run over the whole file the same way, and the
value lists count the whole file.

!!! note "Select none"

    Unchecking every value with **Select none** + **Apply** hides
    every row in that column. Use **Clear filter on this column** to
    remove the filter entirely.

### Saving filtered data

When a filter is active, **File → Save as** writes only the
**currently visible** rows. The output file is a one-shot snapshot of
the view; the in-memory table keeps the full dataset so you can keep
working with it. The status bar message confirms the export:
*"Exported N filtered rows to {file}"*.

Regular **File → Save** always writes the full table back to the
source path, ignoring active filters. This keeps the source file safe
from accidental data loss while you have filters on.

## Multi-search

The toolbar **Search** field searches one tab. **Search -> Multi-search**
(default <kbd>F6</kbd>, remappable) opens a docked panel at the bottom of the
window that searches many at once. It has its own query box, mode picker and
scope:

| Scope                | What gets searched                                                                      |
|----------------------|-----------------------------------------------------------------------------------------|
| **All open tabs**    | Every loaded tab, at once, with nothing to confirm.                                     |
| **Chosen places...** | Databases, cloud folders and folders on this computer that you tick, after you confirm. |

![Multi-search panel](../assets/screenshots/multi-search-panel.png){ .screenshot-placeholder }

### Searching open tabs

Type a query, pick Plain, Wildcard or Regex (the same modes as the main search
bar) and press <kbd>Enter</kbd> or **Search**. Every cell that matches is
listed as

```
<source> | row N | <column name> - <snippet>
```

Clicking a hit switches to that tab and puts the cursor on the cell. For lazy
formats (Parquet, CSV) only the rows loaded so far are searched.

### Searching chosen places

Pick **Chosen places...** as the scope and a window opens where you tick what
to search:

- **Databases**: your saved connections, whole or schema by schema, as in the
  [Database overview](database-overview.md#where-to-look).
- **Cloud folders**: each saved cloud connection and the folders at its top
  level. Tick **Include subfolders** to search everything below the ticked
  folders too.
- **Folders on this computer**: **Add folder...** picks one; each has its own
  **Include subfolders** box. Hidden files and folders are passed over.

**Next** lists what the search will touch: tables per connection, files and
bytes to download per folder, databases that cannot search on their server,
and how each billed service there charges. Nothing runs until you press
**Start**, every time. Hits arrive in the panel while the search runs;
**Cancel** stops it, and the hits found so far stay. Pressing **Search** again
opens the window with the same places ticked.

How each place is searched:

- **Databases that search on their server** (PostgreSQL, MySQL, DuckDB, SQL
  Server, Snowflake and the other SQL engines) run the same search a database
  tab runs and send back the first 1,000 matching rows of each table. A hit's
  row number counts within those matching rows.
- **SQLite, MongoDB, Cassandra, Elasticsearch, OpenSearch, DynamoDB, Cosmos DB
  and Firestore** cannot, so Octa reads each table up to the row limit in
  Settings (all of it with **Unlimited**) and searches the rows itself.
  DynamoDB, Cosmos DB and Firestore charge for every read.
- **Files** Octa can open are read the same way, every table of a file that
  holds several. Cloud files are downloaded first, several at once. Files
  larger than the multi-search file size limit are skipped before they are
  downloaded.

A regular expression cannot run on a database server, so in **Regex** mode
the databases are greyed with that reason.

Clicking a hit opens where it came from: a database hit opens the table as a
database tab with the search applied there; a file or cloud hit opens the file
and puts the cursor on the cell, also when the file loads in the background.

### Limits and notes

- At most **1,000** hits per table or file and **10,000** in all; the panel
  says when the cap was reached, and the places not reached are listed.
- Everything not searched in full is listed under the hit count, folded into
  one line that opens to the reasons: a table read only in part ("Only the
  first 2,000,000 of 5,400,000 rows of ... were searched"), a file too large,
  a place that could not be read, with the full error.

The command line has the same search as
[`--search`](../cli/search.md), and agents have
[`search_sources`](../mcp/tools/search_sources.md).

## Clearing the search

Three ways:

- Click the **×** in the search box.
- Press **Escape** while the search box is focused.
- Clear all text manually.

The full-row count returns to its un-filtered value in the status
bar.

## Ask: filtering in plain language

The search bar has an **Ask** toggle. With it on, what you type is not
matched against the table; it is sent to a configured
[assistant](chatbot.md), which turns it into filters.

Turning **Ask** on retargets the search box: the search and its filter go, the
box takes focus, and its placeholder changes to *Ask a question, then press
Enter*. The profile that will answer appears beside the toggle.

```text
[ Ask a question, then press Enter ] [x] [Aa] [W] [All columns v] [Ask*] [My model v] [Questions]
```

The question has a place of its own. It stays after the answer, when you pick
another assistant, and when you switch **Ask** off and on again. The **x** beside
it clears it, and **Questions** lists what you asked before (see
[Ask in the SQL panel](sql.md#ask) for both).

While Ask is on, typing does **not** filter as you go, so a half-written
question never empties the table. Nothing happens until you press Enter.

Typing *revenue over 1000 in Germany* and pressing Enter applies a
comparison filter on `revenue` and a value filter on `country`, and the
comparison appears as a removable chip above the table:

```text
From your question:   revenue greater than 1000  x     Clear all
```

Two things are deliberate here:

- **Which assistant answers is always visible.** The dropdown beside the
  toggle names the profile that will run, and you can pick another. With
  no profile configured, both controls are greyed out and their tooltip
  says to set one up in **Settings → Chat / Assistant** first.
- **Nothing is hidden.** Categorical conditions land in the ordinary
  column filters and comparisons land in the chip row, so you can edit
  or delete any of them by hand. A wrong interpretation is repairable
  rather than mysterious.

It is a single request with no tools and no follow-up conversation, so
typing in the search box can never turn into an autonomous session. A line
above the table shows who is asked and for how long, with **Cancel**. If
the reply cannot be understood, or names a column that does not exist, the
assistant is told once and may correct itself. If that fails too, **nothing is
applied** and the line says why, until you ask again; a half-understood
sentence must not half-filter the table.

The assistant gets the column names, their types, the row count and today's
date. No values, unless **Ask sends example values** is on in
**Settings > Chat / Assistant > Global options** (off by default).

Only filters and an optional sort come back. The assistant cannot add
columns or change data from here; that is what the
[chat panel](chatbot.md) is for.

The SQL panel has a sibling **Ask** box that writes a query instead of a
filter, under the same one-request rule. See
[Ask in the SQL panel](sql.md#ask).

## Command line and MCP

The same job without the GUI:

- MCP: [`search`](../mcp/tools/search.md), [`grep_files`](../mcp/tools/grep_files.md)

## See also

- [SQL panel](sql.md) offers column- and type-aware
  filtering via DuckDB.
- [Settings reference](../reference/settings.md#search-text-views) lets
  you pick a default search mode that survives across sessions.
- [Find duplicates](editing.md#find-duplicates) on the Editing page
  is the full reference for the duplicate finder summarised above.
