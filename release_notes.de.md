## Neu in diesem Build

DBMaster 0.23.1 behebt vor allem Fehler, bei denen Speichern, Umwandeln oder ein Typwechsel Werte verändert hat, ohne es zu melden.

**Wandle diese Dateien noch einmal aus dem Original um.** Bis 0.23.0 ging dabei ein Teil der Werte verloren:

- Parquet und Arrow mit Zeiten feiner als eine Millisekunde: Nur drei Nachkommastellen blieben erhalten.
- ORC mit Dezimalzahlen zwischen -1 und 0: Das Minuszeichen fehlte.
- dBASE-Felder vom Typ `F` und Attribute von Shapefiles: `1234567.891` wurde als `1234567.875` gelesen.
- Binärzellen in JSON, JSON Lines, YAML und TOML: In der Datei steht `<3 bytes>` statt der Bytes.
- Nur bis 0.22.2: Parquet und Arrow mit Datumswerten, die mit `T` oder Zeitzone geschrieben waren, etwa `2026-01-15T14:30:00Z`.

**Verbindungen ohne TLS brauchen `http://` vor dem Servernamen.** Elasticsearch, OpenSearch und ClickHouse nutzen sonst HTTPS. Über unverschlüsseltes HTTP schickt DBMaster ein Passwort nur dann an einen anderen Rechner, wenn du das in der Verbindung erlaubst.

### Speichern

- Passt ein Wert nicht zum Typ seiner Spalte, zeigt DBMaster die betroffenen Spalten und fragt, bevor es Zellen leer lässt.
- Schlägt das Speichern fehl, bleibt die alte Datei erhalten. Die neue ersetzt sie erst, wenn sie vollständig ist.
- CSV-Zeilen mit mehr Werten als die Kopfzeile behalten sie in angefügten Spalten.
- Textspalten einer CSV bleiben, wie sie in der Datei stehen, etwa `TRUE`, `1.50` oder `1e3`.
- **Typ ändern** lehnt eine Spalte mit führenden Nullen ab. Bisher wurde aus `01067` die Zahl 1067.
- Benennst du eine Spalte einer Excel-Tabelle um, passen sich auch die Formeln an, die sie verwenden.
- DBMaster wartet beim Schließen auf einen laufenden Upload.

### Neu dazu

- **Ansicht > Graph** zeigt JSON und YAML als verbundene Kästen und speichert das Bild als PDF, PNG oder SVG.
- HDF5-Dateien zeigen alle Datensätze statt nur des ersten.
- **Mit Jev klassifizieren** kann einen eigenen Server verwenden.
- Beim Verknüpfen von Tabellen zählt bei Zeitzonen der Zeitpunkt, nicht die angezeigte Uhrzeit. Unter **Einstellungen > SQL** kannst du das ändern.

## Neu in 0.23.0

Neben DBMaster stehen jetzt Dateiname und Excel-Blatt. Bei unterstrichenen Links zeigt die Maus das Ziel. Mit Cmd+Klick oder Rechtsklick > Öffnen folgst du dem Link oder springst zum geöffneten Zielblatt derselben Datei.

Unter Markieren > Hintergrund + Text findest du 42 Paletten, 24 Farbformate und eigene Farbpaare.

DBMaster 0.23.0 bietet weitere Datenbankverbindungen und liest Tabellen aus Word-Dokumenten. Beim Bearbeiten einer Excel-Datei kann DBMaster einzelne Zellen speichern, ohne die anderen Blätter neu zu schreiben.

Projekt und App heißen jetzt DBMaster. Im Terminal heißen die Programme `dbmaster`, `dbmaster-csv` und `dbmaster-xlsx`. Deine Einstellungen bleiben erhalten.

Der Zoom ändert nur die Tabelle. Menüs und Tabs behalten ihre Größe.

„Fragen“ in der Suchleiste antwortet wieder: Frage eintippen, Enter drücken. Der Hinweis nennt, ob Beispielwerte mitgesendet werden.

Excel-Datumszellen außerhalb des Kalenders, etwa eine negative Zeitdifferenz, behalten ihre Zahl und werden nicht mehr zu einem erfundenen Datum.

