#!/usr/bin/env python3
# 生成书库和阅读测试用的小 EPUB（自制内容，可再分发）。
# 用法：python3 fixtures/make-epubs.py，输出到本文件旁边。需要 Pillow。
import io
import zipfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

BOOKS = [
    ("lantern-keeper", "The Lantern Keeper", "Mara Quill", (38, 70, 120)),
    ("small-hours", "Small Hours", "Ben Arlo", (196, 98, 45)),
    ("notes-on-rain", "Notes on Rain", "Ivy Chen", (60, 120, 80)),
]

CHAPTERS = [
    ("One", "The lamp was lit at dusk, as it had been every evening for a hundred years."),
    ("Two", "By morning the harbour was quiet again, and the keeper went home to sleep."),
]

ANONYMOUS_BODY = """Before the lamp.
<div class="lead" id="opening">
    T<span>HE LAMP<span> was lit.</span></span><p class="empty"/>
    <a href="#end">Along the shore.</a>
    <p>Inside the cottage.</p>
    <span class="block">Beyond the window.</span>
    And back again.
</div>
<section>At the harbour.
    <blockquote>Keep the light.<p>Watch the tide.</p>Until dawn.</blockquote>
    <ul><li>Pack <em>a lantern.</em><br class="block"/>Carry a match.</li></ul>
</section>
<div class="empty"> <span> </span> </div>
<span id="end">Home by morning.</span><p class="empty"></p>
"""

ANONYMOUS_CSS = """div.lead { text-align: center; color: #666; margin-top: 5%; }
.empty { margin-top: 100%; }
.block { display: block; }
"""


def cover(title, author, color):
    image = Image.new("RGB", (600, 900), color)
    draw = ImageDraw.Draw(image)
    font = ImageFont.load_default(size=56)
    small = ImageFont.load_default(size=36)
    draw.text((300, 360), title, fill="white", font=font, anchor="mm")
    draw.text((300, 700), author, fill="white", font=small, anchor="mm")
    data = io.BytesIO()
    image.save(data, "JPEG", quality=70)
    return data.getvalue()


def epub(slug, title, author, color, chapters, stylesheet, language):
    stylesheet_item = (
        '<item id="style" href="stylesheet.css" media-type="text/css"/>\n'
        if stylesheet else ""
    )
    stylesheet_link = '<link rel="stylesheet" href="stylesheet.css"/>' if stylesheet else ""
    manifest = "\n".join(
        f'<item id="ch{i}" href="ch{i}.xhtml" media-type="application/xhtml+xml"/>'
        for i in range(len(chapters))
    )
    spine = "\n".join(f'<itemref idref="ch{i}"/>' for i in range(len(chapters)))
    nav_items = "\n".join(
        f'<li><a href="ch{i}.xhtml">{heading}</a></li>' for i, (heading, _) in enumerate(chapters)
    )
    opf = f"""<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
<dc:identifier id="id">lectio-fixture-{slug}</dc:identifier>
<dc:title>{title}</dc:title>
<dc:creator>{author}</dc:creator>
<dc:language>{language}</dc:language>
<meta property="dcterms:modified">2026-12-05T00:00:00Z</meta>
</metadata>
<manifest>
<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
<item id="cover" href="cover.jpg" media-type="image/jpeg" properties="cover-image"/>
{stylesheet_item}{manifest}
</manifest>
<spine>
{spine}
</spine>
</package>
"""
    nav = f"""<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>{title}</title></head>
<body><nav epub:type="toc"><ol>
{nav_items}
</ol></nav></body></html>
"""
    container = """<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>
"""
    path = Path(__file__).with_name(f"{slug}.epub")
    with zipfile.ZipFile(path, "w") as archive:
        # 固定时间戳，重新生成的文件逐字节不变，书的 id（内容的 SHA-256）也就不变。
        def put(name, data, compression=zipfile.ZIP_DEFLATED):
            info = zipfile.ZipInfo(name, date_time=(2026, 12, 5, 0, 0, 0))
            info.compress_type = compression
            archive.writestr(info, data)

        # EPUB 规范（OCF 3.3 §4.3）：mimetype 必须是第一项且不压缩。
        put("mimetype", "application/epub+zip", zipfile.ZIP_STORED)
        put("META-INF/container.xml", container)
        put("OEBPS/content.opf", opf)
        put("OEBPS/nav.xhtml", nav)
        put("OEBPS/cover.jpg", cover(title, author, color))
        if stylesheet:
            put("OEBPS/stylesheet.css", stylesheet)
        for i, (heading, body) in enumerate(chapters):
            put(f"OEBPS/ch{i}.xhtml", f"""<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>{heading}</title>{stylesheet_link}</head>
<body>{body}</body></html>
""")


