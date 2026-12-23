"""Draws a set of invented scans with known text: python tests/samples.py OUTPUT_FOLDER

Next to every scan lies a .txt file with the words it shows. check_samples.py sends the scans
to a running service and compares. All names, addresses and numbers are made up."""
import io
import math
import random
import sys
from pathlib import Path

import pymupdf
from PIL import Image, ImageChops, ImageDraw, ImageEnhance, ImageFilter, ImageFont

DPI = 300
A4 = (2480, 3508)
FONTS = {
    "sans": ("arial.ttf", "LiberationSans-Regular.ttf", "DejaVuSans.ttf"),
    "bold": ("arialbd.ttf", "LiberationSans-Bold.ttf", "DejaVuSans-Bold.ttf"),
    "serif": ("times.ttf", "LiberationSerif-Regular.ttf", "DejaVuSerif.ttf"),
    "mono": ("cour.ttf", "LiberationMono-Regular.ttf", "DejaVuSansMono.ttf"),
}
out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
dice = random.Random(7)

LETTER = """Stadtwerke Musterhausen GmbH
Am Alten Gaswerk 12, 04109 Musterhausen

Frau
Erika Beispiel
Lindenstraße 48
04277 Musterhausen

Kundennummer 4711-0815 Musterhausen, 14. März 2026

Ihre Jahresabrechnung für Strom und Wärme

Sehr geehrte Frau Beispiel,

im vergangenen Jahr haben Sie 2.846 Kilowattstunden Strom verbraucht. Das sind
312 Kilowattstunden weniger als im Jahr davor. Aus Ihren Abschlägen ergibt sich
ein Guthaben von 128,47 Euro, das wir in den nächsten Tagen auf Ihr Konto
überweisen.

Ihr neuer monatlicher Abschlag beträgt ab dem 1. April 86,00 Euro. Wenn Sie
Fragen haben, erreichen Sie uns montags bis freitags von 8 bis 18 Uhr unter der
Telefonnummer 030 23125 198.

Mit freundlichen Grüßen

Ihre Stadtwerke Musterhausen""".splitlines()
FRENCH = """Société Générale des Eaux de Beauvallon
Madame, Monsieur,
nous vous remercions de votre fidélité. Votre prochaine facture sera établie
à la fin du mois de février. Le règlement est à effectuer avant l'échéance.
Où trouver votre numéro de client ? Il figure en haut à droite.""".splitlines()
POLISH = """Urząd Miejski w Przykładowie
Zażółć gęślą jaźń, Łódź i Świętochłowice
Uprzejmie prosimy o wypełnienie załączonego wniosku do końca października.
Szczegółowe informacje można uzyskać pod numerem telefonu.""".splitlines()
TABLE = [
    ("Pos", "Bezeichnung", "Menge", "Einzelpreis", "Betrag"),
    ("1", "Aktenordner breit, blau", "12", "3,95", "47,40"),
    ("2", "Kopierpapier A4, 80 g", "10", "4,49", "44,90"),
    ("3", "Heftklammern verzinkt", "5", "1,29", "6,45"),
    ("4", "Textmarker gelb", "20", "0,89", "17,80"),
]


def font(kind, points):
    for name in FONTS[kind]:
        for place in ("", "/usr/share/fonts/truetype/liberation/", "/usr/share/fonts/truetype/dejavu/"):
            try:
                return ImageFont.truetype(place + name, round(points * DPI / 72))
            except OSError:
                pass
    raise SystemExit(f"No font found for {kind}: {FONTS[kind]}")


def text(lines, size=A4, points=11, kind="sans", ink=(25, 25, 28), paper=(255, 255, 255), at=(260, 330), gap=1.45):
    page = Image.new("RGB", size, paper)
    pen, face, y = ImageDraw.Draw(page), font(kind, points), at[1]
    for line in lines:
        pen.text((at[0], y), line, font=face, fill=ink)
        y += round(points * DPI / 72 * gap)
    return page


def scanned(page, angle=0.0, noise=5, blur=0.7, paper=(247, 246, 242)):
    """What a flatbed makes of it: slightly grey, soft, noisy, a little crooked."""
    page = page.rotate(angle, Image.Resampling.BICUBIC, fillcolor=(255, 255, 255))
    page = ImageChops.multiply(page, Image.new("RGB", page.size, paper))
    grain = Image.effect_noise(page.size, noise * 2).convert("RGB")
    page = ImageChops.add(page, grain, scale=1, offset=-128)
    return page.filter(ImageFilter.GaussianBlur(blur))


