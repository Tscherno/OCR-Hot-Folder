# OCR Hot Folder

Watches folders for scans and saves every document as a searchable PDF, Word, text or HTML file.
Everything runs on your own computer or server: no cloud, no account, no other OCR program.

*[Deutsche Anleitung](README.de.md)*

![Overview with three tasks](docs/overview.png)

* **Drop and forget.** A scan placed in a watched folder is read, cleaned up, saved and moved away.
* **Finds text by itself.** Neural networks for Latin script (German, English, French, Spanish and more) are built in and run
  on the processor. No graphics card is needed. Languages with many letters of their own, such as Polish, are read less
  reliably.
* **Cleans the page.** Straightens it and removes grey paper, fold lines, punch holes, streaks and dust. The paper size stays the same.
* **Careful with your files.** A file is read only once it is complete, results appear only when they are
  finished, and a broken scan is set aside instead of being lost.
* **English and German** web page, usable on a phone, with a password. It starts in the language of the browser.

## Start with Docker

```bash
mkdir -p ocr-hotfolder/data && cd ocr-hotfolder
curl -O https://raw.githubusercontent.com/Tscherno/OCR-Hot-Folder/main/docker-compose.yml
printf 'HF_PASSWORD=a-long-password\nHF_UID=%s\nHF_GID=%s\n' "$(id -u)" "$(id -g)" > .env
docker compose up -d
```

Open `http://<server>:8080`, log in and create a task. The one that is already there watches
`/data/input`, which is the folder `ocr-hotfolder/data/input` on your computer. A new version is installed with
`docker compose pull && docker compose up -d`; tasks and settings are kept. The image is for x86-64 computers.

