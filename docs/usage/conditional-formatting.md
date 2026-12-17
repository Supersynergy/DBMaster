# Conditional Formatting

Where [colour marking](colour-marking.md) is something you apply by
hand, **conditional formatting** colours cells or entire rows when a value
matches a rule. Flag overdue invoices in red or empty cells in yellow. The
colours update as you edit.

Open it via **Columns -> Conditional formatting...**.

![Conditional formatting dialog](../assets/screenshots/conditional-formatting-dialog.png)

## Rules

The dialog holds a list of rules. Choose a column, an operator, a value and a colour.

| Part         | Meaning                                                                                       |
|--------------|-----------------------------------------------------------------------------------------------|
| **Column**   | A specific column, or `(any column)` to test every cell in the table.                         |
| **Operator** | How to compare the cell against the value (see below).                                        |
| **Value**    | The text or number to compare against. Ignored by the two `empty` ops.                        |
| **Colour**   | Which of the twelve [mark colours](colour-marking.md#available-colours) to paint matches. |

### Colour an entire row

For an invoice list, select **Status**, choose **equals**, enter `Overdue`
and pick red. Tick **Colour entire row** so the match on Status colours
every cell in that row, including columns that otherwise hold no status
information. Choose a specific column first; **(any column)** is for cell
rules.

The preview counts how many of the first 100 visible rows match this rule
on its own. An earlier rule or a manual mark can still change the final
colour. The rule applies beyond those 100 rows too.

### Combine conditions in one row rule

With **Colour entire row** active, use **Add condition** to check another
column. Choose **and** if all conditions must match, or **or** if any one
is enough. The same choice connects every condition in that rule.

For a dated invoice list, mark unpaid invoices before a chosen date:

1. Set **Status** to **equals** `Open`.
2. Add **Due date** **is not empty**.
3. Add **Due date** **less than** an ISO date such as `2026-11-27`.
4. Keep **and** and choose red.

The rule is paused while an added condition still needs a column or
value. Remove that condition to restore the earlier rule. Turning off
**Colour entire row** keeps the additional conditions but does not apply
them until you turn it back on. The preview counts rows that match the
whole rule, not separate conditions.

### Reuse rules in another table

1. Choose **Save row rules** to write the complete whole-row rules to
   a new JSON file. Cell-only rules and manual marks stay in the tab.
2. Open the other table's conditional-formatting dialog. Choose **Load row
   rules** and select the file.
3. Check the colour names and sample counts. Choose **Add rules** to
   append the rules after the ones already in the tab, or **Cancel** to
   leave the tab unchanged.

Column names must match exactly, but the columns may be in a different
order. A missing or ambiguous name rejects the file without applying
any rules. If the columns change after loading, load the file again.
The preview counts the first 100 visible rows for each rule on its own.

The same file works with [CLI `--mark-rules`](colour-marking.md#combine-conditions-in-a-report).
For [MCP `write_workbook`](../mcp/tools/write_workbook.md), pass the file's
JSON array as a sheet's `row_rules`.

### Operators

- `equals` / `does not equal`
- `contains` / `does not contain`
- `greater than` / `less than` / `greater or equal` / `less or equal`
- `is empty` / `is not empty`

The comparison is **numeric** when both the cell and the value look
like numbers, so `greater than 100` orders `9` before `100` correctly.
Otherwise it compares as text. Tick **Aa** on a rule to make its text
comparison case-sensitive (off by default).

## How rules combine

Rules are checked from **top to bottom**, and the **first** rule that
matches a cell decides its colour, like an if / else-if / else chain.
Put your most specific rules first, and use the **^** / **v** buttons on
each rule to move it up or down into the order you want.

Below each rule, **Rule priority** checks the first 100 visible rows with
all rules together. It counts the rows where the rule decides at least
one colour, and the rows where it matches but an earlier rule wins. A
rule that matches only where it is hidden appears in the warning colour,
so you can move it up or remove it. Manual marks are not counted.

A manual [colour mark](colour-marking.md) on a cell always wins over a
conditional rule, so you can pin an exception by hand without removing
the rule.

!!! tip "Set a value, not just a colour"
    Conditional formatting **colours** matching cells. To compute a new
    cell **value** from the same kind of if / else-if / else conditions,
    use [Conditional column](transform-column.md#conditional-column-if-else-if-else).

## Live and session-only

- Rules apply **live**: the table re-colours as soon as you add, edit,
  or remove a rule, and whenever a cell value changes.
- Rules are **per tab** and **session-only**. They do not change cell values.
- PDF includes the colours of the printed rows. Formatted XLSX export
  writes whole-row colours as static fills. Changing a status in Excel
  later does not recalculate those fills. Plain XLSX export omits them.

Use **Add rule** to append a new row, the **x** button to remove a
single rule, and **Clear all** to remove them all.

## See also

- [Colour Marking](colour-marking.md) for applying colours by hand.
- [Column Filter](search-and-filter.md) to *hide* non-matching rows
  rather than colour them.
