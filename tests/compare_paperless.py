"""Reads the drawn scans with the text recognition of Paperless-ngx, to compare it with check_samples.py.

    docker run --rm --network none -v "$PWD/tests:/tests:ro" -v "$PWD/samples:/samples:ro" --entrypoint python3 \
        ghcr.io/paperless-ngx/paperless-ngx /tests/compare_paperless.py /samples [OUTPUT_FOLDER] [--single]

OCRmyPDF is called with what Paperless-ngx 3.6 passes on by default (paperless/parsers/tesseract.py), only the
languages are chosen for the page, as in check_samples.py. With --single English pages are read as English only and
all others as German only (in our test slightly worse than both together). No running Paperless is needed or touched."""
import logging
import os
import re
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path

os.environ["OMP_THREAD_LIMIT"] = "1"  # as Paperless does
import ocrmypdf
from PIL import Image

LANGUAGES = {"french": "fra", "polish": None}  # Polish is not part of the image
single = "--single" in sys.argv
places = [Path(v) for v in sys.argv[1:] if v != "--single"]
folder, keep = places[0], places[1] if len(places) > 1 else None
found_all = known_all = seconds = pages = surplus = 0
logging.disable(logging.WARNING)


def words(text):
    return Counter(re.findall(r"[^\s|]+", text))


def main():
    global found_all, known_all, seconds, pages, surplus
    for scan in sorted(p for p in folder.iterdir() if p.suffix != ".txt" and Path(f"{p}.txt").exists()):
        language = next((v for k, v in LANGUAGES.items() if k in scan.name), "deu+eng" if not single else "eng" if "english" in scan.name else "deu")
        if language is None:
            print(f"{scan.name:48}   not compared, the language is missing")
            continue
        with tempfile.TemporaryDirectory() as place:
            source, options = scan, {}
            if scan.suffix != ".pdf":
                with Image.open(scan) as picture:
                    dpi, count = round(picture.info.get("dpi", (0, 0))[0]), getattr(picture, "n_frames", 1)
                    options["image_dpi"] = dpi or int(picture.width / (21 / 2.54))
                    if picture.mode in ("RGBA", "LA"):
                        source = Path(place) / scan.name
                        flat = Image.new("RGBA", picture.size, "white")
                        flat.alpha_composite(picture.convert("RGBA"))
                        flat.convert("RGB").save(source)
            else:
                import pikepdf
                with pikepdf.open(scan) as document:
                    count = len(document.pages)
            result, sidecar = Path(place) / "archive.pdf", Path(place) / "sidecar.txt"
            begin = time.time()
            for more in ({}, {"force_ocr": True}):  # as Paperless does: a second try with force
                try:
                    ocrmypdf.ocr(source, result, language=language, output_type="pdfa", color_conversion_strategy="RGB", clean=True, deskew=True,
                                 rotate_pages=True, rotate_pages_threshold=12.0, sidecar=sidecar, use_threads=True, jobs=4, progress_bar=False,
                                 **options, **more)
                    break
                except Exception as error:
                    print(f"{scan.name:48}   {type(error).__name__}: {str(error)[:120]}")
            took = time.time() - begin
            text = sidecar.read_text(encoding="utf-8", errors="replace") if sidecar.exists() else ""
            if keep and result.exists():
                keep.mkdir(parents=True, exist_ok=True)
                (keep / f"{scan.name}.pdf").write_bytes(result.read_bytes())
                (keep / f"{scan.name}.read.txt").write_text(text, encoding="utf-8")
        known, got = words(Path(f"{scan}.txt").read_text(encoding="utf-8")), words(text)
        lost, more = known - got, got - known
        found = known.total() - lost.total()
        found_all, known_all, seconds, pages = found_all + found, known_all + known.total(), seconds + took, pages + count
        surplus += max(0, more.total() - lost.total())
        print(f"{scan.name:48}{100 * found / known.total():8.1f}%{took:7.1f} s"
              + (f"  missing: {' '.join(list(lost.elements())[:12])}" if lost else "") + (f"  wrong or extra: {' '.join(list(more.elements())[:12])}" if more else ""), flush=True)
    print(f"\n{found_all} of {known_all} words ({100 * found_all / known_all:.2f} %), {seconds / max(pages, 1):.1f} seconds per page, {surplus} words too many")


if __name__ == "__main__":
    main()