for book in BOOKS:
    epub(*book, [(heading, f"<h1>{heading}</h1><p>{text}</p>") for heading, text in CHAPTERS],
         "", "en")

epub("anonymous-blocks", "The Harbour Light", "Mara Quill", (38, 70, 120),
     [("The Harbour Light", ANONYMOUS_BODY)], ANONYMOUS_CSS, "en")

epub("undetermined-language", "A Light Across the Harbour", "Mara Quill", (52, 75, 94), [
    ("扉頁", "<p>燈塔守夜人的故事，獻給從海上回家的人，也獻給在岸邊等候的人。"
     "願天黑之後，港灣依然留著一盞明燈，照亮漁船回家的路。</p>"),
    ("Chapter I", '<h1>Chapter I</h1><p style="text-indent: 1em">'
     "At the café, the keeper watched a little boat turn towards the harbour. "
     "He fetched his coat and went down to the quay, where the fishermen were "
     "already tying their lines in the fading light.</p>"),
], "", "und")

window_chapters = []
for name, title, cargo in [
    ("Nora", "Out on the Breakwater", "a crate of spare lamps"),
    ("Ellis", "The Morning Ferry", "two sacks of letters"),
    ("Rina", "Back at the Quay", "a parcel wrapped in blue cloth"),
]:
    paragraphs = [
        f"{name} reached the harbour as the lamps along the quay came on. Out beyond the "
        "breakwater, the pilot boat was making a slow turn into the wind. Its green light "
        "appeared, vanished behind the swell, and appeared again.",
        f"She had come to collect {cargo}, but the harbour office was locked. The lock "
        "was cold and slick with spray. In the window, a note asked late visitors to wait "
        "by the steps, where they could be seen from the water.",
        "At the head of the steps there was a narrow bench. Someone had set a glass jar on "
        "it to catch rainwater. In the last light she could see a feather turning slowly "
        "inside the jar, as though the air were still moving down there.",
        f"‘That boat won't come in until the tide turns,’ said the watchman. {name} asked "
        "how long they would have to wait. He looked at the bright stripe of water running "
        "past the pilings and said they had time to put the kettle on.",
        "The office was warmer than she expected. It smelled of wet rope and orange peel. "
        "A map on the far wall showed the old pier, built where there was now open water. "
        "The watchman put a finger on the empty space and told her the pier's name.",
        f"{name} found her mother's handwriting in the harbour ledger. She knew it by the "
        "long stroke at the end of every name. The ink had faded where the sun reached the "
        "table, but there was enough of it left to read the date.",
        "A gull settled on the windowsill and peered into the room until the kettle began "
        "to whistle. Outside, the deckhand was already on the steps, shaking the water "
        "from his sleeves. He said they could unload before the rain set in again.",
        "They carried the last of the cargo up together. On the way back from the stairs, "
        "she stopped to listen. The tide had turned while they worked. There was no longer "
        "any sound of water against the pilings.",
    ]
    window_chapters.append((title, f"<h1>{title}</h1>" + "".join(
        f"<p>{paragraph}</p>" for paragraph in paragraphs * 3)))
epub("window-layout", "The Harbour Ledger", "Mara Quill", (43, 71, 92),
     window_chapters, "", "en")

epub("listening", "The Tide Chart", "Mara Quill", (30, 63, 83), [
    ("Cover", '<img src="cover.jpg" alt="The Tide Chart"/>'),
    ("The tide", '<h1>潮汐</h1><p>前言。讀3.14，Cafe\u0301好。</p>'
     '<figure><img src="cover.jpg" alt="The Tide Chart"/><p>圖注。</p></figure>'
     '<p>After “high tide.” Next dawn.</p>'),
    ("Long text", f'<p>{"a" * 239}e\u0301{"b" * 11}。</p>'),
], "", "zh")
