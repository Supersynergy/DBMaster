## What's new in this build

DBMaster 0.23.1 mainly fixes places where a save, a conversion or a change of type altered values without saying so.

**Convert these files again from the original.** Up to 0.23.0 they lost part of their values:

- Parquet and Arrow with times finer than a millisecond: only three decimals were kept.
- ORC with decimals between -1 and 0: the minus sign was lost.
- dBASE `F` fields and shapefile attributes: `1234567.891` was read as `1234567.875`.
- Binary cells in JSON, JSON Lines, YAML and TOML: the file holds `<3 bytes>` instead of the bytes.
- Up to 0.22.2 only: Parquet and Arrow with dates written with a `T` or a time zone, such as `2026-01-15T14:30:00Z`.

**Connections without TLS need `http://` in front of the host.** Elasticsearch, OpenSearch and ClickHouse use HTTPS otherwise. DBMaster sends a password over plain HTTP to another computer only if you allow it in the connection.

### Saving

- If a value does not fit the type of its column, DBMaster lists the columns and asks before it leaves cells empty.
- A failed save keeps the old file. The new one replaces it only when it is complete.
- CSV rows with more values than the header keep them in added columns.
- Text columns of a CSV stay as the file writes them, such as `TRUE`, `1.50` or `1e3`.
- **Change type** refuses a column with leading zeros. It used to turn `01067` into 1067.
- Renaming a column of an Excel table also updates the formulas that use it.
- Closing waits for a running upload.

### Added

- **View > Graph** shows JSON and YAML as connected boxes and saves the picture as PDF, PNG or SVG.
- HDF5 files list every dataset, not just the first.
- **Classify with Jev** can use a server of your own.
- Joining tables compares times in different time zones by the moment, not by the clock shown. **Settings > SQL** changes that.

## New in 0.23.0

DBMaster 0.23.0 adds more database connections and opens tables from Word documents. When editing an Excel file, DBMaster can save individual cells without rewriting the other worksheets.

The project and app now use the DBMaster name. Run `dbmaster`, `dbmaster-csv` or `dbmaster-xlsx` in a terminal. Existing settings remain available.

Excel labels with a hidden link are underlined. Cmd-click opens the link or jumps to the linked sheet.

Zoom changes only the table. Menus and tabs keep their size.

Ask in the search bar answers again: type a question, press Enter. The hint says whether example values are sent along.

Excel date cells outside the calendar, such as a negative time difference, keep their number instead of turning into a made-up date.

Right-click a cell to view its image or to import one into an open SQLite database.

## Already available

Lead lookup now finds a single email address inside a cell containing several addresses. Use commas or semicolons to separate unquoted addresses. It matches whole addresses, not substrings, and repeated entries in one cell count only once. Single and batch searches show the source and let you check the original cell. The stored cell can contain up to 2,048 UTF-8 bytes. An address list does not offer a contact shortcut.

Filter lead results by evidence kind without running a new search. For example, show only companies from one selected table. Hidden evidence still counts when a result is ambiguous. A single-search review table uses the visible results. In batch search, the evidence filter leaves the input status and export unchanged.

Open marked UTF-16 CSV, TSV and TAB files directly in the table editor. Regular SQL file import reads them too. An ID such as `0007` keeps its leading zeros. Saving to an existing UTF-16 file preserves its byte order; a new CSV or TSV uses UTF-8. If loading another page fails, DBMaster shows the error and keeps the table marked incomplete.

Lead lookup now reads CSV, TSV and TAB files saved as marked UTF-16. Both byte orders work. You can also search the same files compressed with gzip or Zstandard. When you reopen a match, the original text keeps its accents and line breaks. DBMaster rejects malformed UTF-16 instead of substituting characters.

Lead lookup now reads gzip- and Zstandard-compressed CSV, TSV and TAB files without unpacking them to disk. Choose **Add files** to search them alongside your other sources. You can still open the original record; DBMaster reads the compressed stream again to reach it. The decompressed-size limit in **Settings → Performance** applies.

Short lead names now tolerate swapped neighbours. For example, *SKA* suggests *SAK*, but not *SKY* or *SK*. This applies to single searches, batch searches and name filters with three-letter A–Z names. Exact email and ID matches still appear first.

Person searches now match *Schmidt, Anna* with *Anna Schmidt*. A typo is fine. This works in both single and batch searches. Exact emails and IDs still come first. Name suggestions explain the match and show the original spelling from the source.

Open Lead lookup from the start screen. After a search, select a local
file in **Result source** and choose **Show in file manager**. This
locates the file without opening a new tab. It also works in batch results.
