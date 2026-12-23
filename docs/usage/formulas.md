# Formulas

Octa supports a small subset of Excel-like formulas in two places:

1. **Inline in a cell**: type `=A1+B1` into any cell and the
   evaluated result replaces the formula on Enter.
2. **In the Insert Column dialog**: a formula entered there is
   treated as a row-1 template and applied to **every row** when the
   column is created.

You can also edit the selected cell in the ribbon's formula bar. Press
**Enter** or select the check mark to apply; **Esc** or the cross drops
the draft. Changing the selected cell or tab discards the draft instead
of applying it to the new target. The name box uses source row numbers
shown in the grid. On a loaded page, formula references still start at
its first loaded row.

## Start with an example

Open **Formula examples...** from **Insert Column** or **Find a command**.
If you do not know the function name, pick a topic next to the search label,
such as **Rounding and maths** or **Dates**. The name search then applies
within that topic. Choose **All topics** to search the complete list again.
Choose the input column and start typing a function name in English or German.
For example, search for STABW.S to find running standard deviation. The list
shows the formula that will go into the draft. With the search field focused,
use the arrow keys and **Enter**, or choose **Use example**.

The example replaces only the formula draft. Review its first results with
**Preview**, then choose **Add** when ready. **Esc** closes the example picker
without changing the draft. The examples use the row numbers of the loaded
table, even on a page that starts at a later source row.

## Syntax

| Element         | Example             | Notes                                                                                            |
|-----------------|---------------------|--------------------------------------------------------------------------------------------------|
| Cell reference  | `A1`, `AA17`, `$B$1` | Column letter and 1-based row number. A dollar sign before the row holds it fixed when filling down. |
| Operators       | `+`, `-`, `*`, `/`, `^`, `%` | Arithmetic, powers and postfix percent. |
| Parentheses     | `(A1 + B1) * 2`     | Override precedence.                                                                             |
| Numeric literal | `42`, `3.14`, `-5`, `2.5E-3` | Integers, decimals and scientific notation with `E` or `e`. |
| Whitespace | `= A1 + B1` | Allowed between tokens, not within cell addresses or numbers. |

Start a formula with `=` in the cell editor or the Insert Column dialog.

## Convert imported number text

If an imported column contains text such as `2.500,27`, calculate a numeric
column with `=ZAHLENWERT(A1;",";".")`. Its first argument is the input,
then the decimal separator and the grouping separator. The result is 2500.27.
Use `NUMBERVALUE` for the English name. Both are in **Formula examples...**.

Specify the separators of the source data, not those of your display
language. DBMaster defaults to a decimal point and comma grouping. If you
give a comma as the decimal separator and omit grouping, DBMaster uses a
point for grouping. An explicit empty grouping argument disables punctuation
grouping. Spaces in the input are ignored. Only the first character of a
separator argument is used.

A trailing percent sign scales the number: `NUMBERVALUE("9%%")` returns
0.0009. Blank cells and empty text return zero. Use `ISBLANK` first if a
missing value must stay distinct from zero. Unexpected currency symbols,
repeated decimals or grouping after the decimal give no numeric result.
For example, the Insert Column preview identifies the source cell with an
invalid value. The original text column is not changed.

## Percentages and powers

`=A1*(1-15%)` applies a 15% discount. The percent operator divides by
100; it does not change the cell's display format. Use `^` or
`POWER(base, exponent)` (`POTENZ`) for powers.

DBMaster applies signs first, then percent, then powers. Chained powers
evaluate from left to right: `2^3^2` is 64. Use parentheses to make a
different order explicit: `-(2^2)` is -4. A numeric literal such as
`1E-3` means 0.001 and is unchanged when you fill a formula column.

## Examples

```
=A1+B1              # add two columns
=(A1-B1)/B1*100     # percentage change from B1 to A1
=A1*1.05            # add 5%
=AVERAGE(A1:A3)     # average of three cells
=SUM(A1:B2, D1, 5)  # add a rectangle, a single cell and a constant
=ROUND(A1*B1, 2)    # round a line total to cents
=ABS(A1-B1)         # distance between two values
=MEDIAN(B1:B9)      # middle value in a range
```

For Insert Column, the formula is applied per-row:

| Formula   | On row 1 | On row 5 |
|-----------|----------|----------|
| `=A1+B1`  | `A1+B1`  | `A5+B5`  |
| `=A1*1.5` | `A1*1.5` | `A5*1.5` |
| `=B1-C1`  | `B1-C1`  | `B5-C5`  |
| `=SUM(A1:C1)` | `SUM(A1:C1)` | `SUM(A5:C5)` |
| `=ROUND(A1*$B$1,2)` | `ROUND(A1*$B$1,2)` | `ROUND(A5*$B$1,2)` |
| `=SUM(A$1:A1)` | `SUM(A$1:A1)` | `SUM(A$1:A5)` |

Use a fixed row for a shared input such as the exchange rate in B1.
`B$1` and `$B$1` both keep row 1 fixed. With `$B1` only the column is
fixed, so the row still advances. Insert Column fills down and never changes
column letters. It looks up all references in the table **before** inserting
the result, even when you place the new column first.

