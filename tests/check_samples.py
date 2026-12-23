"""Sends the scans drawn by samples.py to a running service and compares the text.

    python tests/samples.py FOLDER
    python tests/check_samples.py FOLDER http://127.0.0.1:8080 [--fast] [--flatten] [--least 97] [--keep OUTPUT_FOLDER]

The password of the service is read from HF_PASSWORD. Only the standard library is needed."""
import argparse
import io
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request
import zipfile
from collections import Counter
from pathlib import Path
from urllib.parse import quote

parser = argparse.ArgumentParser()
parser.add_argument("folder", type=Path)
parser.add_argument("service")
parser.add_argument("--fast", action="store_true", help="use the fast reading")
parser.add_argument("--flatten", action="store_true", help="flatten all pages, not only photos: flat scans must stay as they are")
parser.add_argument("--least", type=float, default=97, help="smallest share of words found, in percent")
parser.add_argument("--keep", type=Path, help="save the results here")
parser.add_argument("--only", default="", help="only files whose name contains this")
args = parser.parse_args()
service = args.service.rstrip("/")
cookie = ""
OTHER_SHEETS = ("open book", "receipt", "french", "polish")


def ask(method, path, body=None):
    global cookie
    data = body if body is None or isinstance(body, bytes) else json.dumps(body).encode()
    headers = {"Origin": service, "Cookie": cookie}
    if data is not None:
        headers["Content-Type"] = "application/octet-stream" if isinstance(body, bytes) else "application/json"
    request = urllib.request.Request(service + path, data, headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=600) as answer:
            data = answer.read()
            cookie = answer.headers.get("Set-Cookie", cookie).split(";")[0]
            return json.loads(data) if "json" in answer.headers.get("Content-Type", "") else data
    except urllib.error.HTTPError as error:
        sys.exit(f"{method} {path}: {error.code} {error.read().decode(errors='replace')}")


def words(text):
    return Counter(w for w in re.findall(r"[^\s|]+", text))


if "HF_PASSWORD" in os.environ:
    ask("POST", "/api/login", {"password": os.environ["HF_PASSWORD"]})
task = json.loads(re.search(r'id="initial">(.*?)</script>', ask("GET", "/").decode(), re.S)[1])["newTask"]
task["name"] = "Check of the samples"
task["processing"].update(accuracy="fast" if args.fast else "accurate", splitSpreads=True, redoPdfText=False)
task["outputs"] = [dict(task["outputs"][0], format=f, name="{name}") for f in ("pdf", "docx", "txt", "html")]
task = ask("POST", "/api/tasks", task)
found_all = known_all = seconds = page_count = surplus = 0
faults = []
try:
    for scan in sorted(p for p in args.folder.iterdir() if p.suffix != ".txt" and args.only in p.name):
        task["processing"]["flatten"] = args.flatten or "photo" in scan.name or "bent" in scan.name
        task["processing"]["languages"] = ["fra"] if "french" in scan.name else ["pol"] if "polish" in scan.name else ["deu", "eng"]
        ask("PUT", f"/api/tasks/{task['id']}", task)
        job = ask("POST", f"/api/process?name={quote(scan.name)}&task={task['id']}", scan.read_bytes())
        while job["status"] == "running":
            time.sleep(0.3)
            job = next(j for j in ask("GET", "/api/jobs") if j["id"] == job["id"])
        reference = Path(f"{scan}.txt")
        if not reference.exists():
            print(f"{scan.name:48}{'refused' if job['status'] == 'error' else 'ACCEPTED':>9}  {job['log'][-1]}")
            if job["status"] != "error":
                faults.append(f"{scan.name}: a broken file was accepted")
            continue
        if job["status"] == "error" or len(job["outputs"]) != 4:
            faults.append(f"{scan.name}: {' '.join(job['log'])}")
            continue
        files = {name: ask("GET", f"/api/jobs/{job['id']}/files/{i}") for i, name in enumerate(job["outputs"])}
        if args.keep:
            args.keep.mkdir(parents=True, exist_ok=True)
            for name, data in files.items():
                (args.keep / name).write_bytes(data)
        kind = {name.rsplit(".", 1)[1]: data for name, data in files.items()}
        if not kind["pdf"].startswith(b"%PDF-") or b"%%EOF" not in kind["pdf"][-64:]:
            faults.append(f"{scan.name}: the PDF is damaged")
        sheets = {tuple(round(float(v) / 72 * 25.4) for v in box.split()[2:]) for box in re.findall(rb"/MediaBox\s*\[([^\]]+)\]", kind["pdf"])}
        if not any(other in scan.name for other in OTHER_SHEETS) and sheets != {(210, 297)}:
            faults.append(f"{scan.name}: the pages are not A4 but {sheets}")
        if ("bent" in scan.name) != any("curved lines" in line or "gewölbte Zeilen" in line for line in job["log"]) and "photo" not in scan.name:
            faults.append(f"{scan.name}: {'not flattened' if 'bent' in scan.name else 'a flat page was bent'}")
        document = zipfile.ZipFile(io.BytesIO(kind["docx"])).read("word/document.xml").decode()
        known, text = words(reference.read_text(encoding="utf-8")), kind["txt"].decode("utf-8-sig")
        for name, other in (("docx", re.sub("<[^>]+>", " ", document)), ("html", re.sub("<[^>]+>", " ", kind["html"].decode()))):
            if len(re.findall(r"\w", other)) < 0.95 * len(re.findall(r"\w", text)):
                faults.append(f"{scan.name}: text is missing in the {name} file")
        got = words(text)
        lost, more = known - got, got - known
        found = known.total() - lost.total()
        found_all, known_all = found_all + found, known_all + known.total()
        seconds, page_count = seconds + job["seconds"], page_count + job["pages"]
        surplus += max(0, more.total() - lost.total())
        share = 100 * found / known.total()
        print(f"{scan.name:48}{share:8.1f}%{job['seconds']:7.1f} s  {len(kind['pdf']) // 1024:6} KB"
              + (f"  missing: {' '.join(list(lost.elements())[:12])}" if lost else "") + (f"  wrong or extra: {' '.join(list(more.elements())[:12])}" if more else ""))
finally:
    ask("DELETE", f"/api/tasks/{task['id']}")
if known_all:
    share = 100 * found_all / known_all
    print(f"\n{found_all} of {known_all} words ({share:.2f} %), {seconds / max(page_count, 1):.1f} seconds per page, {surplus} words too many")
    if not args.only and share < args.least:
        faults.append(f"only {share:.2f} % of the words were found")
for fault in faults:
    print("FAILED", fault)
sys.exit(bool(faults))
