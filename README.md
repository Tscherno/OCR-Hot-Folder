# OCR Hot Folder

**Scan into one folder, get clean and searchable documents out of another.** Made as the step between your scanner and
[Paperless-ngx](https://docs.paperless-ngx.com), and just as useful without it. Everything runs on your own computer or
server: no cloud, no account, no graphics card.

*[Deutsche Anleitung](README.de.md)*

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/workflow-en-dark.svg">
  <img src="docs/workflow-en.svg" width="100%" alt="The way of a page: the scanner saves it into the input folder, OCR Hot Folder straightens, cleans and reads it, the searchable PDF lands in the output folder, and Paperless-ngx takes it from there.">
</picture>

> [!IMPORTANT]
> **Built for quality, not for speed.** A page takes about 10 seconds on four processor cores, because every line is read
> at least twice, a difficult one five times or more, and the readings are compared. You scan a document once and search for it for years, so the time goes into
> the result. Nobody has to wait for it: the service works in the background with low priority. If you are in a
> hurry, there is a fast mode with about 2 seconds per page.

[From the scanner to Paperless](#from-the-scanner-to-paperless) | [Compared with Paperless alone](#compared-with-paperless-alone) |
[Start with Docker](#start-with-docker) | [Unraid](#unraid) | [Settings](#settings-of-the-service)

## From the scanner to Paperless

1. **Scan to folder.** The scanner or office printer saves into a network folder, as almost all of them can. Paper in, button pressed, done.
2. **Input.** The service notices the new file and leaves it alone until it is complete. A scan that is still being
   transferred is never read halfway.
3. **Processing.** This is where the time goes. The page is turned upright and straightened. Grey paper becomes white, fold
   lines, streaks, dust and punch holes are removed as far as possible, and the paper size stays the same. Table rules, coloured areas, pale logos and photographs on the page stay as printed; whole photographs and covers with hardly any text are left as they are. Then every line is read from several
   slightly different cut-outs, the readings vote, and the words are checked against word lists.
4. **Output.** The finished PDF looks like the page, only cleaner, and has the text invisibly behind it. It
   appears in one piece in the folder that Paperless watches (`consume`).
5. **Paperless-ngx** picks it up, uses the text for searching and matching, and files the document.

The original scan is kept in a folder of your choice. A scan that cannot be read goes into another one instead of getting lost.

### Connect it to Paperless-ngx

First [install the service](#start-with-docker). Then enter the folder of the scanner and the `consume` folder of Paperless in
`docker-compose.yml` and run `docker compose up -d` again. On [Unraid](#unraid) both are fields of the template.

```yaml
    volumes:
      - ./data:/data
      - /mnt/scans:/scans                  # the scanner saves into /mnt/scans/input
      - /mnt/paperless/consume:/consume    # the consume folder of Paperless-ngx
```

Then create a task:

| Field | Entry |
|---|---|
| Watched folder | `/scans/input` |
| Folder for processed scans | `/scans/processed` |
| Folder for scans that fail | `/scans/failed` |
| Output | PDF, saved in `/consume` |

* **Let Paperless keep the text.** Leave `PAPERLESS_OCR_MODE` at its default (`auto`, called `skip` in version 2). Paperless then
  uses the text that is already in the PDF; only documents with hardly any text (up to 50 characters) are read again by version 3. With `force` or `redo` it would read the page again and replace that text.
* **Same owner.** Paperless deletes a file from `consume` after the import. Run both with the same user: `HF_UID` and `HF_GID` here,
  `USERMAP_UID` and `USERMAP_GID` there. This user must also be allowed to write in the folder of the scans, because finished
  scans are moved from there.
* **Photos too?** Switch on *Flatten photographed pages* in the task. It is off at first because it takes longer.

## Compared with Paperless alone

Paperless-ngx is a great archive and has text recognition of its own: OCRmyPDF with Tesseract. On clean prints
it reads almost as well and is quicker. The extra step pays off in two ways: photos and faxes are read clearly more reliably, and
most pages look much tidier in the archive.

![A photographed contract and a letter with the back showing through: as they came in, in the archive of Paperless, and after OCR Hot Folder](docs/before-after.jpg)

*Left: the scan. Middle: the archive copy of Paperless-ngx. Right: the result of OCR Hot Folder with “Flatten
photographed pages” switched on. The pages are cropped at the bottom. A grey strip of shadow has stayed at the top of the photo and a few
specks of the back on the letter. All pages are invented.*

**Words read correctly** on 30 invented pages in German and English, five for each kind:

| Page | Paperless-ngx alone | With OCR Hot Folder | in the fast mode |
|---|---|---|---|
| Clean print | 99.1 % | 100.0 % | 100.0 % |
| Crooked, 200 dpi | 99.1 % | 100.0 % | 99.6 % |
| Folded, punched, dusty, on grey paper | 98.2 % | 98.9 % | 98.9 % |
| Back shows through | 98.9 % | 100.0 % | 96.3 % |
| Fax | 91.0 % | 98.9 % | 98.7 % |
| Photo taken with a phone | 91.3 % | 99.8 % | 100.0 % |
| **All** | **96.3 %** | **99.6 %** | **98.9 %** |

This is our own small test with drawn pages, so take it as a hint and try your own scans. The program was improved with
a similar set of the same documents, and since version 0.2.3 also with these pages. Five pages of a kind are few, and photos vary most: in an earlier set Paperless read only 57 % of their words
correctly, OCR Hot Folder nearly all. Missing and misread words are counted. Extra ones come on top: none in the accurate mode,
1 in the fast mode, 2 with Paperless. Both sides ran on the same server with four cores:
the recognition of Paperless-ngx 3.6 (OCRmyPDF) with the default settings for German and English, OCR Hot Folder with *Flatten photographed pages* switched on, which is off by default.
The scripts are in [tests](tests), see [Development](#development).

The accurate mode is ahead overall here, while the fast one was slightly better on photos. The gap is small: try both on
your own scans. The accurate mode is the default because quality comes first.

**What does not work yet:** on photos a shadow with a hard rim, or one that is nearly black, can stay grey. Single specks of dust right next to the
print stay as well, so that no punctuation is lost. Where the back shows through strongly, single mirrored words can still end up in the text.

| | Paperless-ngx alone (3.6, default settings) | With OCR Hot Folder in front |
|---|---|---|
| **Reading** | Tesseract, one pass | PaddleOCR models (PP-OCRv5), up to five readings of every line vote, doubtful lines are read again, word lists |
| **Look of the page** | Straightened, otherwise as scanned. The cleaning by `unpaper` only helps the recognition | Straightened, white paper, far fewer folds, streaks and dust |
| **Photos and curved book pages** | Stay as they are | Can be flattened and get their paper size back |
| **Blank back sides** | Stay in the document | Left out |
| **Double pages of a book** | Stay together | Can be split |
| **Doubtful documents** | Are filed like all others | Can be held back until you have looked at them |
| **Other formats** | PDF | Also Word, text and HTML, for example into a second folder |
| **Seconds per page** | about 6 | about 10, or 2 in the fast mode |

Flattening, splitting, holding back and further formats are switched on in the task, the rest works from the start.

**When Paperless alone is enough:** if you mostly file clean prints and PDFs made on a computer, if you do not mind how a scan looks
in the archive, or if you need languages other than those in Latin script. Tesseract knows over a hundred. Polish and other languages
with many letters of their own are read less reliably here.

## What it does

![Overview with three tasks](docs/overview.png)

* **Drop and forget.** A scan placed in a watched folder is read, cleaned up, saved and moved away. Several tasks can watch
  different folders, each with its own settings.
* **PDF, Word, text and HTML**, also several at once. PDFs can be archive files (PDF/A), grey instead of coloured or protected by a password.
* **Try it out first.** The editor shows the first page of a scan before and after, with the recognised text.
* **Careful with your files.** A file is read only once it is complete, results appear only when they are
  finished, and a broken scan is set aside instead of being lost.
* **English and German** web page, usable on a phone, with a password. It starts in the language of the browser.

The idea comes from the *Hot Folder* of ABBYY FineReader: a folder that turns every scan into a finished document.
OCR Hot Folder brings this to your own server, in a container and with a web page. It is an independent
project, not affiliated with ABBYY or the Paperless-ngx project. ABBYY and FineReader are trademarks of their owner.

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

1. Search for *ocr-hotfolder* in the *Apps* tab and choose *Install*. If it is not listed there yet, load the
   [template](https://github.com/Tscherno/unraid-templates) in the terminal of the server:

   ```bash
   wget -O /boot/config/plugins/dockerMan/templates-user/my-ocr-hotfolder.xml https://raw.githubusercontent.com/Tscherno/unraid-templates/main/templates/ocr-hotfolder.xml
   ```

   Then choose *Add Container* in the Docker tab and the template *ocr-hotfolder*.

2. Enter a password, the folder with
   your scans and, if you use Paperless-ngx, its `consume` folder (called `/consume` in the tasks), then *Apply*. The container runs as
   user 99 and group 100, so set `USERMAP_UID=99` and `USERMAP_GID=100` in Paperless. On a server with fewer than four processor cores first lower `--cpus=4` under *Extra Parameters*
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
| **Start** | As soon as a file arrives, or at a fixed time on certain days. If the service was off then, it makes up for the start once |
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
python tests/samples_fresh.py fresh                               # 30 more pages, for the comparison with Paperless
HF_PASSWORD=... python tests/check_samples.py fresh http://127.0.0.1:8080 --flatten
docker run --rm --network none -v "$PWD/tests:/tests:ro" -v "$PWD/fresh:/fresh:ro" --entrypoint python3 \
    ghcr.io/paperless-ngx/paperless-ngx /tests/compare_paperless.py /fresh
bash tests/login_smoke.sh target/release/ocr-hotfolder            # login of the real program
```

`check_samples.py` sends the scans to a running service and compares the text word by word. Texts of the page are
in English in `assets/app.js`, their German versions in `assets/lang.js`; a test reports missing ones.
Messages of the service use `tr!("English", "Deutsch")`. `docker build -t ocr-hotfolder .` builds the image. On GitHub every
change on `main` is tested and published as `ghcr.io/tscherno/ocr-hot-folder:latest`.

## Licence

[MIT](LICENSE). The models, word lists and libraries have licences of their own, see [models/README.md](models/README.md) and, in the image, `/usr/share/doc/ocr-hotfolder`: PaddleOCR and UVDoc (Apache 2.0), FrequencyWords (word lists,
CC BY-SA 4.0).