For a running sum such as `SUM(A$1:A1)`, DBMaster reads only the newly
included cells as it fills a column. A running average such as
`AVERAGE(B$1:B1)` starts at the first numeric value. The same single-pass
approach works for `COUNT`, `COUNTA` and `COUNTBLANK`; for example,
`COUNTBLANK(C$1:C1)` tracks missing entries so far. Use a single column
with a fixed start and a moving end. To order or restart totals by another
column, use **Columns > Calculated column > Running total** instead.

## Aggregate functions

`SUM`, `AVERAGE`, `MIN`, `MAX`, `COUNT` and `MEDIAN` accept rectangular ranges, single cells and arithmetic expressions. You can nest functions and separate arguments with commas or semicolons. The German names `SUMME`, `MITTELWERT` and `ANZAHL` also work.

In a range or a single-cell argument, these functions include numbers and numeric text, and skip blanks and other values. `COUNT` returns the number of included cells and scalar arguments. `MEDIAN` skips non-finite values and averages the two middle numbers when there is an even count. When there are no numbers, `AVERAGE` and `MEDIAN` return no numeric result; the other four functions return zero.

### Compare two measurements

| Formula | Returns | German name |
| --- | --- | --- |
| `=CORREL(A1:A20,B1:B20)` | Linear correlation from -1 to 1 | KORREL |
| `=SLOPE(B1:B20,A1:A20)` | Change in B per unit change in A along the fitted line | STEIGUNG |
| `=INTERCEPT(B1:B20,A1:A20)` | Value of the fitted line at X = 0 | ACHSENABSCHNITT |
| `=RSQ(B1:B20,A1:A20)` | R², the square of the Pearson correlation | BESTIMMTHEITSMASS |
| `=FORECAST.LINEAR(30,B1:B20,A1:A20)` | Predicted B at X = 30 | PROGNOSE.LINEAR |
| `=COVARIANCE.S(A1:A20,B1:B20)` | Sample covariance | KOVARIANZ.S |
| `=COVARIANCE.P(A1:A20,B1:B20)` | Population covariance | KOVARIANZ.P |

Use equal-sized ranges. DBMaster compares cells at the same relative
position and skips a pair if either cell is blank, text, a Boolean, or
non-finite. A true numeric zero counts; a value stored as text does not.
Correlation and R² are undefined if either series is constant. Slope,
intercept and forecast need variation in the X series. A constant Y
can still give a constant forecast. Population covariance
of a single numeric pair is zero; sample covariance requires at least
two pairs. Undefined results have no numeric value; use `IFERROR` if
you want a fallback.

In **Formula examples**, select the function, then the visible X and Y
columns. The draft shows the exact cell addresses and their order.
Both training ranges are fixed to the loaded rows. In the forecast
example, the first argument is the X value for the current row; it
can also refer to a separate column of new values. Replace it with a
number to predict a single point. `FORECAST` and `PROGNOSE` are accepted
as older names. **Use example** only prepares the formula. Check it with
**Preview** before adding the column. A fixed query and fixed ranges are
evaluated once. For a single forecast call with fixed training ranges,
Preview and Insert Column each fit one line, even when every query
value differs. Moving training ranges use the regular per-row evaluator.

