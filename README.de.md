# OCR Hot Folder

**In einen Ordner scannen, saubere und durchsuchbare Dokumente aus einem anderen holen.** Gemacht als Schritt zwischen Scanner und
[Paperless-ngx](https://docs.paperless-ngx.com), aber auch ohne Paperless nützlich. Alles läuft auf dem eigenen Rechner oder
Server: keine Cloud, kein Konto, keine Grafikkarte.

*[English version](README.md)*

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/workflow-de-dark.svg">
  <img src="docs/workflow-de.svg" width="100%" alt="Der Weg einer Seite: Der Scanner legt sie in den Eingangsordner, OCR Hot Folder richtet sie gerade, säubert und liest sie, das durchsuchbare PDF landet im Ausgabeordner, und von dort übernimmt es Paperless-ngx.">
</picture>

> [!IMPORTANT]
> **Auf Qualität optimiert, nicht auf Geschwindigkeit.** Eine Seite dauert auf vier Prozessorkernen etwa 10 Sekunden, denn jede
> Zeile wird mindestens zweimal gelesen, eine schwierige fünfmal und öfter, und die Ergebnisse werden verglichen. Ein Dokument scannst du einmal und suchst es
> jahrelang, deshalb steckt die Zeit im Ergebnis. Warten muss darauf niemand: Der Dienst arbeitet im Hintergrund mit niedriger
> Priorität. Wer es eilig hat, nimmt den schnellen Modus mit etwa 2 Sekunden pro Seite.

[Vom Scanner zu Paperless](#vom-scanner-zu-paperless) | [Vergleich mit Paperless allein](#vergleich-mit-paperless-allein) |
[Mit Docker starten](#mit-docker-starten) | [Unraid](#unraid) | [Einstellungen](#einstellungen-des-dienstes)

## Vom Scanner zu Paperless

1. **Scan to Folder.** Der Scanner oder das Multifunktionsgerät speichert in einen Netzwerkordner, das können fast alle. Papier einlegen, Knopf drücken, fertig.
2. **Eingang.** Der Dienst bemerkt die neue Datei und rührt sie erst an, wenn sie vollständig ist. Ein Scan, der noch
   übertragen wird, wird nie halb gelesen.
3. **Verarbeitung.** Hier steckt die Zeit. Die Seite wird aufrecht gedreht und gerade gerichtet. Graues Papier wird weiß, Falzlinien,
   Streifen, Staub und die Lochung werden so weit wie möglich entfernt, das Papierformat bleibt. Tabellenlinien, farbige Flächen, blasse Logos und Fotos auf der Seite bleiben, wie sie gedruckt sind. Ganze Fotos und Titelblätter mit wenig Text bleiben unverändert. Dann wird jede Zeile aus mehreren leicht
   unterschiedlichen Ausschnitten gelesen, die Ergebnisse stimmen ab, und Wortlisten prüfen die Wörter.
4. **Ausgabe.** Das fertige PDF sieht aus wie die Seite, nur sauberer, und trägt den Text unsichtbar dahinter. Es
   erscheint in einem Stück in dem Ordner, den Paperless überwacht (`consume`).
5. **Paperless-ngx** holt es ab, nutzt den Text für Suche und Zuordnung und legt das Dokument ab.

Der Originalscan bleibt in einem Ordner deiner Wahl erhalten. Ein Scan, der sich nicht lesen lässt, kommt in einen eigenen Ordner und geht nicht verloren.

### Mit Paperless-ngx verbinden

Zuerst [den Dienst installieren](#mit-docker-starten). Dann den Ordner des Scanners und den `consume`-Ordner von Paperless in die
`docker-compose.yml` eintragen und `docker compose up -d` noch einmal ausführen. Unter [Unraid](#unraid) sind beide Felder der Vorlage.

```yaml
    volumes:
      - ./data:/data
      - /mnt/scans:/scans                  # der Scanner speichert in /mnt/scans/input
      - /mnt/paperless/consume:/consume    # der consume-Ordner von Paperless-ngx
```

Dann eine Aufgabe anlegen:

| Feld | Eintrag |
|---|---|
| Überwachter Ordner | `/scans/input` |
| Ordner für verarbeitete Scans | `/scans/processed` |
| Ordner für fehlgeschlagene Scans | `/scans/failed` |
| Ausgabe | PDF, gespeichert in `/consume` |

* **Paperless soll den Text behalten.** `PAPERLESS_OCR_MODE` auf dem Standard lassen (`auto`, in Version 2 `skip`). Dann nutzt
  Paperless den Text, der schon im PDF steht; nur Dokumente mit kaum Text (bis 50 Zeichen) liest Version 3 trotzdem neu. Mit `force` oder `redo` würde es die Seite neu lesen und diesen Text ersetzen.
* **Gleicher Benutzer.** Paperless löscht eine Datei nach dem Import aus `consume`. Beide sollten deshalb unter demselben Benutzer laufen:
  hier `HF_UID` und `HF_GID`, dort `USERMAP_UID` und `USERMAP_GID`. Dieser Benutzer muss auch im Ordner der Scans schreiben dürfen, denn fertige
  Scans werden von dort verschoben.
* **Auch Fotos?** Dann in der Aufgabe *Fotografierte Seiten glätten* einschalten. Das ist anfangs aus, weil es länger dauert.

## Vergleich mit Paperless allein

Paperless-ngx ist ein großartiges Archiv und bringt eine eigene Texterkennung mit: OCRmyPDF mit Tesseract. Saubere
Ausdrucke liest sie fast genauso gut und schneller. Der zusätzliche Schritt lohnt sich aus zwei Gründen: Fotos und Faxe werden deutlich
zuverlässiger gelesen, und die meisten Seiten sehen im Archiv deutlich ordentlicher aus.

![Ein fotografierter Vertrag und ein Brief mit durchscheinender Rückseite: im Original, im Archiv von Paperless und nach OCR Hot Folder](docs/before-after.jpg)

*Links: der Scan. Mitte: die Archivfassung von Paperless-ngx. Rechts: das Ergebnis von OCR Hot Folder mit eingeschaltetem
„Fotografierte Seiten glätten“. Die Seiten sind unten abgeschnitten. Oben auf dem Foto ist ein grauer Streifen Schatten geblieben, auf dem Brief
einige Pünktchen der Rückseite. Alle Seiten sind erfunden.*

**Richtig gelesene Wörter** auf 30 erfundenen Seiten in Deutsch und Englisch, fünf je Art:

| Seite | Paperless-ngx allein | Mit OCR Hot Folder | im schnellen Modus |
|---|---|---|---|
| Sauberer Ausdruck | 99,1 % | 100,0 % | 100,0 % |
| Schief, 200 dpi | 99,1 % | 100,0 % | 99,6 % |
| Gefaltet, gelocht, staubig, auf grauem Papier | 98,2 % | 98,9 % | 98,9 % |
| Rückseite scheint durch | 98,9 % | 100,0 % | 96,3 % |
| Fax | 91,0 % | 98,9 % | 98,7 % |
| Handyfoto | 91,3 % | 99,8 % | 100,0 % |
| **Alle** | **96,3 %** | **99,6 %** | **98,9 %** |

Das ist ein kleiner eigener Test mit gezeichneten Seiten, also ein Anhaltspunkt: Probiere es am besten mit eigenen Scans. Verbessert
wurde das Programm an einem ähnlichen Satz derselben Dokumente, seit Version 0.2.3 auch an diesen Seiten. Fünf Seiten je Art sind wenig, vor allem Fotos schwanken stark: Auf einem früheren Satz las
Paperless dort nur 57 % der Wörter richtig, OCR Hot Folder fast alle. Gezählt sind fehlende und falsch gelesene Wörter. Überzählige kommen
dazu: keine beim genauen Lesen, 1 im schnellen Modus, 2 bei Paperless. Beide liefen auf demselben
Server mit vier Kernen: die Erkennung von Paperless-ngx 3.6 (OCRmyPDF) mit Standardeinstellungen für Deutsch und Englisch, OCR Hot Folder mit eingeschaltetem
*Fotografierte Seiten glätten*, das ab Werk aus ist. Die Skripte liegen in [tests](tests), die Befehle dazu im [englischen README](README.md#development).

Das genaue Lesen liegt hier insgesamt vorn, auf Fotos war der schnelle Modus knapp besser. Der Abstand ist klein:
Probiere beide mit eigenen Scans. Voreingestellt ist das genaue Lesen, weil Qualität vorgeht.

**Was noch nicht klappt:** Auf Fotos kann ein Schatten mit harter Kante oder ein fast schwarzer Schatten grau bleiben. Einzelne Staubkörner dicht neben der
Schrift bleiben ebenfalls stehen, damit keine Satzzeichen verloren gehen. Scheint die Rückseite stark durch, können einzelne gespiegelte Wörter im Text landen.

| | Paperless-ngx allein (3.6, Standardeinstellungen) | Mit OCR Hot Folder davor |
|---|---|---|
| **Lesen** | Tesseract, ein Durchgang | Modelle von PaddleOCR (PP-OCRv5), bis zu fünf Lesungen je Zeile stimmen ab, unsichere Zeilen werden noch einmal gelesen, Wortlisten |
| **Aussehen der Seite** | Gerade gerichtet, sonst wie gescannt. Die Säuberung mit `unpaper` hilft nur der Erkennung | Gerade, weißes Papier, deutlich weniger Falze, Streifen und Staub |
| **Fotos und gewölbte Buchseiten** | Bleiben, wie sie sind | Lassen sich glätten und bekommen ihr Papierformat zurück |
| **Leere Rückseiten** | Bleiben im Dokument | Werden weggelassen |
| **Doppelseiten eines Buchs** | Bleiben zusammen | Lassen sich teilen |
| **Zweifelhafte Dokumente** | Werden abgelegt wie alle anderen | Lassen sich zurückhalten, bis du sie angesehen hast |
| **Weitere Formate** | PDF | Auch Word, Text und HTML, zum Beispiel in einen zweiten Ordner |
| **Sekunden pro Seite** | etwa 6 | etwa 10, im schnellen Modus 2 |

Glätten, Teilen, Zurückhalten und weitere Formate schaltest du in der Aufgabe ein, alles andere ist von Anfang an aktiv.

**Wann Paperless allein genügt:** wenn du vor allem saubere Ausdrucke und am Computer erstellte PDFs ablegst, wenn dir das Aussehen
der Scans im Archiv egal ist oder wenn du Sprachen ohne lateinische Schrift brauchst. Tesseract kennt über hundert Sprachen. Polnisch und andere
Sprachen mit vielen eigenen Buchstaben liest OCR Hot Folder weniger zuverlässig.

## Was es kann

![Übersicht mit drei Aufgaben](docs/overview.png)

* **Ablegen genügt.** Ein Scan im überwachten Ordner wird gelesen, gesäubert, gespeichert und weggeräumt. Mehrere Aufgaben können
  verschiedene Ordner überwachen, jede mit eigenen Einstellungen.
* **PDF, Word, Text und HTML**, auch mehrere zugleich. PDFs gibt es auch als Archivdatei (PDF/A), in Graustufen oder mit Kennwort.
* **Erst ausprobieren.** Der Editor zeigt die erste Seite eines Scans vorher und nachher samt erkanntem Text.
* **Vorsichtig mit deinen Dateien.** Gelesen wird eine Datei erst, wenn sie vollständig ist. Ergebnisse erscheinen erst, wenn
  sie fertig sind. Ein kaputter Scan wird beiseitegelegt und geht nicht verloren.
* **Weboberfläche auf Deutsch und Englisch**, auch fürs Handy, mit Passwort. Sie startet in der Sprache des Browsers.

Die Idee stammt vom *Hot Folder* in ABBYY FineReader: ein Ordner, der aus jedem Scan ein fertiges Dokument macht.
OCR Hot Folder bringt das auf den eigenen Server, im Container und mit Weboberfläche. Es ist ein eigenständiges Projekt
und steht in keiner Verbindung zu ABBYY oder dem Projekt Paperless-ngx. ABBYY und FineReader sind Marken ihres Inhabers.

## Mit Docker starten

```bash
mkdir -p ocr-hotfolder/data && cd ocr-hotfolder
curl -O https://raw.githubusercontent.com/Tscherno/OCR-Hot-Folder/main/docker-compose.yml
printf 'HF_PASSWORD=ein-langes-passwort\nHF_UID=%s\nHF_GID=%s\n' "$(id -u)" "$(id -g)" > .env
docker compose up -d
```

Dann `http://<Server>:8080` öffnen, anmelden und eine Aufgabe anlegen. Die schon vorhandene überwacht
`/data/input`, auf deinem Rechner also den Ordner `ocr-hotfolder/data/input`. Eine neue Version installiert
`docker compose pull && docker compose up -d`, Aufgaben und Einstellungen bleiben. Das Image ist für x86-64-Rechner.

Ordner des Servers kommen als Volume in die `docker-compose.yml`, zum Beispiel `- /mnt/scans:/scans`. In der Aufgabe
heißen sie dann `/scans/...`. In die Datei `.env` gehören diese Einträge und alle mit * markierten aus den
[Einstellungen](#einstellungen-des-dienstes) weiter unten:

| `.env` | Bedeutung |
|---|---|
| `HF_UID=1000`, `HF_GID=1000` | Benutzer und Gruppe, denen die Dateien gehören, sonst `root`. Der Ordner `data` muss ihnen ebenfalls gehören: `sudo chown -R 1000:1000 data` |
| `HF_WEB_PORT=9000` | Port der Weboberfläche, sonst 8080 |
| `HF_CPUS=2` | So viele Prozessorkerne darf der Container höchstens nutzen, sonst 4. Nötig auf Rechnern mit weniger als vier; auch erhöhen, wenn du in den Einstellungen mehr Kerne erlaubst |

### Unraid

1. Im Tab *Apps* nach *ocr-hotfolder* suchen und *Installieren* wählen. Steht es dort noch nicht, die
   [Vorlage](https://github.com/Tscherno/unraid-templates) im Terminal des Servers laden:

   ```bash
   wget -O /boot/config/plugins/dockerMan/templates-user/my-ocr-hotfolder.xml https://raw.githubusercontent.com/Tscherno/unraid-templates/main/templates/ocr-hotfolder.xml
   ```

   Danach im Docker-Tab *Container hinzufügen* und die Vorlage *ocr-hotfolder* wählen.

2. Passwort, Ordner mit den Scans und,
   falls du Paperless-ngx nutzt, dessen `consume`-Ordner eintragen (in den Aufgaben heißt er `/consume`), dann *Anwenden*. Der Container läuft als
   Benutzer 99 und Gruppe 100, in Paperless also `USERMAP_UID=99` und `USERMAP_GID=100` setzen. Auf einem Server mit weniger als vier Prozessorkernen vorher unter *Extra Parameters* (erweiterte Ansicht)
   `--cpus=4` verringern.

*WebUI* öffnet die Seite, *Bearbeiten* ändert Port, Passwort und Ordner, und *Update* installiert eine neue Version.

## Ohne Docker starten

Benötigt [Rust](https://rustup.rs) ab Version 1.93.

```bash
git clone https://github.com/Tscherno/OCR-Hot-Folder && cd OCR-Hot-Folder
cargo build --release
target/release/ocr-hotfolder --data ./data
```

Die Seite öffnet sich unter `http://127.0.0.1:8080` und ist nur auf diesem Rechner erreichbar. Fürs Netzwerk
`--bind 0.0.0.0` angeben und `HF_PASSWORD` setzen. Der Ordner `models` muss im aktuellen Ordner, neben dem Programm oder
unter `HF_MODELS_DIR` liegen.

## So arbeitet eine Aufgabe

| Schritt | Was du wählst |
|---|---|
| **Eingang** | Den überwachten Ordner und ob die Scans danach verschoben werden, liegen bleiben oder gelöscht werden |
| **Start** | Sobald eine Datei eintrifft oder zu einer festen Uhrzeit an bestimmten Tagen. War der Dienst da aus, wird der Start einmal nachgeholt |
| **Verarbeitung** | Sprachen, genaues oder schnelles Lesen, wie stark die Seite gesäubert wird |
| **Ausgabe** | PDF, Word, Text und HTML, auch mehrere, jeweils mit Ordner und Dateiname |

*Ausprobieren* im Editor zeigt die erste Seite eines Scans vorher und nachher samt erkanntem Text. Gespeichert wird dabei nichts.

**Wann ist eine Datei vollständig?** Das Betriebssystem meldet Änderungen im Ordner. Zusätzlich sieht der Dienst alle 30 Sekunden nach,
weil Netzwerkfreigaben nicht jede Änderung melden. Gelesen wird eine Datei, wenn sie sich 10 Sekunden lang nicht geändert hat (einstellbar).
Fehlt bei PDF, TIFF, JPEG oder PNG noch das Dateiende, wartet der Dienst bis zu zwei Minuten länger.

**Was, wenn etwas schiefgeht?** Ein Dokument wird dreimal versucht (einstellbar) und kommt dann in den Ordner für fehlgeschlagene
Scans, falls einer eingetragen ist. Sonst bleibt es liegen, bis es sich ändert. Nach einem Absturz mitten in einem Dokument startet
nichts von allein, die Seite fragt erst nach. Mit `HF_AUTO_RESUME=1` geht es ohne Nachfrage weiter; das unterbrochene Dokument
bleibt in beiden Fällen zurückgestellt.

**Dateinamen** entstehen aus Platzhaltern wie `{name}`, `{date}`, `{time}` und `{number}`. Der Editor zeigt alle und ein Beispiel.

**Andere Programme**, die den Ausgabeordner überwachen, sehen nie eine halbe Datei: Ergebnisse werden unter einem versteckten
Namen geschrieben und dann umbenannt.

## Einstellungen des Dienstes

| Variable | Bedeutung |
|---|---|
| `HF_PASSWORD` * | Passwort der Weboberfläche. Pflicht, sobald sie aus dem Netzwerk erreichbar ist |
| `TZ` * | Zeitzone, zum Beispiel `Europe/Berlin`. Ohne sie gelten im Container UTC-Zeiten |
| `HF_PORT`, `HF_BIND`, `HF_DATA_DIR`, `HF_MODELS_DIR` | Port, Adresse, Datenordner, Ordner der Modelle |
| `HF_TRUSTED_PROXIES` * | IP-Adressen vorgeschalteter Reverse-Proxys, durch Komma getrennt |
| `HF_ALLOWED_HOSTS` * | Weitere Rechnernamen, unter denen die Seite geöffnet wird |
| `HF_INSECURE_NO_LOGIN=1` | Keine Anmeldung, für einen Reverse-Proxy mit eigener Anmeldung. `HF_PASSWORD` dann weglassen und den Rechnernamen des Proxys in `HF_ALLOWED_HOSTS` eintragen (mit Docker siehe `docker-compose.yml`) |
| `HF_AUTO_RESUME=1` * | Nach einem Absturz von allein weitermachen |
| `HF_STOP_TIMEOUT` * | Sekunden, die ein laufendes Dokument beim Beenden noch bekommt. Mit Docker weniger als `stop_grace_period` in der `docker-compose.yml` (60 Sekunden) |
| `HF_USER` * | Benutzername für Skripte, sonst `admin` |
| `HF_VERAPDF` | Pfad zu [veraPDF](https://verapdf.org). Archivdateien werden dann vor dem Speichern geprüft |

Ist die Seite aus dem Internet erreichbar, gehört ein Reverse-Proxy mit HTTPS davor.

Im Datenordner liegen Aufgaben, Einstellungen, Verlauf (SQLite), Protokolle und die Ergebnisse der letzten 30 einzelnen
Dateien, höchstens eine Woche lang (`jobs`). Er gehört auf eine lokale Platte, nicht auf eine Netzwerkfreigabe, und darf nur von einem laufenden Dienst
benutzt werden.

**Auslastung.** Der Dienst läuft mit niedriger Priorität. Wenn in den Einstellungen nichts anderes steht, nutzt er höchstens
vier Kerne und verarbeitet ein Dokument nach dem anderen. Bei knappem Arbeitsspeicher wartet er. Beim genauen Lesen braucht eine A4-Seite in der Spitze etwa 2 GB.

**Skripte** nutzen dieselbe Schnittstelle wie die Seite, zum Beispiel
`curl -u admin:passwort --data-binary @scan.pdf "http://server:8080/api/process?name=scan.pdf"`. Nach jedem Lauf kann der Dienst
eine Adresse mit dem Ergebnis als JSON aufrufen (*Einstellungen*, *Benachrichtigung*).

Hinweise zur Entwicklung und zu den Modellen stehen in der [englischen Fassung](README.md#development).

## Lizenz

[MIT](LICENSE). Modelle, Wortlisten und Bibliotheken haben eigene Lizenzen, siehe [models/README.md](models/README.md) und im Image `/usr/share/doc/ocr-hotfolder`.
