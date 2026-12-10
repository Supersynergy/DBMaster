<p align="center">
  <img src="docs/assets/dbmaster-hero.png" alt="DBMaster 0.22.2 illustrated workbench showing a tabbed CSV order grid with SUMIFS formula evaluation, in-place DuckDB SQL query, and the Cross-Source Lead Evidence drawer." width="960">
</p>

<h1 align="center">DBMaster</h1>

<p align="center">
  <strong>Search tables across 20+ formats and trace every match to its original row.</strong>
</p>

<p align="center">
  <a href="https://github.com/Supersynergy">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/Supersynergy/Supersynergy/main/assets/supersynergy-logo-dark.png">
      <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/Supersynergy/Supersynergy/main/assets/supersynergy-logo.png">
      <img src="https://raw.githubusercontent.com/Supersynergy/Supersynergy/main/assets/supersynergy-logo.png" alt="Made by SuperSynergy" height="44">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://github.com/Supersynergy/DBviewy/releases/tag/dbmaster-v0.22.2-build.20261203.141"><img alt="Release 0.22.2" src="https://img.shields.io/badge/Release-0.22.2_Apple_Silicon-2563EB?style=flat-square&logo=apple"></a>
  <img alt="20+ Data Formats" src="https://img.shields.io/badge/Formats-CSV_%7C_XLSX_%7C_Parquet_%7C_SQLite_%7C_20%2B-059669?style=flat-square">
  <img alt="DuckDB SQL and Formulas" src="https://img.shields.io/badge/Engine-Native_Rust_%2B_DuckDB_SQL-111827?style=flat-square&logo=rust">
  <img alt="CLI and MCP Server" src="https://img.shields.io/badge/Interfaces-Desktop_%7C_CLI_%7C_MCP-6D28D9?style=flat-square">
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/License-MIT-374151?style=flat-square"></a>
</p>

<p align="center">
  <a href="#quick-start--downloads"><strong>Download Build 20261203.141</strong></a> ·
  <a href="#whats-new-in-build-20261203141">What's New</a> ·
  <a href="#features-at-a-glance">Features</a> ·
  <a href="#dbmaster-vs-excel">DBMaster vs Excel</a> ·
  <a href="FEATURES.md">Full Catalog</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="#local-data-privacy--limits">Privacy</a>
</p>

---

