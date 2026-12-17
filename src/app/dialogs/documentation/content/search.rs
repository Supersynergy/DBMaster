//! Finding things: search and replace, plain-language filtering,
//! multi-search, column filters, bookmarks and flagged-cell navigation.
//!
//! One of six topic files split out of `content.rs`, which held all 77 section
//! bodies in a single 4,261-line, 192 KB file. Text moved verbatim; the parent
//! `content/mod.rs` re-exports every constant, so `documentation::sections()`
//! is untouched.
//!
//! ASCII only: egui's bundled font renders typographic punctuation as tofu.

pub const SEARCH: &str = r#"# Search & Replace

Use **Search > Select blank cells** to select missing values or empty
text without changing the data. With a range, row or column selection,
only those visible cells are checked. Otherwise the command checks the
visible loaded table. Zero, false and spaces are not blank. The status
line shows the count; no matches or an oversized result leave the old
selection in place. You can also find the action with Ctrl+K.

## Search files without opening tabs

Open **Lead lookup** from the start screen or with Ctrl+K. Opening the panel
does not run a search. In **Sources and scope**, choose **Add files...** and select
CSV, TSV/TAB, DuckDB, SQLite, XLSX/XLSM, Parquet, JSONL or NDJSON files. DBMaster searches them with your
other enabled sources. DuckDB and SQLite tables and Excel sheets stay separate in
the results. Supported matches can show the checked original record without
creating a table tab on macOS and Linux. Previewing a source does not authorise contact
actions. Right-click a source to remove it from this session's search list;
this never deletes the file. If you also open it as a tab, the tab takes
precedence so its edits are not silently mixed with the version on disk.

To locate a local file from a completed lead lookup or batch, select it
under **Result source** and choose **Show in file manager**. This does not
open the file in DBMaster or change the search.

## Use the field catalogue to narrow a lead search

In **Map identity fields**, select a source and load its tables and columns.
This also works for unopened files such as CSV and TSV. Pick a table and,
if needed, an identity column. **Use as search scope** sets the source,
table and field for the next search without starting it or saving a
mapping. Detach a pinned model or template before changing its source
scope. If the file or a selected link changes, reload the columns.

## Search several catalogue ranges together

Choose **Add search range** in the field catalogue for each source and table
to include. Add a field to limit which column can supply the main hit.
Ranges use the exact catalogue names, including case and surrounding spaces.
Ranges are combined with OR; the text scope filters and same-row rules still
apply as additional restrictions. An active but empty range list does not
search all files. Remove a stale range or reload its source and add it again.
Turn off the list to return to manual source selection. A session range list
is not part of a saved search template or model.

## Find one address in an email list

An email column can contain several unquoted addresses separated by
commas or semicolons. Each must have a dotted domain. A search matches a
whole entry exactly, ignoring case. The stored cell can have up to 2,048
UTF-8 bytes, including outer spaces. Use the original row to verify the
stored value. An address list does not offer a contact shortcut.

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

## Recent files on the start screen

Type a filename or folder into **Filter recent files**. Press Escape in the
field to clear it without losing focus. Select a filename to reopen it or
right-click to copy its path. **Show in file manager** takes you to the file
outside DBMaster; **Browse folder** uses the DBMaster sidebar instead.
In that sidebar, **Open folder in file manager** opens the current directory
in Finder, your Linux file manager or Windows Explorer. For a subfolder,
right-click it and choose the same action. Neither action imports files.
The filter ignores accents. Filename matches come first, then matches in
the full path, then typo suggestions. A word of at least
four letters or characters (including a letter) can match with one typo
in the filename or one of its three nearest folders. Removing missing entries cleans
the history, not the disk.

## DBMaster instant search

The search field stays centred above the table, outside the scrolling menus.
Type to search immediately. Ctrl+F focuses it; Escape or x clears it and keeps
focus in the field. Each tab keeps its own query. Smartchat is a separate field
on the right. Mode, column scope, Filter / Highlight and Ask use the same search
state. In Ask mode, Enter submits the question; typing alone does not filter.

The toolbar search box matches rows in real time. Three modes (selectable in
the dropdown next to the box):

- **Plain**: case-insensitive substring.
- **Wildcard**: `*` matches any sequence, `?` matches one character.
- **Regex**: full regular expression syntax.

## Search a mixed lead list

Choose **Mixed list** under **Lead batch search**. Paste up to 32 entries,
one per line: IDs, email addresses, company names or person names. There
are no prefixes to learn. Exact evidence appears first per input; name
suggestions follow separately. Email addresses and machine-like IDs are
not treated as names. Use the exact mode if you need to verify a recipient
for a contact action.

