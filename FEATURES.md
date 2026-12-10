# DBMaster · Funktionskatalog

Stand: **0.22.2, Build 20261203.141**. Diese Übersicht gruppiert den Produktumfang nach Aufgabe. Sie verspricht nicht, dass jede Funktion für alle Formate und Plattformen unterstützt wird.

[Start](README.md) · [Download](https://github.com/Supersynergy/DBMaster/releases/tag/dbmaster-v0.22.2-build.20261203.141)

## Leads finden und prüfen

| Bereich | Funktionen |
| --- | --- |
| **Einstieg** | Lead-Suche von der Startseite oder über die Befehlssuche; Einzel- und Stapelsuche; Vorschau vor Abschluss eines Stapels. |
| **Exakte Treffer** | E-Mail und ID exakt prüfen. Dafür gibt es auch einen separaten Domainmodus. Exakte Belege vor Namensvorschlägen; führende Nullen sowie Unterschiede zwischen ID-Räumen bleiben relevant. Domains sind kein Identitätsbeleg; Subdomains zählen nicht zum exakten Filter. |
| **Namensvorschläge** | Tippfehlertoleranz für Firmen und Personen, umgestellte Personennamen wie `Schmidt, Anna`, vertauschte Nachbarbuchstaben in dreibuchstabigen Namen, geprüfte Firmenaliasnamen und getrennte Gruppen für gleiche Schreibweisen. Von Namensvorschlägen im Stapel in eine Einzelsuche wechseln. |
| **Suchumfang** | Quellen oder Tabellen bis auf Feldebene auswählen oder mehrere geprüfte Bereiche kombinieren. Feldkatalog auch für unterstützte ungeöffnete Dateien. Die Ergebnissuche nach Typ eingrenzen; Firma und Ort als weitere Bedingung verwenden. |
| **Regeln** | UND/ODER- und Detailbedingungen auf derselben Quellzeile. Stapelergebnisse nach Status filtern; sichtbare Treffer nach Quelle und Tabelle sowie nach Trefferart eingrenzen. Konflikte bleiben erkennbar; Trefferstatus und Gesamtexport im Stapel ändern sich nicht. |
| **Belege** | Zum Treffer stehen Quelle und Treffergrund. In der Quelle werden Tabelle oder Blatt sowie Spalte genannt. Bei geeigneten Quellen verifizierte Originalzeile öffnen oder zum Quelltab springen. Zwei Belege vergleichen. Die Abdeckung zeigt auch unvollständig geprüfte Quellen. |
| **Prüfen und exportieren** | Datensparsamen Prüfbericht als separaten Tab ansehen. Export und alternative Schreibweisen vorab prüfen. Belegte Entscheidungen bleiben rückgängig machbar. Kontaktaktionen fragen nach Bestätigung und öffnen die System-App; sie versenden nichts selbst. |
| **Quelldatei finden** | Nach einer Suche eine lokale Trefferquelle direkt im Dateimanager anzeigen. Gleichnamige Dateien sind anhand des Pfades unterscheidbar. |

[Handbuch: Suche und Quellbelege](https://github.com/Supersynergy/DBMaster/blob/dbmaster-v0.22.2-build.20261203.141/docs/usage/table-view.md#search-unopened-files-for-leads)

## Dateien und Tabellen öffnen

| Bereich | Funktionen |
| --- | --- |
| **Dateidialog** | Dateien und Arbeitsordner öffnen; Verlauf für zuletzt verwendete Dateien; Tippfehlersuche im Verlauf und in der Tabellenauswahl; Dateispeicherort im nativen Dateimanager. |
| **Direkte Lead-Quellen** | CSV/TSV/TAB, DuckDB, SQLite, Excel im OOXML-Format (XLSX/XLSM), Parquet, JSONL/NDJSON. CSV/TSV/TAB auch mit gzip oder Zstandard und UTF-16 mit BOM (LE/BE). Dateien als Suchquellen hinzufügen, ohne sie als Tabellen-Tabs zu laden. |
| **Tabellen und Spaltenformate** | Excel, ODS, CSV/TSV/TAB, Parquet/PQ/PARQ, Arrow IPC/Feather, Vortex, ORC, Avro, JSON/JSONL und weitere Reader. Bei CSV werden unterstützte `sep=`-Deklarationen berücksichtigt. Unkomprimierte UTF-16-Dateien mit BOM lassen sich im Editor und über den normalen SQL-Dateiimport öffnen. Beim Speichern in eine bestehende UTF-16-Datei bleibt die Byte-Reihenfolge erhalten. |
| **Datenbankdateien und Spezialformate** | DuckDB, SQLite, Access, dBASE, statistische Formate, Geodaten, Logs, Mail- und Archivformate entsprechend der jeweiligen Reader-Unterstützung. |
| **Dateigröße** | Unterstützte Dateien und native Tabellen seitenweise ansehen; gezielt filtern und exportieren. Beide Betriebsarten unterscheiden sich vom vollständigen Laden aller Tabellen in den Speicher. |
| **Verbindungen** | Datenbankverbindungen sowie Zugriff auf Cloud-Speicher und APIs aus dem Octa-Unterbau. Manche Connectoren brauchen Zugangsdaten und eine Netzverbindung. |

[Format- und Verbindungsreferenz](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide)

## Bearbeiten, bereinigen, auswerten

- Raster und Ansicht: Tabs, Auswahl, Tastaturnavigation, Zellen- und Formelleiste, Suche mit Filter oder Hervorhebung, Sortierung, sichtbare und ausgeblendete Spalten, benannte Ansichten und Farbmarkierungen.
- Bearbeiten: Zellwerte und Formeln, Datentypen, Kopfzeilen, Rückgängig-Verlauf und separate Exportdateien. In bestehenden XLSX-Dateien werden nur unterstützte Zelländerungen schonend gespeichert.
- Bereinigen: Spaltennamen bereinigen, Fehlwerte bearbeiten, Duplikate und ähnliche Datensätze untersuchen, Werte validieren und ausgewählte Spalten anonymisieren.
- Auswerten: Diagramme, Pivot und Zusammenfassungen; Korrelationen, Ausreißer, Vergleiche von Verteilungen und Qualitätsberichte.
- Vergleichen: Tabellen, Schemas, Ordner und Datenstände vergleichen. Unterschiede als eigene Ansicht oder Bericht speichern.
- Ausgeben: Daten oder ausgewählte Zeilen exportieren; unterstützte große Quellen exportieren, ohne alles als Zellraster zu laden. PDF-Bericht und Stapelkonvertierung sind eigene Arbeitsabläufe.
- Bilder: Portable SQLite-Übersicht für Vorschaubilder und Ansicht unterstützter Binärzellen.

## Beziehungen, Formeln und SQL

- SQL: DuckDB-Abfragen auf unterstützten Dateien und offenen Tabellen; bei Bedarf filtern, gruppieren, verbinden und Ergebnisse als neue Tabelle verwenden.
- Beziehungsansicht: Zusammengesetzte Schlüssel darstellen. Geprüfte Pfade zeigen die Kardinalität. Nicht zugeordnete Zeilen und Integritätsänderungen untersuchen.
- Beziehungen im Zeitkontext: Zeitlich gültige Zuordnungen anhand ihrer Belege nachvollziehen. Konkurrierende Pfade vergleichen, statt sie still gleichzusetzen.
- Formeln: Tabellenformeln, berechnete Spalten, gefilterte Beziehungsformeln, typisierte Dezimal-, Datums- und Zeitgrenzen; Kennzahlen und eindeutige Werte über vollständige DuckDB-Tabellen.
- Formeln nachvollziehen: Herkunft und Abhängigkeiten prüfen. Eingaben kontrollieren und Formelgruppen versionieren und wiederherstellen.
- Modelle und Rezepte: Portable Lead- und Beziehungsmodelle zunächst in einer Vorschau prüfen. Wiederholte Arbeitsschritte mit Rezepten abbilden.

[Formeln](https://github.com/Supersynergy/DBMaster/blob/dbmaster-v0.22.2-build.20261203.141/docs/usage/formulas.md) · [Beziehungsansicht](https://github.com/Supersynergy/DBMaster/blob/dbmaster-v0.22.2-build.20261203.141/docs/usage/relationship-map.md) · [SQL](https://github.com/Supersynergy/DBMaster/blob/dbmaster-v0.22.2-build.20261203.141/docs/usage/sql.md)

## Automatisieren und Datenschutz

- CLI und MCP: Das Programm kann SQL und weitere Tabellenoperationen außerhalb des Rasters ausführen. MCP ist ein separater Schnittstellenmodus für konfigurierte Clients.
- Optionale Assistenz: KI- und Sprachfunktionen sind keine Voraussetzung für die lokale Lead-Suche. Für angeschlossene Dienste gelten deren Konfiguration, Datenwege und Freigaben.
- Keine stillschweigende Identitätsprüfung: Eine gemeinsame Domain oder ähnliche Namen reichen nicht aus, um Datensätze zu verschmelzen. Gleiche IDs können in getrennten ID-Räumen etwas anderes bezeichnen.
- Keine sichere Schwärzung durch Zelllöschen: In XLSX können beispielsweise gemeinsame Zeichenketten oder Formelcaches bestehen bleiben. Für eine weiterzugebende bereinigte Tabelle separat exportieren und das Ergebnis prüfen.

## Integration in macOS

- **Öffnen mit** im Finder, etwa für CSV, TSV, Excel, SQLite, DuckDB und Parquet. Die Zuordnung als Standard erfolgt pro Dateityp über **Informationen → Öffnen mit → Alle ändern …**.
- **Im Dateimanager anzeigen** öffnet den Speicherort einer lokalen Trefferquelle. Das erzeugt keinen neuen Tab und verändert keine Daten.

## Detailhandbuch

Der Quellstand dieses Releases enthält die Anleitungen zum [Öffnen](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide/open)
und [Anzeigen](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide/view).
Für [Bearbeiten](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide/edit),
[Bereinigen](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide/clean),
[Kombinieren](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide/combine)
und [Vergleichen](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide/compare) gibt es getrennte Kapitel.
Weiter: [Auswertung](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide/analyse) ·
[Speichern](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide/save) ·
[Verbindungen](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide/connect) ·
[Automatisierung](https://github.com/Supersynergy/DBMaster/tree/dbmaster-v0.22.2-build.20261203.141/docs/guide/automate).