*Illustrated desktop workbench with synthetic demo files (`dbviewy-orders.csv`, `lead-demo-kontakte.csv`, `lead-demo-import.csv`). DBMaster is a local-first, MIT-licensed Rust fork of [Octa](https://github.com/thorstenfoltz/octa) (based on Octa 0.22.1). The existing GitHub repository URL (`Supersynergy/DBviewy`) is preserved for backward compatibility.*

<a id="whats-new-in-build-20261203141"></a>

## What's New in Build 20261203.141

- **Combine Match Type & Source Filters:** Narrow results to specific evidence types — for example, company-name suggestions from a single table. Hidden evidence still counts toward ambiguity warnings, and batch status/exports stay consistent.
- **Find Inconsistent Person & Short Company Names:** `Schmidt, Anna` matches `Anna Schmidt` in both single and batch lookup, and 3-letter names detect adjacent character swaps (such as `SKA` ↔ `SAK`). Exact email and ID matches always rank first.
- **Compressed & UTF-16 CSV/TSV Support:** Direct lead search reads `.csv`, `.tsv`, and `.tab` straight from **gzip (`.gz`)** and **Zstandard (`.zst`)** archives plus **UTF-16 with BOM (LE/BE)**. Uncompressed UTF-16 files also open in the grid and SQL import while preserving byte order on save and keeping leading zeros on IDs like `0007`.

---

<a id="features-at-a-glance"></a>

## Features at a Glance

| Capability | What You Get |
| --- | --- |
| **Cross-Source Lead Lookup** | Search across multiple local files and tables at once. Exact email and ID evidence comes first; typo-tolerant company/person suggestions show exact source file, sheet/table, column, and match reason. |
| **Verifiable Source-Row Evidence** | Jump directly to the read-only **Original Row**, compare two evidence hits side by side, spot ambiguities before exporting, and reveal any matched source file in Finder. |
| **Paged Large Tables** | Inspect large files and native tables page by page without loading entire workbooks into RAM — no 1,048,576-row spreadsheet ceiling. |
| **20+ Tabular & Database Formats** | Direct lead search over CSV/TSV/TAB (`.gz`/`.zst`/UTF-16), XLSX/XLSM, Parquet, DuckDB, SQLite, and JSONL/NDJSON — plus ODS, Arrow/Feather, Avro, ORC, GeoJSON, Access, dBASE, and more in the editor. |
| **DuckDB SQL & Relationships** | Run DuckDB SQL directly on open or local files, join across formats, inspect composite keys, and build traceable relationship formulas. |
| **Spreadsheet Formulas & Safe Edits** | Edit cells and formulas (English & German function names) in the grid with undo, data cleaning, duplicate review, charts, pivot tables, statistics, and separate file exports. |
| **Schema & Data Diffs** | Compare tables, schemas, folders, and snapshots with row-hash diffs and save comparison reports as their own tabs. |
| **CLI & MCP Server** | Automate queries, conversions, and inspections from the terminal or connect AI coding agents directly over the local MCP server. |

<p align="center">
  <img src="docs/assets/dbmaster-workflows.png" alt="Three DBMaster pillars: 20+ formats without import overhead, verifiable cross-source lead lookup with source-row evidence, and DuckDB SQL, Excel formulas, diffs, and MCP." width="960">
</p>

[**Read the full capability catalog (`FEATURES.md`) →**](FEATURES.md)

---

<a id="dbmaster-vs-excel"></a>

## DBMaster vs Excel

| When you want to … | DBMaster | Excel |
| --- | --- | --- |
| **Inspect a very large source file directly** | Open supported files page by page in the grid or query them in place with DuckDB SQL. | Worksheets cap at **1,048,576 rows**; larger datasets require Power Query or the Data Model. |
| **Search multiple lead sources with typos** | Single lookup flow across files and tables with exact email/ID evidence, name suggestions, and verifiable original rows. | Power Query fuzzy merge joins tables rather than letting you audit individual hits at the source row. |
| **Run SQL directly on existing files** | Built-in DuckDB SQL works directly on supported local files without importing them first. | Power Query offers repeatable import/transform pipelines rather than ad-hoc SQL over files. |
| **Maintain a complex formatted workbook** | Supports selected spreadsheet formulas and careful, bounded edits to existing `.xlsx` files. | Better fit for complex workbooks, VBA macros, Office integration, and real-time co-authoring. |

*References: [Excel specifications and limits](https://support.microsoft.com/en-us/excel/excel-specifications-and-limits) · [Power Query & Data Model](https://support.microsoft.com/en-us/excel/about-power-query-in-excel) · [Fuzzy merge in Power Query](https://learn.microsoft.com/en-us/power-query/merge-queries-fuzzy-match). This is a workflow comparison, not a speed benchmark against Excel.*

---

<a id="quick-start--downloads"></a>

## Quick Start & Downloads

### 1. Download for macOS (Apple Silicon)

Get `DBMaster-0.22.2-build.20261203.141-macos-arm64.zip` and `SHA256SUMS.txt` from [**Release 0.22.2 · Build 20261203.141**](https://github.com/Supersynergy/DBviewy/releases/tag/dbmaster-v0.22.2-build.20261203.141), verify the checksum, unzip, and move `DBMaster.app` to `Applications`:

```sh
shasum -a 256 -c SHA256SUMS.txt
```

> **Signing & platform notice:** Tested on macOS 15 (Apple Silicon). The app bundle is ad-hoc signed and not Apple-notarized, so [Gatekeeper may prompt on first launch](https://support.apple.com/en-us/102445). Verified Windows and Linux binaries are not included in this release; build from source below.

### 2. Try it in 60 seconds (no personal data needed)

1. **Formula & grid test:** Open the [six-order CSV](samples/features/dbviewy-orders.csv). Double-click cell `E1` and run `=SUMIFS(D1:D6,B1:B6,"West",C1:C6,"Paid")` → **148.50** (see [formulas & German function names](https://github.com/Supersynergy/DBviewy/blob/dbmaster-v0.22.2-build.20261203.141/docs/usage/formulas.md)).
2. **Cross-source lead test:** Download the synthetic demo files [Kontakte CSV](https://raw.githubusercontent.com/Supersynergy/DBviewy/dbmaster-v0.22.2-build.20261203.141/samples/features/lead-demo-kontakte.csv) and [Import CSV](https://raw.githubusercontent.com/Supersynergy/DBviewy/dbmaster-v0.22.2-build.20261203.141/samples/features/lead-demo-import.csv). Open **Lead Search → Sources & Scope → Add Files** and add both:
   - Search `kontakt@example.invalid` → **2 exact evidence matches**, one per file.
   - Search `Musterfrima Nord` → typo suggestion **Musterfirma Nord**, then click **Original Row** to inspect the source read-only.

<p align="center">
  <img src="assets/dbviewy-quickstart.svg" alt="Illustrated six-order sample showing the two paid orders in West totaling 148.50 and order DV-104 lookup of 59.00." width="960">
</p>

<a id="build-from-source"></a>

### 3. Build from source

Clone the release tag so the source matches the published build. Requires **Rust**, **Git LFS**, and the [Octa system prerequisites](https://thorstenfoltz.github.io/octa/getting-started/installation/):

```sh
git clone --branch dbmaster-v0.22.2-build.20261203.141 https://github.com/Supersynergy/DBviewy.git DBMaster
cd DBMaster
git lfs pull
cargo run --release --locked --bin octa
```

*The internal binary name `octa` is kept for compatibility.*

<details>
<summary><strong>Set DBMaster as your default app on macOS</strong></summary>

1. Move `DBMaster.app` to `/Applications`.
2. Right-click any `.csv`, `.xlsx`, `.parquet`, or `.sqlite` file in Finder → **Open With → DBMaster**.
3. For a permanent association: **Get Info (`⌘I`) → Open with → DBMaster → Change All…** and repeat for each file type you want. DBMaster never hijacks file associations automatically.

</details>

---

<a id="local-data-privacy--limits"></a>

## Local Data, Privacy & Limits

| Area | Details |
| --- | --- |
| **Offline-First Search** | Local file browsing, DuckDB SQL, and cross-source lead search require no cloud account and no AI service. |
| **Optional Connectors** | Optional AI, cloud storage, or remote database connections can transmit data to the endpoint you configure — verify your target and approval before enabling them. |
| **Excel Write-Back Limits** | Careful `.xlsx` saving is bounded to supported cell edits and does not recalculate full workbooks. Deleting visible cells is not sufficient to scrub sensitive metadata from an `.xlsx` file. |
| **Security & Attribution** | See [SECURITY.md](SECURITY.md), [CONTRIBUTING.md](CONTRIBUTING.md), [LICENSE](LICENSE), [NOTICE](NOTICE), and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md). |

---

<p align="center">
  <strong>Made by <a href="https://github.com/Supersynergy">SuperSynergy</a></strong> ·
  <a href="https://github.com/Supersynergy">GitHub Profile</a> ·
  <a href="https://github.com/Supersynergy/DBviewy/releases/tag/dbmaster-v0.22.2-build.20261203.141">Build 20261203.141</a> ·
  <a href="https://github.com/Supersynergy/DBviewy/issues">Report an Issue</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="LICENSE">MIT License</a>
</p>
