"""Draws the picture of the workflow for the README files: python docs/workflow.py

Writes workflow-en.svg, workflow-de.svg and the same for dark pages (…-dark.svg) next to this file."""
import random
from pathlib import Path
from xml.etree import ElementTree

HERE = Path(__file__).parent
LIGHT = dict(desk="#e4e9e8", sheet="#ffffff", ink="#17262e", soft="#4b5d65", line="#b9c4c6", blue="#1f3fa6", wash="#d3dcf3",
             mark="#ffe45c", green="#2b7448", old="#cfc8b8", oldink="#7c7667", crease="#a69e8c", hole="#5b564b", device="#33454e", panel="#f7f9f9")
DARK = dict(desk="#131d22", sheet="#f4f6f5", ink="#e3eaea", soft="#a3b3b8", line="#3a4a51", blue="#9db4ff", wash="#2a3a66",
            mark="#ffe45c", green="#7fd0a0", old="#b8b09f", oldink="#6a6456", crease="#8d8574", hole="#3b372f", device="#8fa2aa", panel="#1b272d")
TEXT = {
    "en": dict(
        title="From the scanner to Paperless-ngx",
        desc="A scanner saves a crooked, folded page into the input folder. OCR Hot Folder waits until the file is complete, straightens and "
             "cleans the page, reads every line several times and saves a searchable PDF into the output folder. Paperless-ngx takes it from there.",
        stations=(("Scanner", "scan to folder"), ("Input", "/scans/input"), ("OCR Hot Folder", "takes its time"), ("Output", "= consume folder"), ("Paperless-ngx", "files and finds it")),
        steps=("Wait until the\nfile is complete", "Turn upright,\nstraighten", "Reduce folds,\nshadows, dust", "Read each line\nseveral times", "Compare and\ncheck words", "Save as a\nsearchable PDF")),
    "de": dict(
        title="Vom Scanner zu Paperless-ngx",
        desc="Ein Scanner legt eine schiefe, gefaltete Seite in den Eingangsordner. OCR Hot Folder wartet, bis die Datei vollständig ist, richtet die Seite "
             "gerade, säubert sie, liest jede Zeile mehrmals und legt ein durchsuchbares PDF in den Ausgabeordner. Von dort übernimmt es Paperless-ngx.",
        stations=(("Scanner", "Scan to Folder"), ("Eingang", "/scans/input"), ("OCR Hot Folder", "nimmt sich Zeit"), ("Ausgabe", "= consume-Ordner"), ("Paperless-ngx", "ordnet und findet")),
        steps=("Warten, bis die\nDatei fertig ist", "Aufrecht drehen,\ngerade richten", "Falze, Schatten,\nStaub mindern", "Jede Zeile\nmehrmals lesen", "Vergleichen,\nWörter prüfen", "Durchsuchbares\nPDF speichern")),
}
# When the picture appears, the cleaning starts over once. Where nothing moves, half of the page stays clean.
STYLE = ("<style>@media (prefers-reduced-motion: no-preference){.wipe{animation:wipe 4.5s .4s ease-in-out}}"
         "@keyframes wipe{25%{transform:translateX(-84px)}100%{transform:none}}</style>")
FONT = "Bahnschrift, 'DIN Alternate', 'Roboto Condensed', 'Segoe UI', 'Helvetica Neue', Arial, sans-serif"
X = (104, 292, 520, 748, 936)  # centres of the five stations
FLOOR = 262  # what stands on the desk ends here


def rect(x, y, w, h, fill, r=0, more=""):
    return f'<rect x="{x:g}" y="{y:g}" width="{w:g}" height="{h:g}" rx="{r:g}" fill="{fill}" {more}/>'


def writing(x, y, w, colour, rows, gap=9.0, thick=3.0, seed=1):
    """Lines of text as strokes of different lengths."""
    dice = random.Random(seed)
    return "".join(rect(x, y + i * gap, w * (0.45 if i % 4 == 3 else dice.uniform(0.82, 1)), thick, colour, thick / 2) for i in range(rows))


def scan(c, w=78, h=108):
    """The page as it comes from the scanner: grey, folded, punched, dusty."""
    dice = random.Random(4)
    dust = "".join(f'<circle cx="{dice.uniform(4, w - 4):.1f}" cy="{dice.uniform(4, h - 4):.1f}" r="{dice.choice((0.7, 0.9, 1.3))}" fill="{c["hole"]}"/>' for _ in range(16))
    return (rect(0, 0, w, h, c["old"], 1.5) + writing(15, 14, w - 25, c["oldink"], 9)
            + "".join(f'<path d="M0 {y}L{w} {y + 1.5}" stroke="{c["crease"]}" stroke-width="1.8"/>' for y in (h / 3 + 1, 2 * h / 3 + 1))
            + "".join(f'<circle cx="6.5" cy="{y}" r="2.7" fill="{c["hole"]}"/>' for y in (h / 2 - 15, h / 2 + 15)) + dust)


def clean(c, w=78, h=108, found=True):
    """The same page afterwards; the marked line says that it can be searched."""
    return (rect(0, 0, w, h, "#ffffff", 1.5, f'stroke="{c["line"]}" stroke-width="1"') + (rect(12, 47, w - 26, 9, c["mark"], 1) if found else "")
            + writing(15, 14, w - 25, "#17262e", 9))


def folder(c, x, colour, inner):
    """A folder with a page looking out of it, both centred on x."""
    left, w = x - 68, 136
    return (f'<path d="M{left} {FLOOR - 92}h46l10 12h{w - 56}v80h-{w}z" fill="{colour}" opacity=".45"/>' + inner
            + f'<path d="M{left - 5} {FLOOR - 56}h{w + 10}l-7 56h-{w - 4}z" fill="{colour}"/>')


