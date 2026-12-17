# Colour Marking

DBMaster lets you highlight cells, rows, and columns with colours,
useful for flagging interesting values during exploration, marking
rows that need attention, or grouping columns visually.

![Colour marks in action](../assets/screenshots/colour-marking-example.png)

## Available colours

Twelve colours: **Red**, **Orange**, **Yellow**, **Green**, **Blue**,
**Purple**, **Pink**, **Teal**, **Lime**, **Indigo**, **Brown**, **Grey**. They're chosen to remain readable in both light and dark
themes.

Choose **Background + Text** above the named colours to edit both sides of a mark.
Search 42 themes by name, or paste one to ten HEX colours into the theme
search box, for example `#176B87 #64CCC5 #DAFFFB`. DBMaster keeps your colours
first, fills empty columns from the first colour and adds five shade rows.
**Save** stores up to 64 pairs locally without changing the table. Click a
saved pair to recall it, then **Delete** to remove it or **Apply** to use it.
History shows the last ten distinct applied pairs for this session.
To reuse a pair with **Ctrl+M**, set it under Settings > Table > Marks.

Click either colour chip to switch between swatches and the HSV picker.
Paste an opaque CSS colour into either field. **Copy** uses the selected
format: in HEX, `red` copies as `#FF0000`. Switching formats keeps unfinished
input. Correct the outlined field to enable its Copy button and **Apply**.
Switch formats without changing the colour. **Auto** chooses black or white;
choosing a text colour turns it off. **⇄** swaps the two. Aim for **AA**
(4.5:1) or better for normal text. **Apply** marks the selection.

The 10-column grids include Office, Mac Light and Dark, Crayons, pastels,
Okabe–Ito and Tol with neutral extensions, and sampled scales such as Viridis.
These are fixed themes, not a live link to Excel or the macOS colour panel.

The 24 output formats are HEX, RGB, HSL, HSV, HWB, CMYK, Lab, LCH, OKLab,
OKLCH, Display P3, sRGB, linear sRGB, Adobe RGB, ProPhoto, Rec.2020, XYZ D50,
XYZ D65, RGB percentages, 0xRGB, Excel, ARGB, RGBA and HSLA. For example,
`excel(5649426)` represents `#123456` in VBA byte order. Alpha must be opaque.
The result is opaque 8-bit sRGB: wide-gamut values
are clipped and CMYK is an approximation without a printer profile.
PDF and new XLSX exports with formatting enabled include both colours. Opening an Excel workbook
still maps its fills to the named palette, not the original pair.

<!-- Palette selection, 2026-12-16: ResearchY local tool radar completed the query
"color picker palettes custom HEX RGB HSL OKLCH foreground background WCAG contrast"
with status no_matches (zero local candidates). Independent choices: Okabe-Ito and
Tol Bright for categories, Viridis for ordered values, pastels for light fills.
The editor uses the existing egui and color crates; no ResearchY recommendation. -->

## Applying a mark

### Ribbon: repeat a colour

Select cells, rows or columns, then click the **colour swatch** in the
ribbon to mark them immediately. The **arrow next to it** opens the named
palette. Choosing a colour marks the selection and makes it the swatch
colour for the rest of this app session. Use **Clear** in that palette to
remove the selection's marks without changing the swatch.

The swatch starts with your default mark colour. Picking a ribbon colour
does not change the **Ctrl+M** setting.

### Right-click context menu

The fine-grained way, working on whatever you right-click:

- **Right-click a cell** → **Mark** → pick a colour.
- **Right-click a row number** → **Mark** → pick a colour.
- **Right-click a column header** → **Mark** → pick a colour.

