<p align="center">
  <img src="assets/dbviewy.svg" alt="DBMaster" width="118" height="118">
</p>

<h1 align="center">DBMaster</h1>

<p align="center"><strong>Tabellen durchsuchen. Quellen verbinden. Treffer bis zur Originalzeile prüfen.</strong></p>

<p align="center">
  <a href="https://github.com/Supersynergy/DBviewy/releases/tag/dbmaster-v0.22.2-build.20261203.141"><strong>Download für Apple Silicon</strong></a> ·
  <a href="#in-einer-minute-starten">Schnellstart</a> ·
  <a href="FEATURES.md">Funktionskatalog</a> ·
  <a href="#dbmaster-oder-excel">Excel-Vergleich</a> ·
  <a href="LICENSE">MIT-Lizenz</a>
</p>

DBMaster ist eine native Desktop-App für Leute, die nicht erst eine Arbeitsmappe bauen wollen, um Daten zu verstehen. Öffne eine Datei, frage mehrere Tabellen mit SQL ab oder suche nach einem Lead über verschiedene Quellen hinweg. Ein Treffer zeigt **woher er kommt** und **warum er passt**.

> **English:** A local desktop data workbench for tabular files and databases. Built for cross-source lead lookup, source-row evidence, DuckDB SQL and spreadsheet-style editing. This release offers an Apple Silicon app and a source snapshot.

## Wofür du DBMaster einsetzen kannst

| Aufgabe | So hilft DBMaster |
| --- | --- |
| **Leads in mehreren Dateien und Tabellen finden** | E-Mails und IDs exakt prüfen. Ähnliche Firmen- und Personennamen separat anzeigen, mit Quelle, Spalte und Treffergrund. |
| **Treffer nachvollziehen statt blind zusammenführen** | Zur geprüften Originalzeile springen, zwei Belege vergleichen, Mehrdeutigkeiten erkennen und die Datei im Dateimanager anzeigen. |
| **Große Tabellen ohne Komplettimport ansehen** | Geeignete Quellen seitenweise öffnen. Die Lead-Suche kann unterstützte lokale Dateien direkt durchsuchen, ohne sie als Tabs zu laden. |
| **Tabellen verbinden und Regeln prüfen** | Mit DuckDB SQL, Joins, Beziehungsansicht, zusammengesetzten Schlüsseln und nachvollziehbaren Beziehungsformeln arbeiten. |
| **Tabellen weiterbearbeiten** | Zellwerte und Formeln im Raster bearbeiten; Daten bereinigen, vergleichen, visualisieren und als separate Datei exportieren. |

## Neu in Build 20261203.141

- **Trefferart und Quelle kombinieren:** Zeige etwa nur Firmennamen aus einer bestimmten Tabelle. Ausgeblendete Belege zählen weiterhin bei Mehrdeutigkeiten; im Stapel bleiben Status und Export unverändert.
- **Uneinheitliche Namen finden:** `Schmidt, Anna` ist auch als `Anna Schmidt` suchbar. Bei dreibuchstabigen Namen kann die Suche zwei vertauschte Nachbarbuchstaben erkennen, etwa `SKA` statt `SAK`.
- **Mehr CSV-Exporte direkt nutzen:** CSV, TSV und TAB lassen sich in der Lead-Suche auch mit gzip oder Zstandard lesen. UTF-16 mit BOM (LE und BE) wird unterstützt. Im Tabelleneditor und gewöhnlichen SQL-Import lassen sich unkomprimierte UTF-16-Dateien öffnen; IDs wie `0007` bleiben im Raster erhalten.

## In einer Minute starten

