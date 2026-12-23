"""Draws 30 more invented pages for comparing programs: python tests/samples_fresh.py OUTPUT_FOLDER [SEED]

Five documents, each in six conditions from a clean scan to a phone photo. The cleaning was
improved with the pages of seed 2026. For a fair comparison take another one, as the default does.
The format is that of samples.py: next to every page lies a .txt file with its words. All names, addresses and numbers are made up."""
import math
import random
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

A4 = (2480, 3508)
out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
dice = random.Random(int(sys.argv[2]) if len(sys.argv) > 2 else 2027)

DOCUMENTS = {
    "insurance": (("calibri.ttf", "Carlito-Regular.ttf", "LiberationSans-Regular.ttf"), 11.5, """Nordlicht Versicherung AG
Hafenstraße 77, 00195 Neustadt

Herrn
Jonas Mustermann
Birkenweg 3a
00777 Neustadt

Vertragsnummer HR 5530-221-9 Neustadt, 9. Oktober 2026

Beitragsanpassung Ihrer Hausratversicherung

Guten Tag Herr Mustermann,

zum 1. Januar 2027 ändert sich der Beitrag für Ihren Vertrag. Bisher zahlen
Sie jährlich 143,20 Euro, künftig sind es 151,75 Euro. Der Grund dafür sind
gestiegene Kosten für Handwerker und Baumaterial.

Die Versicherungssumme beträgt 68.000 Euro. Fahrräder sind bis 1.500 Euro
mitversichert, Glasbruch ist nicht enthalten. Sie können den Vertrag bis zum
30. November 2026 schriftlich kündigen.

Haben Sie Fragen? Rufen Sie uns an: 030 23125 143

Freundliche Grüße

Dr. Petra Überall
Leiterin Vertragsservice"""),
    "delivery": (("verdana.ttf", "DejaVuSans.ttf"), 9, """LIEFERSCHEIN Nr. LS-88412
Holzhandel Eichenlaub KG, Sägewerkstraße 5, 00435 Musterstadt

Kunde: Tischlerei Beispiel GmbH
Bestellung vom 21.05.2026
Lieferung am 04.06.2026, Fahrer: K. Vogel

Artikel 10234 Leimholzplatte Buche 18 mm 6 Stück
Artikel 10877 Dachlatte Fichte 30 x 50 mm 48 Stück
Artikel 22015 Holzleim wasserfest 5 kg 2 Eimer
Artikel 31190 Schrauben 4,0 x 40 mm 1.000 Stück
Artikel 40007 Schleifpapier Körnung 120 25 Bogen

Gesamtgewicht 312,5 kg
Bitte prüfen Sie die Ware sofort. Schäden müssen innerhalb von 3 Tagen
gemeldet werden. Die Ware bleibt bis zur vollständigen Bezahlung unser
Eigentum.

Ware vollständig erhalten: ja / nein"""),
    "contract": (("georgia.ttf", "DejaVuSerif.ttf"), 8, """Mietvertrag über einen Stellplatz

§ 1 Mietgegenstand
Vermietet wird der Stellplatz Nr. 17 in der Tiefgarage Gartenallee 40 in
00667 Beispielhausen. Der Mieter erhält 2 Schlüssel und 1 Handsender.

§ 2 Mietzeit
Das Mietverhältnis beginnt am 1. Juli 2026 und läuft auf unbestimmte Zeit. Es
kann von beiden Seiten mit einer Frist von 3 Monaten zum Monatsende gekündigt
werden. Die Kündigung bedarf der Schriftform.

§ 3 Miete
Die monatliche Miete beträgt 85,00 Euro zuzüglich 19 % Umsatzsteuer, zusammen
101,15 Euro. Sie ist spätestens am 3. Werktag eines Monats im Voraus zu zahlen.

§ 4 Nutzung
Auf dem Stellplatz darf nur ein zugelassenes Fahrzeug abgestellt werden. Das
Lagern von Reifen, Kraftstoff oder Möbeln ist nicht gestattet. Schäden an der
Anlage hat der Mieter unverzüglich zu melden.

§ 5 Haftung
Der Vermieter haftet nur für Vorsatz und grobe Fahrlässigkeit. Eine
Bewachung des Stellplatzes findet nicht statt."""),
    "english": (("cambria.ttc", "Caladea-Regular.ttf", "LiberationSerif-Regular.ttf"), 11, """Riverside Community Library
14 Harbour Lane, Exampleton XX4 9ZZ

Ms Olivia Sample
Flat 6, 220 Orchard Road
Exampleton XX2 1QQ

Membership no. 0098-4471 18 August 2026

Dear Ms Sample,

Thank you for renewing your membership. Your new card is valid until 31 August
2028 and lets you borrow up to 12 items at a time, including e-books and board
games.

Our records show that one book is still on loan: "A Short History of Bridges",
due back on 2 September. Items returned late cost £0.25 per day, with a maximum
charge of £7.50.

From October the library will open at 9.30 am on weekdays and close at 7 pm on
Thursdays. The reading room on the second floor stays closed until November.

Yours sincerely,

Howard Placeholder
Head of Lending Services"""),
    "notice": (("cour.ttf", "LiberationMono-Regular.ttf", "DejaVuSansMono.ttf"), 10, """Gemeinde Oberbeispiel - Bauamt
Aktenzeichen: 63-2026/0417
Datum: 12.11.2026

Bescheid über die Erhebung einer Verwaltungsgebühr

Für die Prüfung Ihres Antrags vom 28.09.2026 auf
Errichtung eines Gartenhauses (Grundfläche 11,8 qm)
wird eine Gebühr von 64,50 EUR festgesetzt.

Zahlungsfrist: 14.12.2026
Verwendungszweck: 4417 0026 81

Begründung:
Die Gebühr ergibt sich aus Nummer 2.4 der Satzung
über Verwaltungskosten. Der Aufwand betrug 1,5 Stunden.

Rechtsbehelfsbelehrung:
Gegen diesen Bescheid kann innerhalb eines Monats
Widerspruch eingelegt werden."""),
}


