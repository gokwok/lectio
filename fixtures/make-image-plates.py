#!/usr/bin/env python3
"""Build the same redistributable raster test charts as EPUB, PalmDOC MOBI and PDF.

Run with python3 fixtures/make-image-plates.py and Pillow installed.
"""

import io
from pathlib import Path
from runpy import run_path
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile, ZipInfo
from zlib import compress

from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).parent
AUTHOR = "Mara Quill"
PLATES = [
    ("ORBIT", 1200, 1680, "#183958", "#7de0f2"),
    ("HORIZON", 1680, 640, "#502b2b", "#ffbd82"),
    ("TOWER", 960, 2160, "#2d2858", "#dac3ff"),
    ("SIGNAL", 1120, 1440, "#184e48", "#e8fca3"),
]
ORDER = [0, 1, 2, 0, 3]


def draw_plate(number, label, width, height, ground, ink):
    image = Image.new("RGB", (width, height), ground)
    draw = ImageDraw.Draw(image)
    for x in range(40, width, 40):
        draw.line((x, 0, x, height), fill="#58647a")
    for y in range(40, height, 40):
        draw.line((0, y, width, y), fill="#58647a")
    draw.rectangle((17, 17, width - 18, height - 18), outline=ink, width=3)
    for x, y, color, corner in [
        (17, 17, "#fb6d75", "TL"),
        (width - 77, 17, "#fbd97e", "TR"),
        (17, height - 77, "#76dfbf", "BL"),
        (width - 77, height - 77, "#84c7ff", "BR"),
    ]:
        draw.rectangle((x, y, x + 59, y + 59), fill=color)
        draw.text((x + 30, y + 30), corner, fill="#1a2028",
                  font=ImageFont.load_default(size=21), anchor="mm")

    title = ImageFont.load_default(size=76 if width > height else 100)
    small = ImageFont.load_default(size=29)
    draw.text((width / 2, 86), f"P{number:02d}  {label}", font=title, fill=ink, anchor="mt")
    draw.text((width / 2, 201), f"LECTIO IMAGE PLATES  /  {width} × {height}",
              font=small, fill=ink, anchor="mt")

    x, y = width / 2, height / 2 + 30
    if label == "ORBIT":
        for axis in (180, 240, 300, 360):
            draw.ellipse((x - axis, y - axis * 1.2, x + axis, y + axis * 1.2),
                         outline=ink, width=7)
        draw.ellipse((x - 112, y - 112, x + 112, y + 112), fill=ink)
    elif label == "HORIZON":
        for rise in range(-35, 66, 20):
            draw.line([(x - 550, y + rise + 55), (x - 290, y + rise - 34),
                       (x - 60, y + rise + 33), (x + 198, y + rise - 66),
                       (x + 550, y + rise + 53)], fill=ink, width=5, joint="curve")
    elif label == "TOWER":
        for span in range(42, 320, 42):
            draw.line([(x - span, y + 620), (x, y - 620 + span), (x + span, y + 620)],
                      fill=ink, width=8, joint="curve")
    else:
        for radius in range(90, 430, 65):
            draw.arc((x - radius, y - radius, x + radius, y + radius), 215, 325,
                     fill=ink, width=10)
        draw.ellipse((x - 52, y - 52, x + 52, y + 52), fill=ink)
    draw.line((x - 28, y, x + 28, y), fill="#ffecae", width=2)
    draw.line((x, y - 28, x, y + 28), fill="#ffecae", width=2)

    for i, stroke in enumerate((1, 2, 4, 8)):
        left = width // 2 - 254 + i * 132
        top = height - 150
        draw.rectangle((left, top, left + 111, top + 43), fill="#ffffff")
        for column in range(left, left + 112, 2 * stroke):
            draw.rectangle((column, top, column + stroke - 1, top + 43), fill="#10121a")
        draw.text((left + 55, top + 55), f"{stroke} px", font=small, fill=ink, anchor="mt")
    return image


def png(image):
    data = io.BytesIO()
    image.save(data, "PNG")
    return data.getvalue()