1. Download: [DBMaster für macOS (Apple Silicon)](https://github.com/Supersynergy/DBviewy/releases/tag/dbmaster-v0.22.2-build.20261203.141) laden, ZIP entpacken und `DBMaster.app` öffnen. Dieser Build wurde auf macOS 15 (arm64) geprüft. Das Paket ist ad-hoc signiert, nicht notarisiert. [Gatekeeper kann die heruntergeladene App beim ersten Start blockieren](https://support.apple.com/de-de/102445). Für diesen Release gibt es keine geprüften Windows- oder Linux-Downloads.
2. Datei öffnen: Probiere das [Bestellbeispiel mit sechs Zeilen](samples/features/dbviewy-orders.csv). Für Datenbanken oder Arbeitsmappen kannst du zuerst eine einzelne Tabelle bzw. ein Blatt auswählen.
3. Lead-Suche öffnen: Auf der Startseite **Lead-Suche** wählen und unter **Quellen und Suchbereich → Dateien hinzufügen** die gewünschten Quellen angeben. E-Mail, ID, Firma oder Person eingeben und suchen. Für eine Liste von Eingaben auf **Lead-Stapelsuche** wechseln.
4. Beleg prüfen: **Originalzeile** öffnet einen unterstützten Treffer schreibgeschützt. Unter **Trefferquelle** lässt sich auf eine Datei oder Tabelle eingrenzen und ihr Speicherort anzeigen.

**Lead-Demo ohne eigene Daten:** Lade die fiktiven Dateien [Kontakte](https://raw.githubusercontent.com/Supersynergy/DBviewy/dbmaster-v0.22.2-build.20261203.141/samples/features/lead-demo-kontakte.csv) und [Import](https://raw.githubusercontent.com/Supersynergy/DBviewy/dbmaster-v0.22.2-build.20261203.141/samples/features/lead-demo-import.csv). Füge beide als Quellen hinzu. Die Suche nach `kontakt@example.invalid` zeigt zwei exakte Belege, je einen pro Datei. Mit `Musterfrima Nord` probierst du die Tippfehlersuche: Suche nach dem Vorschlag **Musterfirma Nord** und öffne dann **Originalzeile**.

<p align="center">
  <img src="assets/dbviewy-quickstart.svg" alt="Illustration des Bestellbeispiels mit sechs Zeilen und den berechneten Ergebnissen" width="960">
</p>

**Formelbeispiel:** Im Bestellbeispiel liefert `=SUMIFS(D1:D6,B1:B6,"West",C1:C6,"Paid")` den Wert **148,50**. Die dargestellte Syntax verwendet englische Funktionsnamen. Weitere Beispiele: [Formeln und deutsche Funktionsnamen](https://github.com/Supersynergy/DBviewy/blob/dbmaster-v0.22.2-build.20261203.141/docs/usage/formulas.md).

## DBMaster oder Excel?

| Wenn du … | DBMaster | Excel |
| --- | --- | --- |
| **eine sehr große Quelldatei direkt untersuchen** willst | Geeignete Dateien seitenweise im Raster öffnen oder direkt mit DuckDB abfragen. | Ein Arbeitsblatt fasst maximal **1.048.576 Zeilen**. Power Query und das Datenmodell sind getrennte Wege für größere Datenbestände. |
| **mehrere Lead-Quellen mit Tippfehlern durchsuchen** willst | Ein Suchablauf für mehrere Dateien und Tabellen, mit exakter E-Mail-/ID-Evidenz, Namensvorschlägen und verifizierbaren Originalzeilen. | Power Query kann Textspalten unscharf zusammenführen. Der Unterschied liegt im Ablauf: Tabellen zusammenführen statt einzelne Suchtreffer an der Quelle prüfen. |
| **SQL auf vorhandenen Dateien anwenden** willst | DuckDB SQL ist direkt verfügbar; bei unterstützten Quellen kann die Datei am Speicherort bleiben. | Power Query bietet wiederholbare Import- und Transformationsschritte. |
| **eine Arbeitsmappe als fertiges Produkt** pflegen willst | Unterstützt ausgewählte Tabellenformeln und begrenzte, schonende Änderungen an bestehenden `.xlsx`-Dateien. | Die bessere Wahl für komplexe Arbeitsmappen, VBA, Office-Integration und gemeinsame Bearbeitung. |

Quellen: [Excel-Grenzwerte](https://support.microsoft.com/en-us/excel/excel-specifications-and-limits) · [Power Query und Laden ins Datenmodell](https://support.microsoft.com/en-us/excel/about-power-query-in-excel) · [Unscharfes Zusammenführen in Power Query](https://learn.microsoft.com/en-us/power-query/merge-queries-fuzzy-match). Das ist ein Vergleich der Arbeitsabläufe, kein Geschwindigkeitsvergleich mit Excel.

## Datei- und Funktionsumfang

- Direkte Lead-Suche: CSV, TSV/TAB, DuckDB, SQLite, XLSX/XLSM, Parquet, JSONL/NDJSON. Das ist eine Teilmenge der Formate, die der Dateibrowser öffnen kann.
- Weitere Formate im Editor: ältere Excel-Dateien, ODS, Arrow/Feather, Avro, ORC, GeoJSON und andere. Lesen, Bearbeiten, Export und Originalbelege haben je Format unterschiedliche Grenzen.
- Auswertung und Automatisierung: Tabellenfilter, Diagramme, Pivot, Statistik, Schema- und Datenvergleich, DuckDB SQL, CLI und MCP. Der [Funktionskatalog](FEATURES.md) führt die Arbeitsabläufe mit Einstieg und Grenzen auf.
- Privatsphäre: Lokale Dateisuche braucht keinen KI-Dienst. Optionale KI-, Cloud- oder Datenbankverbindungen können Daten an den konfigurierten Dienst übermitteln. Prüfe Datenquelle und Freigabe vor der Nutzung.
- Excel-Sicherheit: Die schonende `.xlsx`-Speicherung ist auf unterstützte Zelländerungen begrenzt. Sie berechnet keine vollständigen Arbeitsmappen neu. Zum sicheren Entfernen sensibler Inhalte reicht das Löschen sichtbarer Zellen nicht aus.

## Aus dem Quellcode starten

Klone den Release-Tag, damit der Quellcode zum Download passt. Auf dem Standardbranch findest du die Projektübersicht.

Für den Quellbau brauchst du Rust, Git LFS und die [Systemabhängigkeiten des Octa-Unterbaus](https://thorstenfoltz.github.io/octa/getting-started/installation/).

```sh
git clone --branch dbmaster-v0.22.2-build.20261203.141 https://github.com/Supersynergy/DBviewy.git DBMaster
cd DBMaster
git lfs pull
cargo run --release --locked --bin octa
```

Der interne Binärname `octa` bleibt aus Kompatibilitätsgründen erhalten. DBMaster ist ein MIT-lizenzierter Fork von [Octa](https://github.com/thorstenfoltz/octa). Siehe [LICENSE](LICENSE), [NOTICE](NOTICE) und [Drittlizenzen](THIRD_PARTY_LICENSES.md). Die Adresse des bestehenden GitHub-Forks bleibt für alte Links unverändert.

## DBMaster als Standardprogramm auf dem Mac

Verschiebe die App zuerst nach `Programme`. Klicke im Finder auf eine CSV-, Excel- oder andere unterstützte Datei und wähle **Öffnen mit → DBMaster**. Für eine dauerhafte Zuordnung: **Informationen → Öffnen mit → DBMaster → Alle ändern …**. Wiederhole das für jeden gewünschten Dateityp, zum Beispiel `.csv` und `.xlsx`. Die App ändert keine Standardprogramme von selbst.