def invoice():
    page = text(["Bürobedarf Muster & Söhne OHG", "Rechnung Nr. 2026-0394", "Rechnungsdatum 02.02.2026"], points=12)
    pen, face, bold = ImageDraw.Draw(page), font("sans", 10), font("bold", 10)
    columns, top, height = (260, 420, 1250, 1500, 1860, 2220), 900, 110
    for r, row in enumerate(TABLE):
        for c, cell in enumerate(row):
            x = columns[c] + 20 if c < 2 else columns[c + 1] - 20 - pen.textlength(cell, face)
            pen.text((x, top + r * height + 32), cell, font=bold if r == 0 else face, fill=(20, 20, 20))
    for r in range(len(TABLE) + 1):
        pen.line((columns[0], top + r * height, columns[-1], top + r * height), fill=(60, 60, 60), width=4)
    for x in columns:
        pen.line((x, top, x, top + len(TABLE) * height), fill=(60, 60, 60), width=4)
    pen.text((1500, 1520), "Gesamtbetrag 116,55 EUR", font=bold, fill=(20, 20, 20))
    pen.text((260, 1700), "Zahlbar innerhalb von 14 Tagen ohne Abzug.", font=face, fill=(20, 20, 20))
    words = ["Bürobedarf Muster & Söhne OHG", "Rechnung Nr. 2026-0394", "Rechnungsdatum 02.02.2026"]
    return page, words + [" ".join(row) for row in TABLE] + ["Gesamtbetrag 116,55 EUR", "Zahlbar innerhalb von 14 Tagen ohne Abzug."]


def save(name, pages, words, dpi=DPI, **options):
    pages = pages if isinstance(pages, list) else [pages]
    path = out / name
    if path.suffix == ".pdf":
        doc = pymupdf.open()
        for page in pages:
            data = io.BytesIO()
            page.convert("RGB").save(data, "JPEG", quality=88)
            w, h = (v * 72 / DPI for v in page.size)
            doc.new_page(width=w, height=h).insert_image(pymupdf.Rect(0, 0, w, h), stream=data.getvalue())
        doc.save(path)
    else:
        more = {"save_all": True, "append_images": pages[1:]} if len(pages) > 1 else {}
        pages[0].save(path, dpi=(dpi, dpi), **more, **options)
    if words:
        (out / (name + ".txt")).write_text("\n".join(words), encoding="utf-8")


letter = text(LETTER)
table, table_words = invoice()

save("01 letter.pdf", scanned(letter), LETTER)
save("02 crooked invoice.pdf", scanned(table, 2.6), table_words)
save("03 on its side.jpg", scanned(letter, 0.4).transpose(Image.Transpose.ROTATE_90), LETTER, quality=88)
save("04 upside down.png", scanned(table, -0.6).transpose(Image.Transpose.ROTATE_180), table_words)

# Coloured print, a highlighter over a paragraph, a stamp across it.
page = text(LETTER[:9], ink=(178, 30, 35))
page = ImageChops.multiply(page, text(LETTER[9:], ink=(25, 50, 150), at=(260, 330 + 9 * 66)))
marker = Image.new("RGB", A4, "white")
ImageDraw.Draw(marker).rectangle((250, 1180, 2100, 1390), fill=(255, 236, 70))
page = ImageChops.multiply(page, marker)
save("05 colours and highlighter.jpg", scanned(page, -0.8), LETTER, quality=90)
stamp = Image.new("RGB", (900, 330), "white")
pen = ImageDraw.Draw(stamp)
pen.rectangle((15, 15, 885, 315), outline=(190, 25, 35), width=12)
pen.text((70, 50), "EINGEGANGEN", font=font("bold", 24), fill=(190, 25, 35))
pen.text((200, 190), "17. März 2026", font=font("sans", 18), fill=(190, 25, 35))
page = Image.new("RGB", A4, "white")
page.paste(stamp.rotate(9, Image.Resampling.BICUBIC, expand=True, fillcolor="white"), (1400, 2500))
save("06 stamp.jpg", scanned(ImageChops.multiply(letter, page)), LETTER + ["EINGEGANGEN 17. März 2026"], quality=90)