def draw(lang, c):
    t, parts = TEXT[lang], []
    put = parts.append
    put(rect(0, 0, 1040, 484, c["desk"], 14) + '<g transform="translate(0 -46)">')
    # the way of the paper
    put(f'<path d="M40 {FLOOR + 1}H1000" stroke="{c["line"]}" stroke-width="3" stroke-linecap="round"/>')
    for a, b in ((174, 212), (372, 408), (632, 668), (828, 862)):
        put(f'<path d="M{a} 176H{b}m-9 -8l9 8l-9 8" fill="none" stroke="{c["blue"]}" stroke-width="4" stroke-linecap="round" stroke-linejoin="round"/>')

    # 1 scanner: the crooked page goes in at the top
    x = X[0]
    put(f'<g transform="translate({x - 30} 100) rotate(7 39 54) scale(.86)">{scan(c)}</g>')
    put(f'<path d="M{x - 52} 178L{x - 38} 150H{x + 38}L{x + 52} 178z" fill="{c["device"]}" opacity=".55"/>')
    put(rect(x - 64, 176, 128, FLOOR - 176, c["device"], 7) + rect(x - 50, 222, 100, 7, c["desk"], 3))
    put(rect(x - 50, 190, 38, 18, c["wash"], 3) + f'<circle cx="{x + 28}" cy="199" r="5" fill="{c["green"]}"/><circle cx="{x + 44}" cy="199" r="5" fill="{c["mark"]}"/>')

    # 2 input folder
    x = X[1]
    put(folder(c, x, c["device"], f'<g transform="translate({x - 42} {FLOOR - 132}) rotate(-5 39 54)">{scan(c)}</g>'))

    # 3 processing: half of the page is done
    x, w, h = X[2], 132, 183
    left, top = x - w / 2, FLOOR - h - 2
    put(f'<clipPath id="page">{rect(0, 0, w, h, "#fff")}</clipPath><clipPath id="done"><path class="wipe" d="M{-w} 0H{w * .60:g}L{w * .40:g} {h}H{-w}z"/></clipPath>')
    put(f'<g transform="translate({left:g} {top:g})">{rect(3, 4, w, h, "#000000", 2, "opacity=\".14\"")}'
        f'<g clip-path="url(#page)"><g transform="scale({w / 78:.4f})">{scan(c)}</g></g>'
        f'<g clip-path="url(#done)"><g transform="scale({w / 78:.4f})">{clean(c)}</g></g>'
        f'<path class="wipe" d="M{w * .60:g} -9L{w * .40:g} {h + 0:g}" stroke="{c["blue"]}" stroke-width="4" stroke-linecap="round"/></g>')

    # 4 output folder
    x = X[3]
    put(folder(c, x, c["blue"], f'<g transform="translate({x - 39} {FLOOR - 136})">{clean(c)}</g>'))

    # 5 the archive: a shelf with binders, one page is found
    x = X[4]
    put(rect(x - 68, 96, 136, FLOOR - 96, c["panel"], 4, f'stroke="{c["line"]}" stroke-width="3"') + rect(x - 68, 177, 136, 4, c["line"]))
    tones = (c["green"], c["device"], c["blue"], c["green"], c["device"])
    for row, y in enumerate((104, 186)):
        for i in range(5):
            tone, bx = tones[(i + 2 * row) % 5], x - 62 + i * 25
            put(rect(bx, y, 22, 73, tone, 2) + rect(bx + 5, y + 12, 12, 20, c["mark"] if (row, i) == (1, 2) else c["sheet"], 1) + f'<circle cx="{bx + 11}" cy="{y + 56}" r="3.6" fill="{c["desk"]}"/>')

    # names of the stations
    for x, (name, note) in zip(X, t["stations"]):
        main = name == "OCR Hot Folder"
        put(f'<text x="{x}" y="{FLOOR + 36}" font-size="{27 if main else 24}" font-weight="700" fill="{c["blue"] if main else c["ink"]}">{name}</text>'
            f'<text x="{x}" y="{FLOOR + 60}" font-size="18" fill="{c["soft"]}">{note}</text>')

    # what happens in the middle
    top, h = 364, 138
    put(f'<path d="M{X[2] - 20} {top}L{X[2]} {top - 20}L{X[2] + 20} {top}z" fill="{c["panel"]}"/>' + rect(28, top - 1, 984, h, c["panel"], 8))
    for i, step in enumerate(t["steps"]):
        x = 28 + 82 + i * 164
        if i:
            put(f'<path d="M{x - 82 - 28} {top + 42}H{x - 82 + 28}" stroke="{c["line"]}" stroke-width="3"/>')
        put(f'<circle cx="{x}" cy="{top + 42}" r="22" fill="{c["blue"]}"/><text x="{x}" y="{top + 50}" font-size="23" font-weight="700" fill="{c["panel"]}">{i + 1}</text>')
        for j, line in enumerate(step.split("\n")):
            put(f'<text x="{x}" y="{top + 97 + 24 * j}" font-size="19" fill="{c["ink"]}">{line}</text>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1040 484" role="img" aria-labelledby="title desc" font-family="{FONT}" text-anchor="middle">'
            f'<title id="title">{t["title"]}</title><desc id="desc">{t["desc"]}</desc>' + STYLE + "\n".join(parts) + "</g></svg>\n")


for lang in TEXT:
    for name, colours in (("", LIGHT), ("-dark", DARK)):
        svg = draw(lang, colours)
        ElementTree.fromstring(svg)
        (HERE / f"workflow-{lang}{name}.svg").write_text(svg, encoding="utf-8", newline="\n")
print("4 pictures written")