## Narrow every batch input to the same row criteria

Open **Detailed search** or the **Rule builder** above the batch. Criteria
apply to all input lines. Each qualifying row must satisfy its own company,
person and city fields; DBMaster never borrows a condition from a different
row or source. Rules and details are checked before ranking. Missing fields
leave coverage incomplete. Use an unfiltered exact search to verify a
recipient for a contact action.

## See why a filtered batch row matched

Select a hit to see its source and the parts of the AND/OR rule satisfied
by that row. Even two rows with the same spelling can satisfy different
branches. Full review exports include the fulfilled rules; redacted
exports replace their terms with numbered conditions.

## Company aliases in a lead batch

Open **Company aliases** to link a current name to former names or other
spellings. The company batch uses the same local list as single search.
An exact normalised company name ranks ahead of an alias; an alias ranks
ahead of a spelling suggestion. A name shared by two alias groups is not
expanded. Person names, IDs and email addresses do not use this list.
After changing aliases, start the batch again before opening or exporting
matches.

## Preliminary batch matches

During a long lead batch, completed tables or sources can show up to twelve
matched input lines. Other tables may change the ranking. The preview
does not mark any input missing and cannot open an original row, start a
contact action, save a decision or export. Wait for the final results.

## Keep exact email evidence ahead of matching IDs

An email-shaped input in an exact lead batch can also match a literal ID.
The email field takes precedence in the preview and review report.
Two matching fields from the same verified row count once. When another
row matches, the batch keeps separate evidence and does not permit a
contact action based on the preferred email.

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

## Case, whole word, and scope

Three controls beside the search box refine matching:

- **Aa** toggles **case-sensitive** matching. Off (the default) matches
  regardless of capitalisation in every mode.
- **W** toggles **whole-word** matching, so `cat` matches the word "cat"
  but not "category" or "scatter".
- The **scope** dropdown limits the search to a single column or, by
  default, **All columns**. The dropdown always shows the current scope so
  you can see at a glance whether you are searching one column or the whole
  table.

These apply to the table filter and to the in-place highlight.

## Which rows the search covered