See Microsoft's documentation for [CORREL](https://support.microsoft.com/en-us/excel/functions/correl-function)
and [SLOPE](https://support.microsoft.com/en-au/excel/functions/slope-function).
The syntax also follows Microsoft's [INTERCEPT](https://support.microsoft.com/en-us/excel/functions/intercept-function),
[RSQ](https://support.microsoft.com/en-us/excel/functions/rsq-function)
and [FORECAST.LINEAR](https://support.microsoft.com/en-us/excel/functions/forecast-and-forecast-linear-functions)
examples.

### Measure how much readings vary

For measurements of 96, 100 and 104, `=STDEV.S(A1:A3)` returns 4 in
the original units. Use the sample functions when the rows are a sample
of a larger population. Use the population functions when the range
contains every reading to describe.

| Measure | Sample (at least two numbers) | Population (at least one number) |
|---------|-------------------------------|-----------------------------------|
| Standard deviation | `STDEV.S` / `STABW.S` | `STDEV.P` / `STABW.N` |
| Variance | `VAR.S` | `VAR.P` |

Variance is in squared units. In older formulas, `STDEV`, `STABW`, `VAR`
and `VARIANZ` use the sample method. `STDEVP`, `STABWN`, `VARP` and
`VARIANZEN` use the population method.

Ranges count loaded numbers and numeric text. Blanks, other text, boolean
cells and non-finite values in ranges are skipped. A directly supplied
`TRUE` or `FALSE` counts as 1 or 0; a quoted numeric argument also counts.
If too few values are available or the result is outside the numeric
range, the formula has no result.

In Insert Column, `=STABW.S(A$1:A1)` reports the sample deviation so far.
Keep the first row fixed and let the last row move. This form reads each
newly included cell once. The first row with only one reading is blank.

### Choose a mean for rates or noisy measurements

| Formula | Use | German name |
| --- | --- | --- |
| `=GEOMEAN(A1:A12)` | Average positive growth **factors**. Subtract 1 from the result for the per-period growth rate. | GEOMITTEL |
| `=HARMEAN(A1:A12)` | Average positive rates when each rate covers the same amount, such as speeds over equal distances. | HARMITTEL |
| `=TRIMMEAN(A1:A12,20%)` | Average values after omitting the same number of low and high readings. | GESTUTZTMITTEL |

GEOMEAN and HARMEAN take up to 255 arguments, including cells, ranges
and numeric expressions. A numeric zero or negative value makes either
mean undefined. Use factors such as `1.10` and `0.90` for growth of +10%
and -10%. Averaging the rates directly gives a different answer.

TRIMMEAN rounds the number of discarded readings down to an even number
before removing half from each end. It accepts a fraction from 0 to 1.
If trimming leaves no number, the result is undefined.

These functions skip blank and Boolean cells and text stored in a range.
A code such as `0007` isn't a measurement. Exact numbers in decimal
columns are counted. For GEOMEAN and HARMEAN, a quoted number or a
Boolean entered directly as an argument is converted to a number.

Search for either function name under **Insert Column > Examples**. The
draft fixes the input range, so evaluating the same result for an entire
calculated column doesn't scan the range for each output row. Replace the
trim example's 20% with your intended share before selecting **Add**.
The range covers loaded rows, not only those visible through a filter.

See Microsoft's [GEOMEAN](https://support.microsoft.com/en-us/excel/functions/geomean-function),
[HARMEAN](https://support.microsoft.com/en-us/excel/functions/harmean-function) and
[TRIMMEAN](https://support.microsoft.com/en-au/excel/functions/trimmean-function) references.

### Find percentiles and quartiles

To find the 95th-percentile response time, enter
`=PERCENTILE.INC(A1:A5,95%)`. With times of 100, 120, 160, 200 and 300 ms,
the result is 280 ms. The inclusive method uses the minimum at 0% and
the maximum at 100%. `PERCENTILE.EXC` uses a different ranking and
returns no result if the sample cannot support the requested percentile.

| Formula | What it finds |
|---------|---------------|
| `=QUARTILE.INC(A1:A5,1)` | First quartile. Use 2 for the median and 3 for the third quartile. |
| `=QUARTILE.EXC(A1:A5,3)` | Third quartile using the exclusive method. |
| `=QUANTIL.INKL(A1:A5;95%)` | The same inclusive percentile with the German function name. |

German names also include `QUANTIL.EXKL`, `QUARTILE.INKL` and
`QUARTILE.EXKL`. `PERCENTILE`, `QUANTIL` and `QUARTILE` use the inclusive
method. Inclusive quartiles accept 0 for the minimum and 4 for the
maximum; exclusive quartiles accept 1 to 3. The quartile argument is
truncated to an integer.

Use a single cell or rectangular range. Only finite loaded numbers and
numeric text in that range count. An empty sample gives no result.
Use `$A$1:$A$5` in Insert Column to keep the sample fixed while reading
the percentile from a different cell on each row. Formulas store the
result, not a formula that recalculates.

### Check for missing entries

| Formula | What it checks |
|---------|----------------|
| `=COUNTA(A1:C20)` | Counts stored values, including text, dates, zero and `FALSE`. |
| `=COUNTBLANK(A1:C20)` | Counts empty cells and stored empty text. |
| `=IF(ISBLANK(C1),1,0)` | Flags a truly empty cell, not stored empty text. |

The German names are `ANZAHL2`, `ANZAHLLEEREZELLEN` and `ISTLEER`.
`COUNTA` also counts stored empty text, so it is not the inverse of
`COUNTBLANK`. Neither a space nor zero is blank. The two counts use only
loaded cells; `ISBLANK` returns no result for an unloaded address.

### Conditional totals, counts and averages

| Formula | Result |
|----------|--------|
| `=COUNTIF(A1:A100,"West")` | Count rows whose region is West. |
| `=SUMIF(A1:A100,"West",B1:B100)` | Add the amounts for West. |
| `=AVERAGEIF(B1:B100,">="&D1)` | Average amounts at or above the threshold in D1. |

Use a number, a cell reference or quoted text as the criterion. Text
matching ignores case. In text criteria, `*` matches any text and `?`
matches one character. Use `~*` or `~?` for a literal wildcard and
double a quote inside a literal, as in `"A1""blue"`. Numeric comparisons
include numeric text. Use `""` for blank cells, `"<>"` for nonblank cells,
and unquoted `TRUE` or `FALSE` for boolean cells.

If you supply a value range, its top-left cell is where the sum or average
starts. The size and shape come from the criterion range, so prefer matching
rectangles to make the mapping clear. Only loaded cells are considered.
`AVERAGEIF` returns no number if none of the matching values are numeric.
The German names `ZÄHLENWENN`, `SUMMEWENN` and `MITTELWERTWENN` also work.

### Require several conditions at once

| Formula | Result |
|---------|--------|
| `=COUNTIFS(A1:A100,"West",B1:B100,"Paid")` | Count paid records in West. |
| `=SUMIFS(C1:C100,A1:A100,"West",B1:B100,"Paid")` | Total their amounts from column C. |
| `=AVERAGEIFS(C1:C100,A1:A100,"West",C1:C100,">="&D1)` | Average West amounts at or above the threshold in D1. |
| `=MINIFS(C1:C100,A1:A100,"West",B1:B100,"Paid")` | Find the smallest paid amount in West. |
| `=MAXIFS(C1:C100,A1:A100,"West",B1:B100,"Paid")` | Find the largest paid amount in West. |

Every condition must match. Each range must have the same height and
width, but ranges may start in different places. A single cell is a
one-cell range. Use up to 127 range/criterion pairs. Except for
`COUNTIFS`, put the value range first.

Only positions loaded in every range are considered. `COUNTIFS` and
`SUMIFS` return zero if nothing matches. `MINIFS` and `MAXIFS` use finite
numeric values (including numeric text) and return zero if there are none.
`AVERAGEIFS` returns no number in that case. The German names are
`ZÄHLENWENNS`, `SUMMEWENNS`, `MITTELWERTWENNS`, `MINWENNS` and `MAXWENNS`.

To fill group totals into a new column, fix the source ranges and let
the criterion cells advance with each row. For example,
`=SUMIFS($C$1:$C$100,$A$1:$A$100,A1,$B$1:$B$100,B1)` totals the
current row's region and status. DBMaster can reuse the result when the
same pair appears again.

### Total records in a date window

Use the first day of the next period as the upper bound. This includes
timestamps throughout the last day. For example, with invoice dates in A
and amounts in B, this totals March invoices:

```text
=SUMIFS(B1:B100,A1:A100,">="&DATE(2024,3,1),A1:A100,"<"&DATE(2024,4,1))
```

The conditional functions compare typed dates and timestamps as serial
numbers, including the time of day as a fraction. A typed date in D1 also
works as a threshold with `">="&D1`. Timestamps with an offset use their
displayed date and time, without converting to UTC. Plain text such as
`"2024-03-01"` is not converted to a date in a numeric comparison.

### Compare clock readings and elapsed time

With region in A, clock time in B and order count in C, find the highest
order count recorded in West from 18:00 onwards:

```text
=MAXIFS(C1:C100,A1:A100,"West",B1:B100,">="&TIME(18,0,0))
```

Typed clocks and elapsed durations are compared as fractions of a day.
For a duration, one day is `1` and values above that are not wrapped.
Use a typed cell as a criterion, or use `TIME(18,0,0)` or
`TIMEVALUE("18:00")` for a clock threshold. Plain clock text is not
coerced to a number during a comparison.

### Weighted totals and averages

Use `=SUMPRODUCT(B1:B100,C1:C100)` to multiply each unit price in B
by its quantity in C and add the line amounts. Divide by
`SUM(C1:C100)` for the weighted unit price. Wrap the division in
`IFERROR` if a zero total quantity needs a fallback.

Give every range the same height and width. DBMaster pairs cells by
position within their ranges, counts numeric text as a number, and
treats blanks and other text as zero. Only positions loaded in every
range are used. A scalar expression is a one-cell argument. Pass
the ranges as separate arguments rather than multiplying ranges
inside the call. The German name is `SUMMENPRODUKT`.

### Measure differences between plan and actual

`SUMXMY2(A1:A20,B1:B20)` squares the difference at each corresponding
position and adds the results. A positive and a negative error do not
cancel. Give the ranges the same height and width. A pair with a blank,
text or a Boolean is skipped without shifting either range; zero is a
number. Only loaded pairs are used. In German use `SUMMEXMY2`.

For four complete pairs, `SQRT(SUMXMY2(A1:A4,B1:B4)/4)` gives the root
mean square error in the original units. Use the number of numeric
pairs rather than the number of rows if some pairs are missing.

`SUMSQ(3,4)` returns 25. Use `SUMSQ(C1:C20)` if the deviations are
already in one column. It accepts up to 255 arguments. Plain text,
Booleans, blanks and non-finite readings in a referenced range are
ignored. A directly entered Boolean or numeric text is counted.
The German name is `QUADRATESUMME`.

Open **Insert Column > Examples** and search by either name to choose
the source columns without writing a formula by hand.

## Single-value functions

- `SQRT(value)` (`WURZEL`) takes the nonnegative square root. A negative
  value has no result unless you provide a fallback with `IFERROR`.

- `ABS(value)` returns the magnitude without the sign.
- `ROUND(value, places)`, also `RUNDEN`, rounds to a whole number of
  decimal places. Use a negative number of places to round to the left
  of the decimal point. For example, `ROUND(125, -1)` returns `130`.
  Halfway values round away from zero, so `ROUND(-1.475, 2)` returns `-1.48`.
- `ROUNDUP(value, places)` (`AUFRUNDEN`) rounds away from zero.
  `ROUNDUP(-3.14159, 1)` returns `-3.2`. Use `ROUNDUP(A1/B1, 0)`
  to calculate how many whole boxes a positive quantity needs.
- `ROUNDDOWN(value, places)` (`ABRUNDEN`) rounds towards zero.
  `ROUNDDOWN(-3.14159, 1)` returns `-3.1`.
- `TRUNC(value[, places])` (`KÜRZEN`) also rounds towards zero, but
  defaults to zero places. `TRUNC(-8.9)` returns `-8`.

These functions change the calculated value, not just its display.
They accept whole numbers for `places`, including negative values.
Open **Examples** in **Insert Column** and search by either function name.

## Round to a pack size or a fixed increment

| Formula | Result | German name |
| --- | --- | --- |
| `=CEILING.MATH(19,12)` | 24 units to order if cartons contain 12. | OBERGRENZE.MATHEMATIK |
| `=FLOOR.MATH(19,12)` | 12 units that fit in complete cartons. | UNTERGRENZE.MATHEMATIK |
| `=MROUND(18,12)` | 24, the nearest multiple. Halfway values round away from zero. | VRUNDEN |

Ceiling and floor use the magnitude of the step, defaulting to 1.
By default ceiling rounds up and floor rounds down, including negative
values. A nonzero third argument reverses the direction for negative
values only: `CEILING.MATH(-19,12,1)` returns -24 and
`FLOOR.MATH(-19,12,1)` returns -12.

MROUND needs a step and rejects opposite nonzero signs, so use
`MROUND(-18,-12)` for -24. A zero step returns zero. DBMaster breaks
decimal midpoint ties consistently; Excel documents that these cases
can round in either direction.

Find any of the six names in **Insert Column > Examples**. The draft
uses a step of 12 with the selected source column. Change the step
before applying the formula.

Microsoft references: [CEILING.MATH](https://support.microsoft.com/en-us/excel/functions/ceiling-math-function),
[FLOOR.MATH](https://support.microsoft.com/en-us/excel/functions/floor-math-function)
and [MROUND](https://support.microsoft.com/en-us/excel/functions/mround-function).

## Plan a loan or regular savings

| Formula | Calculates |
| --- | --- |
| `=PMT(5%/12,36,A1)` | Monthly payment on the principal in A1. A positive principal gives a negative payment. |
| `=PV(5%/12,36,-A1)` | Amount needed today to fund 36 monthly withdrawals of the amount in A1. |
| `=FV(5%/12,36,-A1)` | Balance after 36 monthly deposits of the amount in A1. |

German names: `RMZ`, `BW` and `ZW`. In **Find a command**, type an exact
function name to open its example. You can also browse **Payments** in
**Insert Column > Examples**. The 5% annual rate and 36 months in the
draft are samples. Check the signs and replace those values before adding
a column.

Use a rate per payment period and a matching number of periods. For monthly
payments at a nominal annual rate of 5%, use `5%/12`. Cash paid out is
negative; cash received is positive. Use the optional fourth argument for a
target balance in PMT or PV, or an opening balance in FV. It defaults to
zero. The optional fifth argument is `0` for payments at the end of each
period (the default), or `1` for the beginning. For example,
`=FV(5%/12,36,-A1,0,1)` deposits at the beginning of each month.

Use `0` for a no-interest loan. A rate of -100% or below is invalid.
PMT needs a positive number of periods; PV and FV also accept zero.
These calculations assume a fixed rate and payment and exclude fees.
See [Microsoft's payment and savings examples](https://support.microsoft.com/en-gb/excel/using-excel-formulas-to-figure-out-payments-and-savings).

## Discount a schedule of payments

- `=NPV(10%,B1:B3)` (German `=NBW(10%;B1:B3)`) discounts regular
  payments. The first numeric payment is at the end of period one.
  Add an amount paid today separately, for example `=A1+NPV(10%,B1:B3)`.
  Blanks, text and booleans in the range are ignored. Enter an actual
  zero to keep a period with no payment. If amounts were imported as
  text, convert them to numbers first.
- `=XNPV(10%,B1:B4,C1:C4)` (German
  `=XKAPITALWERT(10%;B1:B4;C1:C4)`) discounts payments with actual dates.
  Include the starting payment in the range. Pair equal-length rows or
  columns of amounts and dates. The first date is the valuation date
  and cannot be later than any subsequent date. Later entries can be
  out of order, and several payments can share a date. Use at least
  one positive and one negative amount.

Use a per-period rate for NPV and an annual rate for XNPV. XNPV divides
elapsed calendar days by 365 and accepts date or timestamp cells, ISO
date text and Excel serial dates. It rejects a missing date or a
non-numeric amount instead of shifting the payments out of alignment.
Both rates must be greater than -100%.

Open **Examples** in **Insert Column** and search for either name.
The draft uses 10% as an example and fixes the selected ranges with
`$`. Replace the rate and check the addresses before you add the
column. The draft covers the loaded rows; filtering the grid does not
change the requested ranges. A full-range total repeats in every output
row. Use it as a cell formula if you only need one result.

## Check imported text and codes

Suppose A1 holds the code `SKU-01`. These functions return numbers, so
their results can be filtered, compared or used in other formulas.

| Formula | Result | Use |
| --- | ---: | --- |
| `=LEN(A1)` | 6 | Check an ID's length, including spaces. |
| `=EXACT(A1,"SKU-01")` | 1 | Check spelling and case. A difference gives 0. |
| `=IFERROR(FIND("-",A1),0)` | 4 | Locate a delimiter. Return 0 when it is missing. |
| `=IFERROR(SEARCH("sku-??",A1),0)` | 1 | Find a code prefix and any two characters. |

Find `LÄNGE`, `IDENTISCH`, `FINDEN` and `SUCHEN` under **Insert Column >
Examples**. The SEARCH draft uses `sku-??`; replace it with your pattern.
Text cells retain their leading zeroes and
spaces. Numeric arguments use their unformatted value, and blank cells
act as empty text. Combine pieces with `&`, for example `LEN(A1&"/"&B1)`.

`FIND` is case-sensitive, treats wildcard characters literally and takes
an optional starting position, counted from 1. Use a whole number.
`LEN` counts Unicode characters, not UTF-8 bytes. A combining accent or
emoji variation selector still counts separately. `FIND` uses the same
positions. `EXACT` does not change case or normalise accents.

`SEARCH` ignores case and returns the first matching position in the
original text. Its optional start follows the same rules as FIND.
Use `?` for one character or `*` for zero or more. Write `~?`, `~*` or
`~~` to match those signs literally. Accents are not removed. A missing
match produces no result unless you supply a fallback with `IFERROR`.
See [Microsoft's SEARCH reference](https://support.microsoft.com/en-us/excel/functions/search-function).

## Rank scores and find the highest or lowest values

With scores `90, 75, 75, 60` in column A:

| Formula | Result | Meaning |
| --- | ---: | --- |
| `=RANK.EQ(A2,$A$1:$A$4)` | 2 | Both 75s share second place. The next rank is 4. |
| `=RANK.AVG(A2,$A$1:$A$4)` | 2.5 | The two 75s share the average of second and third place. |
| `=LARGE(A1:A4,3)` | 75 | The third-largest value; duplicates count. |
| `=SMALL(A1:A4,1)` | 60 | The smallest value. |

A nonzero third argument to either RANK function ranks from the smallest
value. Both return no result if the score is absent. LARGE and SMALL
need a whole-number position from 1 to the count of numeric values.
The range uses only loaded finite numbers and numeric text, not blanks.

In **Insert Column**, fix the comparison range with dollar signs and
leave the first reference relative. In `=RANK.EQ(B1,$B$1:$B$5000)`,
B1 advances row by row while DBMaster sorts the comparison values once.
The German names are `RANG.GLEICH`, `RANG.MITTELW`, `KGRÖSSTE` and
`KKLEINSTE`. The older names `RANK` and `RANG` also work like RANK.EQ.

## Calculate shift hours across midnight

With a start time in A1 and a finish time in B1, use:

```text
=24*MOD(TIMEVALUE(B1)-TIMEVALUE(A1),1)
```

From 22:30 to 06:15 the result is 7.75 hours. Use this formula for
shifts shorter than 24 hours; equal start and finish times return zero.
`TIMEVALUE` returns a fraction of a day from a clock cell, timestamp
or text such as `18:45` or `6:45 PM`. For timestamps with an offset it
uses the written clock time, not UTC. It does not take an elapsed duration.

- `TIME(12,30,0)` builds a day fraction. Inputs from 0 to 32,767 are
  truncated to whole units; overflow carries into the next unit and
  wraps at midnight.
- `HOUR`, `MINUTE` and `SECOND` extract parts from clock values and
  nonnegative numeric day fractions. For a nonnegative elapsed duration
  such as 27:15:00, the hour part is 3, not 27.
- `MOD(number,divisor)` returns a remainder with the divisor's sign.
  A zero divisor has no numeric result.

German names: `ZEIT`, `ZEITWERT`, `STUNDE`, `MINUTE`, `SEKUNDE` and `REST`.

## Report by date

- `=YEAR(A1)`, `=MONTH(A1)` and `=DAY(A1)` extract parts of an invoice date.
- `=DAYS(DATE(2024,3,31),A1)` counts calendar days from the invoice date
  to 31 March. It returns a negative number if the invoice comes after that date.
- `=WEEKDAY(A1,2)` returns 1 for Monday through 7 for Sunday. Omit the
  second argument for Sunday as 1; use `3` for Monday as 0. Modes
  `11` to `17` number from 1 starting on Monday through Sunday, respectively.

These functions accept date and timestamp cells, ISO date text
(`YYYY-MM-DD`) and numeric Excel 1900 serials. They ignore time of day
and use the displayed calendar date for a timestamp with an offset.
`DATE` returns a number, not a formatted date. It normalises overflowing
months and days: `DATE(2025,1,0)` refers to 31 December 2024.

Use four-digit years. Values from 0 to 1899 have 1900 added to them.
DBMaster uses the Gregorian calendar: it rejects numeric serial 60, the
fictional 29 February 1900. Day differences crossing that boundary and
weekdays before March 1900 follow the real calendar, not Excel's legacy
behaviour. Raw serials from the 1904 system are not supported.

German names: `DATUM`, `JAHR`, `MONAT`, `TAG`, `TAGE` and `WOCHENTAG`.

### Move billing dates and find the month end

| Formula | Result |
| --- | --- |
| `=EDATE("2024-01-31",1)` | 29 February 2024. The day is clamped if the new month is shorter. |
| `=EOMONTH("2024-01-15",0)` | 31 January 2024. Use 0 for the current month. |
| `=EOMONTH("2024-03-10",-1)` | 29 February 2024. A negative offset goes backwards. |
| `=ISOWEEKNUM("2021-01-03")` | 53, the last ISO week of 2020. |

Month offsets truncate fractions towards zero. ISO weeks start on Monday;
week 1 contains the year's first Thursday. The first days of January can
belong to the previous ISO year, and the last days of December to the next.
Avoid grouping by calendar year plus ISO week when your data spans New Year.

Find the German names `EDATUM`, `MONATSENDE` and `ISOKALENDERWOCHE`
under **Formula examples**. [Microsoft's date-function reference](https://support.microsoft.com/en-us/excel/date-and-time-functions-reference)
describes the Excel equivalents.

EDATE and EOMONTH return serials, so you can use the results in another
formula or subtract a date with DAYS. For actual date values in a new
column, select **Date32** in **Insert Column**. Preview shows ISO dates,
and an XLSX export writes them as dates. A non-integer, an out-of-range
result or the fictional serial 60 leaves a blank cell. Other output types
retain numerical formula results. Use a numeric type for ISO week numbers.

### Count working days or set a deadline

- `=NETWORKDAYS(A1,B1,$D$1:$D$12)` counts working days from A1 to B1,
  including both ends if they are working days. The count is negative
  if the end date comes first.
- `=WORKDAY(A1,5,$D$1:$D$12)` finds the date five working days after A1.
  A negative offset goes back in time; zero returns A1's date. The result
  is an Excel date serial, not a formatted date.

By default Saturday and Sunday are off. The holiday argument accepts
a date or a cell range. Blank cells and duplicate dates do not add
holidays. To choose other days off, use `NETWORKDAYS.INTL` or
`WORKDAY.INTL` with the weekend argument before the holidays. For example,
`=WORKDAY.INTL(A1,5,"0000110",$D$1:$D$12)` treats Friday and Saturday as
days off. The seven mask positions start on Monday; `1` means a day off.
You can also use [Excel's weekend numbers](https://support.microsoft.com/en-us/excel/functions/workday-intl-function),
such as `7` for Friday and Saturday or `11` for Sunday alone.

German names: `NETTOARBEITSTAGE` and `ARBEITSTAG`, with or without `.INTL`.

## Choose a result or handle a calculation error

- `=IF(A1="West",B1*0.9,B1)` applies a discount to West only.
  Compare numbers or text with `=`, `<>`, `<`, `<=`, `>` or `>=`.
  Text comparison ignores case. A numeric test is true when it is nonzero,
  and a missing false result is zero. The German name is `WENN`.
- `=IFERROR(B1/C1,0)` uses zero when the division cannot be calculated.
  The German name is `WENNFEHLER`. Choose the fallback deliberately: it
  replaces the error rather than correcting the input.

An `IF` evaluates only the selected result. `IFERROR` evaluates the
fallback only if the first calculation fails. Every expression must
still be syntactically valid. Results are numeric; use **Conditional
column** to assign text labels based on rules.

### Combine tests and choose a tier

- `=IF(AND(A1>=100,B1="Paid"),A1*10%,0)` calculates commission only
  for paid orders of at least 100.
- `OR` succeeds when at least one test is true, and `NOT` reverses one
  test. `XOR` succeeds when an odd number of tests are true.
- `=IFS(A1>=500,20,A1>=100,10,TRUE,0)` takes the result for the first
  true test. Use a final `TRUE` pair for a default. Without a match
  there is no numeric result.

`AND`, `OR`, `NOT` and `XOR` return 1 for true or 0 for false, and
evaluate every supplied test. For example, `AND(FALSE,1/0)` still
reports an error. `AND`, `OR` and `XOR` can also take cell ranges:
numbers and booleans count, but text and blank cells are ignored.
If there are no usable inputs, they return no number.

In DBMaster `IFS` does not calculate later tests or unused results.
Their syntax still has to be valid. Give each test a result; an
explicitly empty result, as in `IFS(TRUE,)`, is zero. The German
names are `UND`, `ODER`, `NICHT`, `XODER` and `WENNS`. Use
`WAHR` or `FALSCH` in place of `TRUE` or `FALSE`.

### Map a status or choose a numbered option

- `=SWITCH(A1,"Paid",10,"Open",5,0)` assigns 10 to Paid and 5 to
  Open. The first matching case wins; the optional last value is the
  default. With no match and no default, the result stays empty.
  Text matching ignores case, but spaces count. A text code such as
  "001" stays distinct from the number 1.
- `=CHOOSE(B1,10,20,30)` returns the first, second or third number.
  The index starts at 1. A fractional index is truncated, so 2.9
  selects the second number. An index outside the list gives no result.

Find the drafts under **Logic** in **Insert Column > Examples**, or
search by name. The German names are **ERSTERWERT** and **WAHL**.
Replace the sample status labels with your own. The CHOOSE draft uses
IFERROR to give 0 when the index is outside its three choices.

These formulas return a single number. DBMaster checks the syntax of
every argument, even though it calculates only the selected result.
See Microsoft's documentation for [SWITCH](https://support.microsoft.com/en-gb/excel/functions/switch-function)
and [CHOOSE](https://support.microsoft.com/en-us/excel/functions/choose-function).

## Look up a value or position

- `=XLOOKUP(D1,$A$1:$A$100,$B$1:$B$100,-1)` finds the ID in D1 and
  returns its price from column B. It uses `-1` only if the ID is not
  found. An omitted fallback returns no number when there is no match.
- `=XMATCH(D1,$A$1:$A$100)` returns the ID's position from the start
  of the search range, starting at 1. An absent match returns no number.

Search one row or column at a time. For `XLOOKUP`, give the return range
the same shape and length as the search range. The result and fallback
are numeric, including numeric text from a matched cell. Non-numeric
matched cells cause an error instead of using the fallback. Lookups do
not spill into other cells.

Text matches ignore case, but text IDs, numbers and booleans remain
distinct. Search starts at the first loaded cell by default. To prefer
the last match, pass `-1` as the last argument:
`=XLOOKUP(D1,A1:A100,B1:B100,-1,0,-1)` or `=XMATCH(D1,A1:A100,0,-1)`.
Match mode `0` is exact. Mode `2` enables text wildcards `*` and `?`
with `~` to escape them. The German names are `XVERWEIS` and
`XVERGLEICH`.

### Find a numeric threshold in a large catalogue

Match mode `-1` takes the exact or next smaller numeric key; mode
`1` takes the exact or next larger one. For example,
`=XLOOKUP(D1,A1:A100,B1:B100,0,-1)` returns the rate at the highest
threshold not above D1, or zero if there is none. The default search
works with unsorted keys and skips non-numeric keys in these modes.

For sorted numeric keys, use search mode `2` for ascending order or
`-2` for descending order. For example,
`=XMATCH(D1,A1:A100000,0,2)` finds a numeric ID without scanning the
whole range. This also works with match mode `-1` or `1` and returns
the first entry when the chosen key repeats. The search does not check
the entire range. **Do not use it with unsorted or mixed-type keys**;
use search mode `1` or `-1` instead. Binary search does not use wildcards.

### Look up a price or tier in a rectangular range

- `=VLOOKUP(D1,$A$1:$C$100,3,FALSE)` searches column A for the ID in D1
  and returns the number from column C, the third column of the range.
- `=HLOOKUP(B4,$A$1:$F$3,3,FALSE)` searches the top row and returns the
  number from the third row of the range, in the same column.

Use `FALSE` or `0` for IDs. It takes the first match and supports `*` and
`?` in text keys; prefix a wildcard with `~` to match it literally.
`TRUE`, `1` or an omitted mode uses ascending numeric thresholds instead.
It chooses the largest threshold not above the key, taking the last entry
if that threshold repeats. Unsorted keys, gaps and non-numeric keys are
not supported in threshold mode. The result is still a single number.
The German names are `SVERWEIS` and `WVERWEIS`.

### Find the value at a row and column intersection

`=INDEX(B2:D4,MATCH("West",A2:A4,0),MATCH("February",B1:D1,0))`
finds West down the left-hand labels and February across the top, then
returns the number where they meet. Positions start at 1 within the
result range. For a single row or column, `=INDEX(B2:D2,2)` returns
its second cell. INDEX returns one number, not a whole row or column.

`MATCH` (German `VERGLEICH`) returns a position. Use mode `0` to find the
first exact match, including text keys with `*` or `?`. Escape a wildcard
with `~`. Unlike XMATCH, MATCH defaults to mode `1`, which takes the
largest key at or below the requested value in ascending numeric data.
Mode `-1` takes the smallest key at or above it in descending numeric
data. Unsorted or non-numeric thresholds are refused.

## What gets evaluated

In arithmetic expressions, the engine converts each referenced cell to a number:

- **Numeric columns** (Int*, Float*) are used directly.
- **String columns** are parsed via `parse::<f64>()`. The cell is
  flagged as non-numeric if parsing fails.
- **Null cells** are coerced to `0.0`.
- **Boolean / Date / DateTime / Binary / Nested** are non-numeric;
  surfaced as errors (see below).

The result is rendered as a number with `Display` precision.
Division by zero yields no numeric result. Inline editing keeps the input
as text; Insert Column leaves that result empty.

## When a formula can't be evaluated

If an arithmetic expression references a non-numeric cell (a string that doesn't parse,
a date, a binary blob), the formula short-circuits and the row's
output is empty. For the Insert Column path, a banner appears above
the table:

> *Formula skipped N of M rows; first non-numeric reference: cell
> (row, column) → "...".*

This makes it obvious that some rows didn't get a value, and points
at the first problematic cell so you can fix the column type or
clean the data.

The error short-circuits at the **first** bad cell per row, not per
formula, so fix that one and re-evaluate to see the next one.

## Insert Column with a formula

From [**Columns → Insert column…**](editing.md#inserting-columns):

![Insert column dialog with a formula](../assets/screenshots/insert-column-formula.png)

1. **Name**: the new column's name.
2. **Type**: pick a numeric type (Int64 / Float64) when the formula
   produces numbers.
3. **Insert at position**: 1-based column position; the default is to append.
4. **Formula**: start the expression with `=`.

Open **Preview (sample)** to check up to three results. If a visible row
is selected, the sample starts there and follows the order shown in the
table. Without a visible selection it starts at the first loaded row.
The row labels match the grid, including on later pages. Formula references
such as `A1` still refer to positions in the loaded page.

The preview does not add a column or change any cells. **Add** still
evaluates the formula for every loaded row, including rows hidden by a filter.

## Limitations

- For relational lookups, use [Join Tables](join-tables.md) or [SQL](sql.md).
- **No cross-sheet references.** Single table only.
- Formulas return numbers. Text is allowed in comparisons and criteria,
  and `&` joins parts of a criterion. These are not general string operations.
- DBMaster calculates values when you apply the formula. Editing an input
  afterwards does not recalculate already filled cells.

If your use case bumps against these, the
[SQL panel](sql.md) is almost always the right tool:
DuckDB has the full spectrum of analytical functions plus joins,
group-by, window functions, and more.

## See also

- [SQL panel](sql.md) runs DuckDB queries against the
  loaded table.
- [Date / Time calculation](date-time-calculation.md) derives a new
  column from date, datetime, or duration values.
- [Editing](editing.md) covers how Insert Column dialogs work.