def drawn(names, points, lines, ink=(28, 28, 32)):
    for name in names:
        try:
            face = ImageFont.truetype(name, round(points * 300 / 72))
            break
        except OSError:
            pass
    else:
        raise SystemExit(f"None of these fonts was found: {names}")
    page = Image.new("RGB", A4, "white")
    pen, y = ImageDraw.Draw(page), 380
    for line in lines:
        pen.text((290, y), line, font=face, fill=ink)
        y += round(points * 300 / 72 * 1.5)
    return page


def scan(page, angle=0.0, paper=(248, 247, 244), noise=6, blur=0.7):
    page = ImageChops.multiply(page.rotate(angle, Image.Resampling.BICUBIC, fillcolor="white"), Image.new("RGB", page.size, paper))
    page = ImageChops.add(page, Image.effect_noise(page.size, noise * 2).convert("RGB"), scale=1, offset=-128)
    return page.filter(ImageFilter.GaussianBlur(blur))


def filed(page):
    """Grey recycled paper that was folded twice, punched and lay in the dust."""
    page = scan(page, dice.uniform(-1.5, 1.5), paper=(214, 210, 200), noise=11)
    pen = ImageDraw.Draw(page)
    for y in (1168 + dice.randrange(-25, 25), 2338 + dice.randrange(-25, 25)):
        pen.line((0, y, 2480, y + dice.randrange(-12, 12)), fill=(168, 164, 156), width=6)
    for y in (1282, 2227):
        pen.ellipse((104, y - 36, 176, y + 36), fill=(58, 56, 54))
    for _ in range(220):
        x, y, r = dice.randrange(2480), dice.randrange(3508), dice.choice((1, 1, 2, 2, 3))
        pen.ellipse((x - r, y - r, x + r, y + r), fill=(104, 100, 96))
    return page