Folders of the host are added as volumes in `docker-compose.yml`, for example `- /mnt/scans:/scans`. In a task they are
then called `/scans/...`. The file `.env` takes these entries and, from the [settings](#settings-of-the-service)
below, all that are marked with *:

| `.env` | Meaning |
|---|---|
| `HF_UID=1000`, `HF_GID=1000` | User and group the files belong to, `root` if not set. The folder `data` must belong to them as well: `sudo chown -R 1000:1000 data` |
| `HF_WEB_PORT=9000` | Port of the web page, 8080 if not set |
| `HF_CPUS=2` | Most processor cores the container may use, 4 if not set. Needed on computers with fewer than four; raise it as well if you allow more cores in the settings |

### Unraid

1. Load the template in the terminal of the server:

   ```bash
   wget -O /boot/config/plugins/dockerMan/templates-user/my-ocr-hotfolder.xml https://raw.githubusercontent.com/Tscherno/OCR-Hot-Folder/main/unraid/ocr-hotfolder.xml
   ```

2. In the Docker tab choose *Add Container*, then the template *ocr-hotfolder*. Enter a password and the folder with
   your scans, then *Apply*. On a server with fewer than four processor cores first lower `--cpus=4` under *Extra Parameters*
   (advanced view).

*WebUI* opens the page, *Edit* changes port, password and folders, and *Update* installs a new version.

## Start without Docker

Needs [Rust](https://rustup.rs) 1.93 or newer.

```bash
git clone https://github.com/Tscherno/OCR-Hot-Folder && cd OCR-Hot-Folder
cargo build --release
target/release/ocr-hotfolder --data ./data
```

The page opens at `http://127.0.0.1:8080` and is reachable from this computer only. For the network add
`--bind 0.0.0.0` and set `HF_PASSWORD`. The folder `models` must be in the current folder, next to the program or
named in `HF_MODELS_DIR`.

## How a task works

| Step | What you choose |
|---|---|
| **Input** | The watched folder, and whether the scans are moved, kept or deleted afterwards |
| **Start** | As soon as a file arrives, or at a fixed time on certain days |
| **Processing** | Languages, accurate or fast reading, how much the page is cleaned up |
| **Output** | One or more of PDF, Word, text and HTML, each with its folder and file name |

*Try it out* in the editor shows the first page of a scan before and after, with the recognised text. Nothing is saved.

**When is a file complete?** The service is told by the operating system when something changes in a folder and
also looks every 30 seconds, because network shares do not report every change. A file is read once it has not changed for
10 seconds (adjustable). If the end of a PDF, TIFF, JPEG or PNG file is still missing, it waits up to two more minutes.

**What if something goes wrong?** A document is tried three times (adjustable) and then moved to the folder for failed scans, if one is
set. Otherwise it stays where it is and is left alone until it changes. After a crash in the middle of a document
nothing starts by itself: the page asks first. `HF_AUTO_RESUME=1` continues without asking; the interrupted document is
held back in either case.

**File names** are built from placeholders such as `{name}`, `{date}`, `{time}` and `{number}`. The editor lists them all
and shows an example.

**Other programs** that watch the output folder never see half a file: results are written under a hidden name
and then renamed.

## Settings of the service

| Variable | Meaning |
|---|---|
| `HF_PASSWORD` * | Password of the web page. Required as soon as the page can be reached from the network |
| `TZ` * | Time zone, for example `Europe/Berlin`. Without it times in a container are in UTC |
| `HF_PORT`, `HF_BIND`, `HF_DATA_DIR`, `HF_MODELS_DIR` | Port, address, data folder, folder of the models |
| `HF_TRUSTED_PROXIES` * | IP addresses of reverse proxies in front of the service, separated by commas |
| `HF_ALLOWED_HOSTS` * | Further host names under which the page is opened |
| `HF_INSECURE_NO_LOGIN=1` | No login, for a reverse proxy that does its own. Leave out `HF_PASSWORD` then and put the host name of the proxy into `HF_ALLOWED_HOSTS` (with Docker see `docker-compose.yml`) |
| `HF_AUTO_RESUME=1` * | Go on by itself after a crash |
| `HF_STOP_TIMEOUT` * | Seconds a running document may take to finish when the service is stopped. With Docker less than `stop_grace_period` in `docker-compose.yml` (60 seconds) |
| `HF_USER` * | User name for scripts, `admin` if not set |
| `HF_VERAPDF` | Path of the [veraPDF](https://verapdf.org) program. Archive files are then checked before they are saved |

Use HTTPS through a reverse proxy when the page can be reached from the internet.

The data folder holds tasks, settings, history (SQLite), logs and the results of the last 30 single files, for a week at most (`jobs`). Keep it
on a local disk, not on a network share, and use it for one running service only.

**Load.** The service runs with low priority. Unless changed in the settings it uses four cores at most and processes one
document after the other. It waits when memory runs short. An A4 page takes about 2 GB of memory at the peak when read accurately.

**Scripts** use the same interface as the page, for example
`curl -u admin:password --data-binary @scan.pdf "http://server:8080/api/process?name=scan.pdf"`. After every run
the service can call an address with the result as JSON (*Settings*, *Notification*).

## Development

The program is written in Rust, the page in plain JavaScript without a build step.

```bash
cargo test --release
python -m pip install -r tests/requirements.txt
python tests/samples.py samples                                   # draws 27 invented scans and 3 broken files
HF_PASSWORD=... python tests/check_samples.py samples http://127.0.0.1:8080
bash tests/login_smoke.sh target/release/ocr-hotfolder            # login of the real program
```

`check_samples.py` sends the scans to a running service and compares the text word by word. Texts of the page are
in English in `assets/app.js`, their German versions in `assets/lang.js`; a test reports missing ones.
Messages of the service use `tr!("English", "Deutsch")`. `docker build -t ocr-hotfolder .` builds the image. On GitHub every
change on `main` is tested and published as `ghcr.io/tscherno/ocr-hot-folder:latest`.

## Licence

[MIT](LICENSE). The models, word lists and libraries have licences of their own, see [models/README.md](models/README.md) and, in the image, `/usr/share/doc/ocr-hotfolder`: PaddleOCR and UVDoc (Apache 2.0), FrequencyWords (word lists,
CC BY-SA 4.0).