Per Rechtsklick auf eine Zelle siehst du ihr Bild an oder importierst eines in eine geöffnete SQLite-Datenbank.

## Bereits verfügbar

Excel-Dateien (`.xlsx`, `.xlsm`) zeigen ihre Zellfarben jetzt auch in DBMaster. Jede Füllfarbe erscheint als Markierung in der nächstliegenden der zwölf DBMaster-Farben. Weiße und fast weiße Streifen zur Zeilentrennung bleiben ohne Markierung. Kopfzeilen werden nicht eingefärbt. Ältere `.xls`- und `.ods`-Dateien werden weiterhin ohne Farben geöffnet.

Die Lead-Suche findet jetzt eine einzelne E-Mail-Adresse auch in Zellen mit mehreren Adressen. Die Adressen müssen vollständig sein und durch Kommas oder Semikolons getrennt sein. Eine wiederholte Adresse zählt nur einmal. Einzel- und Stapelsuche zeigen die Quelle zum Prüfen der Originalzelle. Das Limit liegt bei 2.048 UTF-8-Bytes pro Zelle. Für Adresslisten gibt es keine direkte Kontaktaktion.

Der neue Filter für die Trefferart lässt sich mit der Quellenwahl kombinieren. So kannst du etwa nur Firmennamen aus einer Tabelle ansehen, ohne neu zu suchen. Ausgeblendete Belege zählen bei Mehrdeutigkeiten weiterhin mit. Die Einzel-Prüftabelle übernimmt nur die sichtbaren Belege. Im Stapel bleiben Status und Export unverändert.

UTF-16-Dateien mit BOM lassen sich jetzt direkt im Tabelleneditor und über den normalen SQL-Dateiimport öffnen. IDs wie `0007` behalten ihre führenden Nullen. Beim Speichern in eine bestehende UTF-16-Datei bleibt die Byte-Reihenfolge erhalten. Neue CSV- und TSV-Dateien werden als UTF-8 gespeichert. Kann DBMaster eine weitere Seite nicht lesen, zeigt es den Fehler an und kennzeichnet die Tabelle weiter als unvollständig.

Die Lead-Suche liest jetzt CSV-, TSV- und TAB-Dateien in UTF-16 mit Byteordnungsmarkierung. Beide Varianten, LE und BE, funktionieren auch mit gzip oder Zstandard. Beim Öffnen der Originalzeile bleiben Umlaute und Zeilenumbrüche erhalten. Fehlerhafte UTF-16-Dateien liefern keine bestätigten Treffer.

Die Lead-Suche liest jetzt CSV-, TSV- und TAB-Dateien mit gzip oder Zstandard, ohne sie auf die Festplatte zu entpacken. Wähle **Dateien hinzufügen**, um sie mit anderen Quellen zu durchsuchen. Beim Öffnen einer Originalzeile liest DBMaster den Datenstrom erneut bis zur Fundstelle. Die Größenbegrenzung unter **Einstellungen → Leistung** gilt weiterhin.

Kurze Lead-Namen dürfen zwei vertauschte Nachbarbuchstaben haben. *SKA* findet etwa *SAK*, aber nicht *SKY* oder *SK*. Die Regel gilt für dreibuchstabige Namen in der Einzel- und Stapelsuche sowie in Namensfiltern. Exakte E-Mails und IDs stehen weiterhin zuerst.

Die Personensuche findet *Schmidt, Anna* auch als *Anna Schmidt*. Tippfehler sind erlaubt. Das funktioniert in der Einzel- und Stapelsuche, ohne die Schreibweise in der Quelle zu ändern. Exakte E-Mails und IDs stehen weiterhin zuerst. Bei Namensvorschlägen siehst du, warum sie passen und aus welcher Tabelle sie kommen.

Öffne die **Lead-Suche** auf der Startseite. Wähle nach der Suche eine
lokale Datei unter **Trefferquelle** und dann **Im Dateimanager anzeigen**.
DBMaster zeigt den Speicherort, ohne einen neuen Tab zu öffnen.
Das funktioniert auch für Stapelergebnisse.
