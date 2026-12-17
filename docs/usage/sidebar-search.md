# Sidebar Search

A database connection can hold hundreds of schemas and thousands of tables,
and a bucket can hold far more objects than anyone scrolls through. The
**Databases** and **Cloud** sections of the sidebar each have a search box
under their header.

## Filter as you type

Type part of a name, in any case. The tree narrows at once to the entries
that match:

- A table, object or folder whose name matches stays visible.
- A schema, catalog or folder with a match somewhere below it opens by
  itself, so the match is on screen without clicking.
- A schema or folder whose own name matches shows everything inside it.
- Connections always stay listed, because a search starts from them.

In **Databases**, type words from different levels in any order. For example,
`orders finance west` finds the table `orders` in the `finance` schema of
the `West` connection, but not the same table under `East`. Every word
must match on the same connection, catalog, schema and table path.
This searches names, not row values or inferred relationships.

### When you do not know the spelling

Type `muenchen rechunng` to find `Rechnung` on the `München` connection.
A word of four or more letters can have one letter inserted, omitted,
replaced or swapped with its neighbour. From eight letters, two such edits
are allowed. Names shorter than four letters are not typo candidates.
Five letters suffice to match a mistyped beginning inside a
longer identifier, such as `rechunng` in `offeneRechnungspositionen`.
Accents and common German spellings also work: `cafe` finds `Café`,
and `strasse` finds `Straße`.

Wrap a word or phrase in double quotes to require the literal text:
`"ERP West" "Rechnung"`. Use two double quotes within a phrase for a quote in the name: `"A""B"`
finds `A"B`. Case is ignored. Short terms, numbers and terms
containing punctuation are literal substrings even without quotes:
`2025` will not be corrected to `2026`. The search never changes what
you typed or opens a suggested table automatically.

This only looks at what the tree has already loaded, the parts you have
opened before. It needs no network, so it is instant.

## Search all

Press <kbd>Enter</kbd> in the search box, or click **Search all**, to look
through the parts you have not opened yet. Octa walks the connections you
have expanded in the background:

- **Databases**: table names in expanded connections, including catalogs.
  Where the catalogue covers the tree, Octa reads schema and table
  names together in ordered pages. SQL Server, Trino, Snowflake, Databricks, BigQuery
  and Athena use their own schema and table listings. A failed catalogue query also takes that route. That walk stops after 500 schemas
  across the search and reports the limit. No table rows are read.
  In Trino, the connector can also cap a list of names at the initial row
  limit. An absent table in a large Trino listing is not proof it does not exist.
- **Cloud**: every file and folder below the root of every expanded
  connection. For a connection to a whole account, it searches inside the
  buckets you have opened. It stops after 10,000 objects. A search matches
  names; type a `/` and it matches the whole path instead, so `2024/sales`
  finds everything in a `sales` folder under `2024`.

While it runs, a spinner shows under the box with a **Cancel** button next to
it. Cancel stops the search at once, including a long walk through a big
bucket, and drops what it had found so far.

Database results show literal matches before spelling variants and typo
matches. Within the same match quality, an exact table name comes first,
then connection, catalog, schema and table.

The results appear as a list under the search box, each with where it lives.
Click a table or file to open it, exactly as clicking it in the tree would.
Click a folder (shown with a trailing `/`) and the tree opens down to it. When the walk
stopped at its limit the list says so; type more of the name to narrow it.

Only expanded connections are searched. Opening a connection is what
connects to it, and a connection you have not opened may need a sign-in, so
the search never does that behind your back. In Databases, if a connection
or one of its schemas cannot be read, the results identify the connection by its number
in the configured list, without showing its name, path or technical error. Tables found in readable
schemas and connections can still be opened.

Changing the text in the box clears the result list, and the clear button
next to the box empties both.
