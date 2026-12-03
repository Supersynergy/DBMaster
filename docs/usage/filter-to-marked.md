# Filter to Marked

**Data > Filter to marked** hides everything except what you have colour-marked,
so you can drill down to the rows and columns you care about. Choose the same
menu entry again (now labelled "Clear filter to marked"), or remove its
chip above the grid. Either brings back columns that this filter hid.

## What stays

- **Marked rows** stay; unmarked rows are hidden.
- **Marked columns** stay; unmarked columns are hidden.
- **Marked cells** are handled per a setting (**Settings > Filter to marked:
  cells**):
    - *Keep rows* (the default): keep the marked cell's row.
    - *Keep columns*: keep the marked cell's column.
    - *Keep rows and columns*: keep both.

Filter to marked combines with the search box and column filters, exactly like
every other filter, so they all apply together. Turning it off restores any
columns you had hidden manually beforehand.

## Filter by one colour instead

Right-click a coloured cell and choose **Filter by colour**. DBMaster keeps
rows with that cell's colour in the **same column**. Or select the cell
and run **Filter by colour** from **Find a command**. Other search and
column filters still apply. The filter chip above the grid shows the column
and colour; click it to clear just that filter.

Manual colours take priority over conditional formatting. Temporary
highlights from search, selection, validation or outlier detection do not
count. Load the whole table first if it is showing a preview or a page.
Colour filtering does not hide columns or remove marks.

See also [Colour Marking](colour-marking.md).
