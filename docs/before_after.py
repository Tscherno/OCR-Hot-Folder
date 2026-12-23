"""Puts scan, the archive copy of Paperless-ngx and the result of the service side by side.

    python docs/before_after.py SCANS PAPERLESS_PDFS OUR_PDFS docs/before-after.jpg

The scans come from tests/samples_fresh.py, the PDFs from tests/compare_paperless.py and tests/check_samples.py.
Needs Pillow and PyMuPDF."""
import sys
from pathlib import Path

import fitz
from PIL import Image

scans, theirs, ours, target = map(Path, sys.argv[1:])
WIDTH, HEIGHT, GAP = 560, 640, 14


def page(path):
    pix = fitz.open(path)[0].get_pixmap(matrix=fitz.Matrix(*[1400 / fitz.open(path)[0].rect.width] * 2))
    return Image.frombytes("RGB", (pix.width, pix.height), pix.samples)


names = ("contract 6 phone photo", "insurance 4 back shows through")
sheet = Image.new("RGB", (3 * WIDTH + 4 * GAP, len(names) * (HEIGHT + GAP) + GAP), (120, 126, 134))
for row, name in enumerate(names):
    pictures = Image.open(scans / f"{name}.jpg").convert("RGB"), page(theirs / f"{name}.jpg.pdf"), page(ours / f"{name}.pdf")
    for column, picture in enumerate(pictures):
        picture = picture.resize((WIDTH, picture.height * WIDTH // picture.width), Image.Resampling.LANCZOS)
        sheet.paste(picture.crop((0, 0, WIDTH, HEIGHT)), (GAP + column * (WIDTH + GAP), GAP + row * (HEIGHT + GAP)))
sheet.save(target, quality=82, optimize=True)
