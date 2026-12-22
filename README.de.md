# OCR Hot Folder

Überwacht Ordner und speichert jeden Scan als durchsuchbares PDF, als Word-, Text- oder HTML-Datei.
Alles läuft auf dem eigenen Rechner oder Server: keine Cloud, kein Konto, kein weiteres OCR-Programm.

*[English version](README.md)*

![Übersicht mit drei Aufgaben](docs/overview.png)

* **Ablegen genügt.** Ein Scan im überwachten Ordner wird gelesen, gesäubert, gespeichert und weggeräumt.
* **Liest Text selbst.** Neuronale Netze für lateinische Schrift (Deutsch, Englisch, Französisch, Spanisch und mehr) sind eingebaut
  und laufen auf dem Prozessor. Eine Grafikkarte ist nicht nötig. Sprachen mit vielen eigenen Buchstaben, etwa Polnisch, werden
  weniger zuverlässig gelesen.
* **Säubert die Seite.** Richtet sie gerade und entfernt graues Papier, Falzlinien, Lochung, Streifen und Staub. Das Papierformat bleibt erhalten.
* **Vorsichtig mit deinen Dateien.** Gelesen wird eine Datei erst, wenn sie vollständig ist. Ergebnisse erscheinen erst, wenn
  sie fertig sind. Ein kaputter Scan wird beiseitegelegt und geht nicht verloren.
* **Weboberfläche auf Deutsch und Englisch**, auch fürs Handy, mit Passwort. Sie startet in der Sprache des Browsers.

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

1. Im Terminal des Servers die Vorlage laden:

   ```bash
   wget -O /boot/config/plugins/dockerMan/templates-user/my-ocr-hotfolder.xml https://raw.githubusercontent.com/Tscherno/OCR-Hot-Folder/main/unraid/ocr-hotfolder.xml
   ```

2. Im Docker-Tab *Container hinzufügen* und die Vorlage *ocr-hotfolder* wählen. Passwort und Ordner mit den Scans eintragen,
   dann *Anwenden*. Auf einem Server mit weniger als vier Prozessorkernen vorher unter *Extra Parameters* (erweiterte Ansicht)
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
| **Start** | Sobald eine Datei eintrifft oder zu einer festen Uhrzeit an bestimmten Tagen |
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