def make_epub(images):
    title = "Image Plates (EPUB)"
    xhtml = '<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">'
    chapter = []
    for index in ORDER:
        label, width, height, _, _ = PLATES[index]
        if index == 2:
            chapter.append(
                '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"'
                f' viewBox="0 0 {width} {height}"><title>{label}</title>'
                f'<image xlink:href="plate-{index}.png"'
                f' width="{width}" height="{height}"/></svg>'
            )
        elif index == 3:
            chapter.append(f'<img src="plates/signal.svg" alt="{label}"/>')
        else:
            chapter.append(f'<img src="plate-{index}.png" alt="{label}"/>')
    cover = ' properties="cover-image"'
    manifest = "".join(
        f'<item id="image-{i}" href="plate-{i}.png" media-type="image/png"'
        f'{cover if i == 0 else ""}/>' for i in range(len(images))
    )
    with ZipFile(HERE / "image-plates.epub", "w") as archive:
        def put(name, data, compression=ZIP_DEFLATED):
            info = ZipInfo(name, date_time=(2026, 12, 5, 0, 0, 0))
            archive.writestr(info, data, compress_type=compression)

        put("mimetype", "application/epub+zip", ZIP_STORED)
        put("META-INF/container.xml", """<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>""")
        put("OEBPS/content.opf", f"""<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
<dc:identifier id="id">lectio-fixture-image-plates</dc:identifier><dc:title>{title}</dc:title>
<dc:creator>{AUTHOR}</dc:creator><dc:language>en</dc:language>
<meta property="dcterms:modified">2026-12-05T00:00:00Z</meta></metadata>
<manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
<item id="opening" href="opening.xhtml" media-type="application/xhtml+xml" properties="svg"/>
<item id="signal-art" href="plates/signal.svg" media-type="image/svg+xml"/>
<item id="signal" href="signal.xhtml" media-type="application/xhtml+xml"/>{manifest}</manifest>
<spine><itemref idref="opening"/><itemref idref="signal"/></spine></package>""")
        put("OEBPS/nav.xhtml", f"""{xhtml}<head><title>{title}</title></head>
<body><nav epub:type="toc"><ol><li><a href="opening.xhtml">Opening plates</a></li>
<li><a href="signal.xhtml">Signal</a></li></ol></nav></body></html>""")
        put("OEBPS/opening.xhtml", f'{xhtml}<head><title>Opening plates</title></head>'
            f'<body>{"".join(chapter[:-1])}</body></html>')
        put("OEBPS/signal.xhtml", f'{xhtml}<head><title>Signal</title></head>'
            f'<body>{chapter[-1]}</body></html>')
        put("OEBPS/plates/signal.svg", '<svg xmlns="http://www.w3.org/2000/svg"'
            ' xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 1120 1440">'
            '<title>Signal</title><image width="1120" height="1440"'
            ' xlink:href="../plate-3.png"/></svg>')
        for i, data in enumerate(images):
            put(f"OEBPS/plate-{i}.png", data, ZIP_STORED)


def make_mobi(images):
    kindle = run_path(str(HERE / "make-kindle.py"))
    title = "Image Plates (MOBI)"
    tags = [f"<img recindex={index + 1:05}>" for index in ORDER]
    markup = (f"<html><head><title>{title}</title></head><body>"
              + "<mbp:pagebreak/>".join(tags) + "</body></html>").encode("ascii")
    starts = [markup.index(tags[0].encode())]
    delimiter = b"<mbp:pagebreak/>"
    start = starts[0]
    for _ in tags[1:]:
        start = markup.index(delimiter, start) + len(delimiter)
        starts.append(start)
    labels = [PLATES[index][0].title() for index in ORDER]
    toc = kindle["index"]([(1, 1), (3, 1), (4, 1)], [
        (str(i).encode(), {1: [start], 3: [i], 4: [0]}) for i, start in enumerate(starts)
    ], labels)
    record = kindle["header"](title, markup, 6, 2, 1,
                              {0x6c: 2, 0xf4: 2 + len(images)}, kindle["metadata"](title))
    records = [record, kindle["palm_doc"](markup), *images, *toc]
    (HERE / "image-plates.mobi").write_bytes(kindle["pdb"](title, records))


def make_pdf(images):
    pdf = run_path(str(HERE / "make-pdf.py"))
    kids = " ".join(f"{4 + i * 2} 0 R" for i in range(len(ORDER)))
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        f"<< /Type /Pages /Count {len(ORDER)} /Kids [{kids}] >>".encode(),
        f'<< /Title {pdf["pdf_string"]("Image Plates (PDF)")} /Author ({AUTHOR}) >>'.encode(),
    ]
    image_start = 4 + len(ORDER) * 2
    for i, index in enumerate(ORDER):
        width, height = images[index].size
        width, height = width // 2, height // 2
        objects.append(
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}]"
            f" /Resources << /XObject << /Plate {image_start + index} 0 R >> >>"
            f" /Contents {5 + i * 2} 0 R >>".encode()
        )
        content = f"q {width} 0 0 {height} 0 0 cm /Plate Do Q".encode()
        objects.append(f"<< /Length {len(content)} >>\nstream\n".encode() + content + b"\nendstream")
    for image in images:
        width, height = image.size
        data = compress(image.tobytes(), 9)
        objects.append(
            f"<< /Type /XObject /Subtype /Image /Width {width} /Height {height}"
            f" /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode"
            f" /Length {len(data)} >>\nstream\n".encode() + data + b"\nendstream"
        )
    (HERE / "image-plates.pdf").write_bytes(pdf["assemble"](objects))


if __name__ == "__main__":
    plates = [draw_plate(i, *plate) for i, plate in enumerate(PLATES, 1)]
    bitmaps = [png(plate) for plate in plates]
    make_epub(bitmaps)
    make_mobi(bitmaps)
    make_pdf(plates)