If the right-clicked target is **already part of the current
selection** (multi-cell, multi-row, or multi-column), the chosen colour
is applied to every selected item, following the same precedence as
[**Ctrl+M**](#edit-menu-and-shortcut). Click outside the selection
first if you want to colour only the single right-clicked target.

### Edit menu and shortcut

**Edit → Mark** (or the
[**Mark** keyboard shortcut](../reference/shortcuts.md#marking),
default **Ctrl+M**, remappable) applies a single colour to the
**whole current selection**:

- A row block → row mark.
- A column block → column mark.
- A multi-cell selection → cell marks.
- A single cell → cell mark.

The colour used by the shortcut is set under
[**Settings → Table → Default mark colour**](../reference/settings.md#table-view)
(Green by default). Change it there if you want **Ctrl+M** to
default to Red, etc.

### Toolbar Edit menu

The **Edit → Mark** submenu lets you pick the colour explicitly
as well.

## Marking is not an edit

Marking works in [read-only mode](table-view.md) and on a read-only
database tab, including from the ribbon, context menu, **Edit → Mark**, and
the keyboard shortcut. A colour mark is a way of reading a table,
not a change to it, and nothing is written to the file or the server.

## Clearing a mark

Right-click the marked cell / row / column → **Clear Mark**.

To clear every mark on the file at once, **Edit → Clear All Marks**.

## Repeat a report with the same colours

Apply status colours to every matching row in a new Excel workbook:

```sh
dbmaster --to-workbook exceptions.xlsx invoices.csv \
  --mark-rows Status Overdue red --mark-rows Status Review yellow
```

Rules match exact text; the first one that matches wins. The colours are
saved as static fills, so editing a status later in Excel does not change its
colour. The sources and any existing destination are left untouched. An agent
can use [`write_workbook`](../mcp/tools/write_workbook.md) for the same result.

### Combine conditions in a report

Use **Save row rules** in [Conditional formatting](conditional-formatting.md#reuse-rules-in-another-table)
to create a file without writing JSON by hand. To maintain rules in a script,
save an ordered list in `rules.json`. This one colours overdue open invoices
red, using a fixed date and leaving blank dates alone:

```json
[
  {
    "colour": "red",
    "combine": "and",
    "conditions": [
      {"column": "Status", "op": "eq", "value": "Open"},
      {"column": "Due date", "op": "not_empty"},
      {"column": "Due date", "op": "lt", "value": "2026-11-27"}
    ]
  }
]
```

Use **and** when every condition must match or **or** when any is enough.
Column names match exactly. Text comparison is case-insensitive unless
a condition sets `case_sensitive` to `true`. Operands are strings, including
decimals and ISO dates. Operators are `eq`, `ne`, `contains`, `not_contains`,
`gt`, `ge`, `lt`, `le`, `empty` and `not_empty`. Omit `value` for the
last two. The group uses the same comparisons as [the app](conditional-formatting.md).

Check counts before creating the workbook:

```sh
dbmaster --to-workbook exceptions.xlsx invoices.csv --mark-rules rules.json --mark-dry-run
```

Dry run returns JSON with row totals and hits in rule order. Each row is
counted against its first matching rule only. Remove `--mark-dry-run`
to write a new local XLSX. This does not alter the inputs or replace an
existing destination. To apply rules per sheet, use
[`row_rules` in `write_workbook`](../mcp/tools/write_workbook.md).
Counts describe rule matches; existing manual marks can still take
priority over a rule's colour.

Add `--mark-summary` to put a **Summary** sheet first in the written
workbook: one row per sheet with its name, rows, matched rows and the hits
of each rule (`rule_1`, `rule_2`, ...). It names the sheets only, never the
paths of the input files, so the workbook can be passed on as it is.

## Precedence

When the same cell is covered by overlapping marks, the precedence is:

```
cell mark > row mark > column mark
```

So a cell marked individually wins over the mark on its row, which
wins over the mark on its column. This lets you broadly highlight a
column and then override specific cells within it.

## Undo / Redo

Colour marks are tracked by [undo / redo](editing.md#undo-redo).
**Ctrl+Z** unmarks the last applied mark; **Ctrl+Y** re-applies. Marking
or clearing a selection of several cells, rows or columns at once is one
step, so one **Ctrl+Z** takes the whole block back.

## See also

- [Settings → Table → Default mark colour](../reference/settings.md#table-view)
  sets the default colour for the Mark shortcut.
- [Editing](editing.md) covers the broader edit semantics.
