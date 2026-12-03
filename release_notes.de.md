## Neu in diesem Build

Der neue Filter für die Trefferart lässt sich mit der Quellenwahl kombinieren. So kannst du etwa nur Firmennamen aus einer Tabelle ansehen, ohne neu zu suchen. Ausgeblendete Belege zählen bei Mehrdeutigkeiten weiterhin mit. Die Einzel-Prüftabelle übernimmt nur die sichtbaren Belege. Im Stapel bleiben Status und Export unverändert.

## Bereits verfügbar

UTF-16-Dateien mit BOM lassen sich jetzt direkt im Tabelleneditor und über den normalen SQL-Dateiimport öffnen. IDs wie `0007` behalten ihre führenden Nullen. Beim Speichern in eine bestehende UTF-16-Datei bleibt die Byte-Reihenfolge erhalten. Neue CSV- und TSV-Dateien werden als UTF-8 gespeichert. Kann DBMaster eine weitere Seite nicht lesen, zeigt es den Fehler an und kennzeichnet die Tabelle weiter als unvollständig.

Die Lead-Suche liest jetzt CSV-, TSV- und TAB-Dateien in UTF-16 mit Byteordnungsmarkierung. Beide Varianten, LE und BE, funktionieren auch mit gzip oder Zstandard. Beim Öffnen der Originalzeile bleiben Umlaute und Zeilenumbrüche erhalten. Fehlerhafte UTF-16-Dateien liefern keine bestätigten Treffer.

Die Lead-Suche liest jetzt CSV-, TSV- und TAB-Dateien mit gzip oder Zstandard, ohne sie auf die Festplatte zu entpacken. Wähle **Dateien hinzufügen**, um sie mit anderen Quellen zu durchsuchen. Beim Öffnen einer Originalzeile liest DBMaster den Datenstrom erneut bis zur Fundstelle. Die Größenbegrenzung unter **Einstellungen → Leistung** gilt weiterhin.

Kurze Lead-Namen dürfen zwei vertauschte Nachbarbuchstaben haben. *SKA* findet etwa *SAK*, aber nicht *SKY* oder *SK*. Die Regel gilt für dreibuchstabige Namen in der Einzel- und Stapelsuche sowie in Namensfiltern. Exakte E-Mails und IDs stehen weiterhin zuerst.

Die Personensuche findet *Schmidt, Anna* auch als *Anna Schmidt*. Tippfehler sind erlaubt. Das funktioniert in der Einzel- und Stapelsuche, ohne die Schreibweise in der Quelle zu ändern. Exakte E-Mails und IDs stehen weiterhin zuerst. Bei Namensvorschlägen siehst du, warum sie passen und aus welcher Tabelle sie kommen.

Öffne die **Lead-Suche** auf der Startseite. Wähle nach der Suche eine
lokale Datei unter **Trefferquelle** und dann **Im Dateimanager anzeigen**.
DBMaster zeigt den Speicherort, ohne einen neuen Tab zu öffnen.
Das funktioniert auch für Stapelergebnisse.