def behind(page, back):
    """Thin paper: the print of the other side shows through."""
    ghost = back.transpose(Image.Transpose.FLIP_LEFT_RIGHT).filter(ImageFilter.GaussianBlur(4)).point(lambda v: 255 - (255 - v) // 4)
    return scan(ImageChops.multiply(page, ghost), dice.uniform(-2, 2), paper=(240, 238, 232))


def photo(page):
    """A phone above the desk: tilted in all directions, half in the shadow."""
    width, height = 2700, 3600
    pitch, yaw, roll = (math.radians(dice.uniform(low, high)) for low, high in ((-14, 8), (-6, 6), (-4, 4)))
    corners = []
    for x, y in ((-105, -148.5), (105, -148.5), (105, 148.5), (-105, 148.5)):
        y, z = y * math.cos(pitch), y * math.sin(pitch)
        x, z = x * math.cos(yaw) + z * math.sin(yaw), z * math.cos(yaw) - x * math.sin(yaw) + 300
        x, y = x * math.cos(roll) - y * math.sin(roll), x * math.sin(roll) + y * math.cos(roll)
        corners.append((width / 2 + 0.75 * height * x / z, height / 2 + 0.75 * height * y / z))
    rows = []
    for (x, y), (u, v) in zip(corners, ((0, 0), (A4[0], 0), A4, (0, A4[1]))):
        rows += [[x, y, 1, 0, 0, 0, -u * x, -u * y, u], [0, 0, 0, x, y, 1, -v * x, -v * y, v]]
    for i in range(8):
        best = max(range(i, 8), key=lambda r: abs(rows[r][i]))
        rows[i], rows[best] = rows[best], rows[i]
        rows[i] = [v / rows[i][i] for v in rows[i]]
        for r in range(8):
            if r != i:
                rows[r] = [a - rows[r][i] * b for a, b in zip(rows[r], rows[i])]
    way = [row[8] for row in rows]
    desk = Image.new("RGB", (width, height), (112, 84, 60))
    seen = scan(page, noise=5).transform(desk.size, Image.Transform.PERSPECTIVE, way, Image.Resampling.BICUBIC)
    desk.paste(seen, mask=Image.new("L", A4, 255).transform(desk.size, Image.Transform.PERSPECTIVE, way))
    shadow = Image.linear_gradient("L").rotate(dice.choice((0, 90, 180, 270))).resize(desk.size).point(lambda v: 125 + v // 2)
    return ImageChops.multiply(desk, shadow.convert("RGB"))


names = list(DOCUMENTS)
for i, (name, (fonts, points, words)) in enumerate(DOCUMENTS.items()):
    lines = words.splitlines()
    page = drawn(fonts, points, lines)
    other = DOCUMENTS[names[(i + 1) % len(names)]]
    fax = scan(page, dice.uniform(-1, 1), noise=26, blur=1.2).convert("L").resize((1654, 2339)).point(lambda v: 255 * (v > 150)).convert("1")
    small = scan(page, dice.uniform(-3, 3), noise=8).resize((1654, 2339), Image.Resampling.LANCZOS)
    for condition, picture, options in (
        ("1 clean.jpg", scan(page, dice.uniform(-0.4, 0.4)), {"dpi": (300, 300), "quality": 90}),
        ("2 crooked 200 dpi.jpg", small, {"dpi": (200, 200), "quality": 60}),
        ("3 folded and punched.jpg", filed(page), {"dpi": (300, 300), "quality": 85}),
        ("4 back shows through.jpg", behind(page, drawn(other[0], other[1], other[2].splitlines())), {"dpi": (300, 300), "quality": 85}),
        ("5 fax.tif", fax, {"dpi": (200, 200), "compression": "group4"}),
        ("6 phone photo.jpg", photo(page), {"dpi": (72, 72), "quality": 88}),
    ):
        file = out / f"{name} {condition}"
        picture.save(file, **options)
        Path(f"{file}.txt").write_text("\n".join(line for line in lines if line), encoding="utf-8")
print(len(list(out.glob("*.txt"))), "pages with known text in", out)