# A fax: black and white, 200 dpi, frayed.
fax = scanned(letter, 0.7, noise=30, blur=1.2).convert("L").resize((1654, 2339)).point(lambda v: 255 * (v > 150)).convert("1")
save("07 fax.tif", fax, LETTER, dpi=200, compression="group4")
save("08 faint.jpg", scanned(text(LETTER, ink=(196, 196, 198)), 0.3, noise=4), LETTER, quality=92)
save("09 small print.png", scanned(text(LETTER, points=6.2, kind="serif")), LETTER)
save("10 typewriter.jpg", scanned(text(LETTER, points=9.6, kind="mono"), -1.2), LETTER, quality=80)

# Several pages with an empty back side.
blank = scanned(Image.new("RGB", A4, "white"))
save("11 three sheets, one empty.tif", [scanned(letter), blank, scanned(table)], LETTER + table_words, compression="jpeg")

# Traces of filing: folds, punch holes, dust.
page = scanned(letter, 0.2)
pen = ImageDraw.Draw(page)
for y in (1165, 2335):
    pen.line((0, y, 2480, y + 9), fill=(205, 203, 200), width=5)
for y in (1281, 2226):  # 80 mm apart
    pen.ellipse((106, y - 35, 176, y + 35), fill=(70, 68, 66))
for _ in range(160):
    x, y, r = dice.randrange(2480), dice.randrange(3508), dice.choice((1, 1, 2, 3))
    pen.ellipse((x - r, y - r, x + r, y + r), fill=(120, 118, 115))
save("12 filed.jpg", page, LETTER, quality=90)

# A photo: seen at an angle, on a desk, with a shadow.
sheet = scanned(letter, noise=4)


def perspective(source, target):
    """Coefficients that let Image.transform fetch `target` points from `source` points."""
    rows = []
    for (x, y), (u, v) in zip(target, source):
        rows.append([x, y, 1, 0, 0, 0, -u * x, -u * y, u])
        rows.append([0, 0, 0, x, y, 1, -v * x, -v * y, v])
    for i in range(8):
        best = max(range(i, 8), key=lambda r: abs(rows[r][i]))
        rows[i], rows[best] = rows[best], rows[i]
        rows[i] = [v / rows[i][i] for v in rows[i]]
        for r in range(8):
            if r != i:
                rows[r] = [a - rows[r][i] * b for a, b in zip(rows[r], rows[i])]
    return [row[8] for row in rows]