DBMaster does not always hold a whole file: a big one stops at the
initial-load row cap, and a live database tab holds one page. A search
over those rows is a search over a window, not over the file, so the
search bar says so in plain numbers ("Only 2,000,000 of 20,000,000 rows
are loaded.") and offers one button beside it:

- **Search whole file** for a Parquet, CSV/TSV or JSON file. The count
  comes from a query against the file where it lies, nothing extra is
  loaded, and the matching rows open in their own tab.
- **Count on the server** for a live database tab. The count runs on the
  server, and the matching rows open in their own tab.
- **Load all rows** for any other format, which cannot be searched
  without being read. The file is read again with the limit lifted; on a
  big file that costs time and memory.

The scan asks the same question the search box asked: same mode, same Aa
and whole-word toggles, same column scope. The button is disabled for a
regex or whole-word search on a live database, because a regular
expression means something different on each engine and some have none
at all; the hover says so.

The same note sits above any tab computed from a partly loaded table (a
Summary, a quality report, a correlation), and saving such a table asks
before it writes the loaded rows over the file.

## Search history

Recent search queries are remembered across sessions. When there is
history, a **Recent** dropdown appears beside the search box; pick an
entry to re-run it. How many queries are kept is set by **Search history
size** under **Settings -> Search & text views** (default 5; set it to 0 to
turn the history off). The list is stored in `state/search_history.json` in
DBMaster's config directory.

## Filter or highlight

A toggle button beside the search box switches how matches are shown:

- **Filter** (the default): non-matching rows are hidden, as before.
- **Highlight**: every row stays visible and the matched text is
  highlighted in place, inside each cell that holds it.

The default is set in **Settings -> Search result display**. The table view
honours the toggle. Text and tree views (Jupyter notebooks, the JSON and YAML
trees, Markdown and the raw text editor) always highlight, because hiding free
text or collapsing tree nodes makes no sense there.

When matches are highlighted, the search bar shows a **count** (current / total)
and two buttons to step through matches. **Enter** jumps to the next match and
**Shift+Enter** to the previous one while the search box is focused; the view
scrolls the current match into view.

**Ctrl+F** focuses the search box from anywhere.

## Find & Replace

**Ctrl+H** (or **Search > Find & Replace**) opens the Find & Replace box over
the top right of the view, as in VS Code: the find field on top, the replace
field under it. The box has its own find text; the toolbar's search box only
ever searches, so a filter set there stays while you replace.

- Matches of the top field are found in any case and highlighted, the box
  counts them, **Enter** or `>` goes to the next one, **Shift+Enter** or `<`
  to the previous one.
- **Aa** matches capitalisation, **W** whole words only, **.\*** reads the
  text as a regular expression.
- The triangle on the left shows or hides the replace row.
- **Replace**, or **Enter** in the replace field, replaces the selected match
  and selects the next one. **All** replaces every match at once, as one step
  that a single Ctrl+Z takes back.

Both act on what you can see: the rows the filters leave, in every column but
a hidden one. Every match inside a cell is replaced, and a number stays a
number where the new text still reads as one. In a text view (Raw, Markdown,
the JSON and YAML trees) the box works on the text on screen. The replacement
goes in exactly as typed; only with **.\*** on do `$1`, `$2` insert what the
groups matched.

**Escape** or the `x` closes the box. In the SQL editor, Ctrl+F and Ctrl+H
open the same box over the editor (see **SQL View**).
"#;

pub const ASK_FILTER: &str = r#"# Ask: Filtering in Plain Language

The search bar has an **Ask** toggle. With it on, what you type is not
matched against the table: it is sent to a configured assistant, which
turns it into filters.

Turning Ask on retargets the search box: the search and its filter go,
the box takes focus, and its placeholder changes to "Ask a question, then
press Enter". While Ask is on, typing does not filter as you go, so a
half-written question never empties the table; nothing happens until you
press Enter.

The question stays after the answer, when you pick another assistant, and
when you switch Ask off and on again. The **x** beside it clears it, and
**Questions** lists what you asked before: picking one puts it back into
the box and sends nothing.

Type something like "revenue over 1000 in Germany" and press Enter. The
categorical part lands in the ordinary column filters, and comparisons
appear as removable chips above the table:

    From your question:   revenue greater than 1000  x     Clear all

Which assistant answers is always visible: the dropdown beside the toggle
names the profile that will run, and you can pick another. With no
profile configured, both controls are greyed out and the tooltip says to
set one up in Settings > Chat / Assistant first.

Nothing is hidden. Every condition lands as an ordinary, editable filter,
so a wrong interpretation can be corrected by hand rather than being a
mystery.

It is one request with no tools and no follow-up, so typing in the search
box can never turn into an autonomous session. A line above the table
shows who is asked and for how long, with **Cancel**. A reply that cannot
be understood, or names a column that does not exist, goes back to the
assistant once. If that fails too, nothing is applied and the line says
why, until you ask again.

The assistant gets the column names, their types, the row count and
today's date. No values, unless **Ask sends example values** is on under
**Settings > Chat / Assistant > Global options** (off by default).

Only filters and an optional sort come back. Adding columns or changing
data is the chat panel's job, not this one.
"#;

pub const MULTI_SEARCH: &str = r#"# Multi-search

The toolbar **Search** field searches one tab. **Multi-search** searches
many at once. Open it via **Search > Multi-search** or **F6**
(remappable): a panel at the bottom of the window with its own query box,
mode picker and scope.

## Scopes

- **All open tabs**: every loaded tab, at once, nothing to confirm.
- **Chosen places...**: databases, cloud folders and folders on this
  computer. Picking it opens a window where you tick them.

## Chosen places

Tick saved database connections (whole, or schema by schema), cloud
folders (with **Include subfolders** to go deeper) and folders on this
computer (**Add folder...**, each with its own subfolders box).

**Next** lists what the search will touch and how billed services
charge. Nothing runs until you press **Start**, every time. Hits arrive
while it runs, and **Cancel** keeps the hits found so far.

Databases that can search on their server do, and send back the first
1,000 matching rows of each table. SQLite, MongoDB, Cassandra,
Elasticsearch, OpenSearch, DynamoDB, Cosmos DB and Firestore cannot, so
DBMaster reads each table up to the row limit in Settings and searches it
itself. Files are read the same way; cloud files are downloaded first.

**Regex** cannot run on a database server, so the databases are greyed
in that mode.

## Jumping to results

Each hit reads

    <source>  row N  <column name>  <snippet>

Clicking it opens where it came from: a tab, a file, a cloud file (the
cursor lands on the cell when it has loaded) or a database table, which
opens with the search applied on the server.

## Limits

- At most 1,000 hits per table or file and 10,000 in all.
- Files larger than the multi-search file size limit (Settings >
  Performance) are skipped before they are read or downloaded.
- Everything not searched in full is listed under the hit count, with
  the reason.
"#;

pub const FILTER_FACETS: &str = r#"# Filter by Value (header funnel)

To start with a value already on screen, right-click its cell and choose
**Filter table to this value**, or find the action via Ctrl+K. It replaces
only that column's value filter. Click the chip above the table to remove
it. No values are changed. If a live database value cannot be matched
directly, choose it in the column header's filter list instead.

Every column header carries a small **funnel** just left of its sort
arrows. Clicking it opens a popup listing that column's most common
values with their counts, each with a checkbox: tick the ones to keep,
press Apply, done. Clicking the funnel again closes the popup.

This is a faster door onto the **Column Filter** dialog's state, not a
second kind of filter. It writes the same per-column allow-set, so the
filter chips, the filtered row count, the status bar and every export
of the filtered view behave exactly as they always did.
**Right-click a column header > Filter values...** opens this same popup.
**Columns > Filter by value or shape...** is the window version, with a
column picker and a Find field, for when you want more room.

## What the list shows

The 50 most common values, by count. When the column has more distinct
values than that, the popup adds a search box and a line saying how
many are not shown.

On a database tab that holds only part of its table, the list comes from
the database: the 50 most common values over the whole table, and the
search box searches every value there. A large-file tab does the same over
its whole file, in the background, and the ticked values filter every row of
the file (see Large Files).

**Search queries the whole column, not the 50 on screen.** A value
ranked nine hundredth is still findable by typing it. That full scan is
why the box only appears when it is needed: an ordinary open stays
cheap.

## All, None, Apply, Clear

- **All** / **None** tick or untick everything currently listed, so
  they follow the search box rather than ignoring it.
- **Apply** keeps only the ticked values.
- **Clear** removes this column's filter and shows every row again.

Two selections mean "no filter" rather than a filter. Ticking
**everything** would hide nothing while still lighting the header dot
and the chip, so it clears instead. Ticking **nothing** would hide
every row and leave you staring at an empty table, so it clears too.

## The funnel tells you the state

Grey means the column is unfiltered. Accent-coloured means the column
has a filter, the pointer is over it, or its popup is open. The small
accent dot beside the column name means the same thing and is still
there for columns too narrow to show the funnel.

## The chip row

The chips above the grid show active filters. Instant search gets a chip
when it filters rows, not when it only highlights. **Filter to marked**
and the duplicate filter get their own chips. Column filters show the
kept value or a count; a zero-value filter still gets a chip.

Click a chip or focus it and press Enter to remove that filter. Keyboard
removal returns focus to instant search. **Clear all** leaves manual
hiding, colour marks and highlight-only searches unchanged.

## Partly loaded files

On a capped file the counts describe the rows that are loaded, not the
whole file, and the popup says so. A window count presented as a file
count is exactly the kind of quiet lie this app works to avoid.
"#;

pub const COLUMN_FILTER: &str = r#"# Column Filter

Excel-style per-column value-set filter. Pick any column, see its unique
values as checkboxes, uncheck the ones to hide. The **Values / Shapes**
switch lists the column's shapes instead (`D-80331` is `A-99999`): tick
shapes to keep every value that has them. Under it, **Words / Exact** says
whether a word is one letter (`Anna` is `Aa`) or every letter (`Aaaa`).

## Opening the dialog

- **Columns > Filter by value or shape...** in the toolbar.
- The default shortcut (remappable; check Settings > Shortcuts for the
  current binding) opens the same dialog.
- The status-bar **Filter** chip (visible when any column has an active
  filter) opens the dialog on the first filtered column.

For a column in view, the header **funnel** or **right-click the header >
Filter values...** opens the smaller popup version of the same filter.

## Using the dialog

- The top combo picks the column being filtered. Switching columns
  commits the in-progress checks to the previous column automatically,
  so multiple filters can be edited in one session.
- **Find** narrows the value list when a column has many unique values.
  Up to 5000 values are shown at a time; if more match, a hint tells you
  to narrow further with the search box.
- **Select all** and **Select none** operate on the currently visible
  (post-search) subset, not the whole list.
- **Apply** commits the draft. "All checked" means no filter on that
  column; "none checked" hides every row (see below).
- **Clear filter on this column** removes the column's filter entirely.
- **Cancel** discards the in-progress draft.

## Colour overview

Open **Colour overview** in this window to count each manual or conditional
colour in one column. Only visible rows count; rows without a colour have
their own count. Search highlights and validation warnings are not colours
in this list. Select a colour to filter to it, or use **Clear** to remove
only this column's colour filter without touching the other filters.
**Back to filters** preserves unsaved value or shape choices. Load the full
table first if the source is a preview or a database page.

## Behaviour

- Column filters AND with each other: a row must satisfy every active
  column filter to remain visible.
- Column filters also AND with the toolbar text search.
- A small accent-coloured dot appears next to filtered column headers so
  active filters are visible at a glance.
- Filters live with the tab. Closing the tab discards them; they are
  not saved to disk.
- On a database tab that holds only part of its table, the search box
  (Plain and Wildcard), the value filters and the comparison filters run
  on the database over the whole table (see Analyses on Live Databases).
- On a large-file tab, the value list is counted over the whole file and
  the ticked values filter every row of it (see Large Files).
- "Select none + Apply" hides every row in the current view, just like
  unchecking every checkbox by hand. Use "Clear filter on this column"
  to remove the filter entirely.

## Saving filtered data

**File > Save as** writes only the **currently visible** rows when a
filter (text search or column filter) is active. The on-disk file is a
snapshot of the view; the in-memory table is left untouched so you can
keep working on the full dataset.

Regular **File > Save** always writes the **full table** back to the
source path. The visible filter does not change what Save writes; this
keeps the source file safe from accidental data loss while filters are
active.
"#;

pub const PROBLEM_NAV: &str = r#"# Jump to Flagged Cells

Validation violations and detected outliers are painted in the grid, which
is no help in a table with two hundred thousand rows.

- **F10** jumps to the next flagged cell.
- **Shift+F10** jumps to the previous one.

Both wrap around, and the status bar reports `Problem 3 of 27` as you go.
The two sets are treated as one list of "cells worth looking at", ordered
top to bottom then left to right.

Rows hidden by the current search or column filter are skipped, so the
counter always matches what is actually on screen. If nothing is flagged,
the status bar says so rather than moving the selection.

Both keys are remappable under Settings > Shortcuts (Navigation).
"#;

pub const FILTER_TO_MARKED: &str = r#"# Filter to Marked

**Data > Filter to marked** hides everything except what you have colour-marked,
so you can drill down to the rows and columns you care about. Choose the same
menu entry again (now labelled "Clear filter to marked") to restore the full
view.

## What stays

- **Marked rows** stay; unmarked rows are hidden.
- **Marked columns** stay; unmarked columns are hidden.
- **Marked cells** are handled per a setting (**Settings > Filter to marked:
  cells**): keep the cell's row (the default), keep its column, or keep both.

Filter to marked combines with the search box and column filters, exactly like
every other filter - they all apply together. Turning it off restores any
columns you had hidden manually beforehand.
"#;

pub const BOOKMARKS: &str = r#"# Bookmarks

Bookmarks are named jump points inside a table, handy for returning to the same
spots in a large file.

## Using bookmarks

- Select a cell (or a row), then add a bookmark to name it. You can do this from
  the toolbar **Bookmarks** dropdown (**Add bookmark...**), from **Data > Add
  bookmark...**, by right-clicking a cell and choosing **Add bookmark...**, or
  with the Ctrl+Alt+B shortcut.
- Pick a bookmark from the toolbar **Bookmarks** dropdown to jump straight to it.
- Use the small **x** next to a bookmark in that dropdown to delete it.

Bookmarks are session-only and fixed-position: they live while the tab is open
and point at a row/column position, so they do not follow later row inserts or
deletes.
"#;

pub const FIND_A_COMMAND: &str = r#"# Find a command

**Ctrl+K** opens a window that searches every command, from anywhere: the table,
a dialog, even the SQL editor. It is also **Search > Find a command...**. Type part
of a command's name and press **Enter** to run it, or click anywhere on its row.

- Every word you type has to appear, in any order: `piv`, `analyse piv` and
  `piv analyse` all find **Pivot / Unpivot...**.
- The menu a command lives in counts too, and so does its English name in any
  language. Case, accents and punctuation do not matter.
- Names that start with what you typed come first.
- A feature inside a dialog is listed under its own name, with the command that
  opens it beside it: `working days` finds **Working days between two dates** in
  **Date/Time calculation...**, `abc` finds **ABC class** in **Calculated
  column...**. Picking one opens that dialog. Every database engine is listed
  by its name as well (`mongodb`, `hana`, `snowflake`), beside **Settings**,
  where a connection to it is made.

**Up** and **Down** move, **Enter** runs and **Escape** closes, while the search
field has focus. The window is a dialog like any other: drag it, resize it, and
use the buttons in its title bar to minimise, maximise or close it. A click
elsewhere leaves it open and hands the keys back to the rest of DBMaster; Ctrl+K
brings it back.

A picked command runs where you were before you pressed Ctrl+K, and a text field
having focus does not hold it back, as it would the command's shortcut. A command
that cannot run right now is greyed, and hovering it says why. The text editors'
caret commands are not listed.

Ctrl+K is taken before a text field sees it, so it never deletes text. Rebind it
under **Settings > Shortcuts > View**.
"#;