def photo(pitch, yaw, roll, size=(2700, 3600)):
    """The sheet on a desk before a phone that is tilted by these angles in degrees."""
    pitch, yaw, roll = (math.radians(v) for v in (pitch, yaw, roll))
    target = []
    for x, y in ((-105, -148.5), (105, -148.5), (105, 148.5), (-105, 148.5)):
        y, z = y * math.cos(pitch), y * math.sin(pitch)
        x, z = x * math.cos(yaw) + z * math.sin(yaw), z * math.cos(yaw) - x * math.sin(yaw) + 300
        x, y = x * math.cos(roll) - y * math.sin(roll), x * math.sin(roll) + y * math.cos(roll)
        target.append((size[0] / 2 + 0.75 * size[1] * x / z, size[1] / 2 + 0.75 * size[1] * y / z))
    way = perspective([(0, 0), (2480, 0), (2480, 3508), (0, 3508)], target)
    desk = Image.new("RGB", size, (92, 74, 58))
    seen = sheet.transform(size, Image.Transform.PERSPECTIVE, way, Image.Resampling.BICUBIC)
    desk.paste(seen, mask=Image.new("L", A4, 255).transform(size, Image.Transform.PERSPECTIVE, way))
    shadow = Image.linear_gradient("L").rotate(90).resize(size).point(lambda v: 130 + v // 2).convert("RGB")
    return ImageChops.multiply(desk, shadow)


# Phones write 72 dpi, some 300: neither says anything about the sheet.
save("13 photo.jpg", photo(-7, 3, 2), LETTER, dpi=72, quality=88)
save("27 photo at an angle.jpg", photo(-18, 5, -2), LETTER, quality=88)

# A page of a thick book on the scanner: the lines bend towards the spine.
flat, bent = scanned(letter), Image.new("RGB", A4, (247, 246, 242))
for x in range(A4[0]):
    bent.paste(flat.crop((x, 0, x + 1, A4[1])), (x, round(165 * math.exp(-x / 500))))
save("26 bent towards the spine.jpg", bent, LETTER, quality=90)

# Two columns, two facing pages, a receipt.
column = [line for line in LETTER[10:] if line]
words = " ".join(column).split()
narrow, line = [], ""
for word in words:
    if len(line) + len(word) > 34:
        narrow.append(line)
        line = ""
    line = f"{line} {word}".strip()
narrow.append(line)
page = ImageChops.multiply(text(narrow, points=10, kind="serif"), text(narrow, points=10, kind="serif", at=(1330, 330)))
save("14 two columns.png", scanned(page), narrow + narrow)
spread = Image.new("RGB", (3508, 2480), "white")
for i, part in enumerate((narrow[:12], narrow[12:])):
    spread.paste(text(part, (1754, 2480), points=11, kind="serif", at=(230, 300)), (1754 * i, 0))
middle = Image.linear_gradient("L").rotate(90).resize((160, 2480)).point(lambda v: 110 + v * 145 // 255).convert("RGB")
spread.paste(ImageChops.multiply(spread.crop((1754, 0, 1914, 2480)), middle), (1754, 0))
save("15 open book.jpg", scanned(spread), narrow, quality=88)
receipt = ["Bäckerei Krume", "Marktplatz 3", "2 Brötchen 0,98", "1 Roggenbrot 4,20", "1 Kaffee 2,60", "Summe EUR 7,78", "Bar 10,00", "Rückgeld 2,22", "Vielen Dank!"]
save("16 receipt.jpg", scanned(text(receipt, (900, 1500), points=11, kind="mono", at=(70, 120), gap=1.6), 1.1), receipt, quality=85)

# Other languages.
save("17 french.png", scanned(text(FRENCH, (2480, 1400))), FRENCH)
save("18 polish.png", scanned(text(POLISH, (2480, 1400))), POLISH)

# Unusual files that must work too.
save("19 grey with transparency.png", table.convert("LA"), table_words)
save("20 four inks.jpg", scanned(letter).convert("CMYK"), LETTER, quality=88)
save("21 Rechnung Ä ö ß & 'neu' 100% #1.gif", table.convert("P"), table_words)
save("22 old picture.bmp", scanned(letter).convert("L"), LETTER)
turned = scanned(letter).transpose(Image.Transpose.ROTATE_90)
exif = Image.Exif()
exif[0x0112] = 6
save("23 turned by the camera.jpg", turned, LETTER, quality=88, exif=exif)

# PDFs made on a computer: with a logo, and with a text layer over a picture.
logo = io.BytesIO()
ImageEnhance.Color(Image.effect_mandelbrot((400, 200), (-2, -1, 1, 1), 40).convert("RGB")).enhance(2).save(logo, "PNG")
doc = pymupdf.open()
page = doc.new_page()
page.insert_image(pymupdf.Rect(400, 40, 540, 110), stream=logo.getvalue())
page.insert_text((60, 90), LETTER, fontsize=10, lineheight=1.5)
doc.save(out / "24 made on a computer.pdf")
(out / "24 made on a computer.pdf.txt").write_text("\n".join(LETTER), encoding="utf-8")
doc = pymupdf.open(out / "01 letter.pdf")
doc[0].insert_text((62, 90), LETTER, fontsize=10, lineheight=1.5, render_mode=3)
doc.save(out / "25 with text layer.pdf")
(out / "25 with text layer.pdf.txt").write_text("\n".join(LETTER), encoding="utf-8")

# Files that cannot be read: the service has to say so and carry on.
whole = (out / "01 letter.pdf").read_bytes()
(out / "bad cut off.pdf").write_bytes(whole[: len(whole) // 2])
(out / "bad not a picture.jpg").write_text("This is only text.", encoding="utf-8")
doc = pymupdf.open(out / "01 letter.pdf")
doc.save(out / "bad locked.pdf", encryption=pymupdf.PDF_ENCRYPT_AES_256, user_pw="secret", owner_pw="secret")
print(len(list(out.glob("*.txt"))), "scans with known text and 3 broken files in", out)
