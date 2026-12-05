#!/usr/bin/env python3
# 自制 MOBI/AZW3 样本。用法：python3 fixtures/make-kindle.py（需要 Pillow）。
from io import BytesIO
from pathlib import Path
from struct import pack, pack_into

from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).parent
LEGACY_TITLE = "The Ferry at Dusk"
KF8_TITLE = "The Glass Orchard"
AUTHOR = "Mara Quill"


def cover(title, base, accent):
    image = Image.new("RGB", (480, 720), base)
    draw = ImageDraw.Draw(image)
    draw.rectangle((24, 24, 455, 695), outline=accent, width=2)
    draw.ellipse((179, 82, 301, 204), fill=accent)
    for y in range(224, 290, 13):
        draw.line((80 + (y % 22), y, 400 - (y % 22), y), fill=accent, width=2)
    title_font = ImageFont.load_default(size=54)
    for i, line in enumerate(title.split("|")):
        draw.text((240, 371 + i * 65), line, font=title_font, fill="#fff8e7", anchor="mm")
    draw.text((240, 616), AUTHOR, font=ImageFont.load_default(size=28),
              fill="#fff8e7", anchor="mm")
    stream = BytesIO()
    image.save(stream, "JPEG", quality=85)
    return stream.getvalue()


def varint(value):
    tail = bytes([(value & 0x7f) | 0x80])
    value >>= 7
    while value:
        tail = bytes([value & 0x7f]) + tail
        value >>= 7
    return tail


def index(descriptors, rows, strings=(), *, string_tag=3):
    text_record = b""
    string_offsets = []
    for text in strings:
        value = text.encode()
        string_offsets.append(len(text_record))
        text_record += varint(len(value)) + value

    header_size = 192
    tagx = b"TAGX" + pack(">II", 12 + 4 * (len(descriptors) + 1), 1)
    tagx += b"".join(bytes([tag, width, 1 << i, 0]) for i, (tag, width) in enumerate(descriptors))
    tagx += bytes([0, 0, 0, 1])
    meta = bytearray(header_size)
    pack_into(">4s13I", meta, 0, b"INDX", header_size, 0, 2, 0, header_size + len(tagx),
              1, 65001, 0xffffffff, len(rows), 0, 0, 0, int(bool(strings)))
    entries = bytearray(header_size)
    offsets = []
    for key, fields in rows:
        offsets.append(len(entries))
        control = 0
        encoded = b""
        for i, (tag, width) in enumerate(descriptors):
            if tag in fields:
                control |= 1 << i
                values = fields[tag]
                assert len(values) == width
                encoded += b"".join(varint(string_offsets[x] if tag == string_tag else x) for x in values)
        entries += bytes([len(key)]) + key + bytes([control]) + encoded
    idxt = len(entries)
    entries += b"IDXT" + b"".join(pack(">H", offset) for offset in offsets)
    pack_into(">4s6I", entries, 0, b"INDX", header_size, 0, 0, 0, idxt, len(rows))
    return [bytes(meta) + tagx, bytes(entries)] + ([text_record] if strings else [])


def palm_doc(data):
    compressed = bytearray()
    i = 0
    while i < len(data):
        back = b""
        for length in range(min(10, len(data) - i), 2, -1):
            at = data.rfind(data[i:i + length], max(0, i - 2047), i)
            if at >= 0:
                back = pack(">H", 0x8000 | ((i - at) << 3) | (length - 3))
                break
        if back:
            compressed += back
            i += length
        elif i + 1 < len(data) and data[i] == 32 and 64 <= data[i + 1] < 128:
            compressed.append(data[i + 1] ^ 128)
            i += 2
        elif 9 <= data[i] < 128 or data[i] == 0:
            compressed.append(data[i])
            i += 1
        else:
            compressed += bytes([1, data[i]])
            i += 1
    return bytes(compressed)


def huff_cdic(phrase):
    prefix = pack(">I", (255 << 8) | 0x80 | 8) * 256
    huff = b"HUFF" + pack(">5I", 24, 24, 24 + len(prefix), 0, 0) + prefix
    huff += b"\0" * (32 * 8)
    dictionary = [(phrase, False)] + [(bytes([code]), True) for code in range(254, -1, -1)]
    pages = []
    for start in (0, 128):
        directory = bytearray()
        payload = bytearray()
        for text, literal in dictionary[start:start + 128]:
            directory += pack(">H", 256 + len(payload))
            payload += pack(">H", (0x8000 if literal else 0) | len(text)) + text
        pages.append(b"CDIC" + pack(">III", 16, 256, 7) + directory + payload)
    return [huff, *pages]


def header(title, raw, version, compression, text_count, fields, metadata, encrypted=0, encoding=65001):
    header_size = 264 if version == 8 else 232
    data = bytearray(16 + header_size)
    title = title.encode()
    exth = b"".join(pack(">II", kind, len(value) + 8) + value for kind, value in metadata)
    exth = b"EXTH" + pack(">II", len(exth) + 12, len(metadata)) + exth
    exth += b"\0" * (-len(exth) % 4)
    pack_into(">HHIHHHH", data, 0, compression, 0, len(raw), text_count, 4096, encrypted, 0)
    pack_into(">4s5I", data, 16, b"MOBI", header_size, 2, encoding, 0x1234abcd, version)
    pack_into(">III", data, 0x54, len(data) + len(exth), len(title), 0x0409)
    for offset in (0x28, 0x2c, 0x6c, 0xa8, 0xac, 0xf4, 0xf8, 0xfc, 0x104):
        if offset + 4 <= len(data):
            pack_into(">I", data, offset, 0xffffffff)
    for offset, value in {0x68: version, 0x80: 0x40, **fields}.items():
        pack_into(">I", data, offset, value)
    return bytes(data) + exth + title + b"\0"


def metadata(title):
    return [(100, AUTHOR.encode()), (503, title.encode()), (524, b"en-US"), (201, pack(">I", 0))]


def pdb(title, records):
    data = bytearray(78)
    name = title.encode()[:31]
    data[:len(name)] = name
    data[60:68] = b"BOOKMOBI"
    pack_into(">IH", data, 68, len(records) + 1, 0)
    pack_into(">H", data, 76, len(records))
    offset = 78 + 8 * len(records) + 2
    for i, record in enumerate(records):
        data += pack(">II", offset, i + 1)
        offset += len(record)
    return bytes(data) + b"\0\0" + b"".join(records)


def legacy(art, encrypted=0, combo=False, windows=False):
    markup = (
        '<html><head><title>The Ferry at Dusk</title></head><body>'
        '<h1>The Last Crossing</h1>'
        '<p>At dusk the ferry waited at the bottom of the stone steps. Ada could see each lamp '
        'light along the quay, one after another, until the whole harbour glittered.'
        '<p>She had one passenger left, an old man with a parcel wrapped in blue cloth. '
        'He asked her to leave it at the house beyond the cove.'
        '<p><a filepos="0000000000">Go to The Quiet Cove</a></p>'
        '<mbp:pagebreak/><h1>The Quiet Cove</h1>'
        '<p>The cove was empty when Ada arrived. She tied the ferry to a ring in the low wall '
        'and set the parcel on the driest stone.</p><img recindex=00001>'
        '<p>From the little house came the sound of someone singing.</p></body></html>'
    )
    if windows:
        markup = markup.replace("the ferry waited", "Ada’s ferry waited")
    markup = markup.encode("cp1252" if windows else "utf-8")
    second = markup.index(b"<h1>The Quiet Cove")
    markup = markup.replace(b"0000000000", f"{second:010}".encode())
    toc = index([(1, 1), (3, 1), (4, 1)], [
        (b"0", {1: [markup.index(b"<h1>")], 3: [0], 4: [0]}),
        (b"1", {1: [second], 3: [1], 4: [0]}),
    ], ["The Last Crossing", "The Quiet Cove"])
    middle = len(markup) // 2
    # 0x02 advertises the trailer, 0x01 the multibyte overlap. The trailer is last.
    chunks = [palm_doc(raw) + b"\0\0\x82" for raw in (markup[:middle], markup[middle:])]
    extra = [(121, pack(">I", 4 + len(toc)))] if combo else []
    record = header(LEGACY_TITLE, markup, 6, 2, len(chunks),
                    {0x6c: 3, 0xf0: 3, 0xf4: 4}, metadata(LEGACY_TITLE) + extra, encrypted, encoding=1252 if windows else 65001)
    return [record, *chunks, art, *toc]


def kf8(art, shared=False):
    phrase = b"In the glass orchard, rain sounded like rice falling into a wooden bowl."
    paragraphs = [
        b"<h1>Under Glass</h1><p>" + phrase + b" Elin waited under the oldest pear tree, "
        b"watching the glass above her cloud and clear.</p>",
        b'<p>She found a narrow piece of paper threaded through a branch. It was a map of the orchard '
        b'as it had been before the roof went up.</p><p><a href="kindle:pos:fid:0002:off:0000000000">'
        b"Go to Winter Pears</a></p>",
        b'<h1>Winter Pears</h1><p class="center">By morning the orchard smelled of wet earth.</p>'
        b'<img src="kindle:embed:0001?mime=image/jpeg" alt="A sun above a row of trees"/>'
        b"<p>Elin folded the map and put it in the pocket of her coat.</p>",
    ]
    skeleton = (b'<html><head><title>The Glass Orchard</title>'
                b'<link rel="stylesheet" href="kindle:flow:0001?mime=text/css"/>'
                b'</head><body><div class="chapter"></div></body></html>')
    insertion = skeleton.index(b"</div>")
    second_start = len(skeleton) + len(paragraphs[0]) + len(paragraphs[1])
    body = skeleton + paragraphs[0] + paragraphs[1] + skeleton + paragraphs[2]
    css = b'.center { text-align: center; } .chapter { background-image: url(kindle:embed:0001?mime=image/jpeg); }'
    raw = body + css
    fdst = b"FDST" + pack(">6I", 12, 2, 0, len(body), len(body), len(raw))
    skel = index([(1, 1), (6, 2)], [
        (b"SKEL000", {1: [2], 6: [0, len(skeleton)]}),
        (b"SKEL001", {1: [1], 6: [second_start, len(skeleton)]}),
    ])
    frag = index([(2, 1), (3, 1), (4, 1), (6, 2)], [
        (str(position).encode(), {2: [0], 3: [part], 4: [i], 6: [relative, len(paragraphs[i])]})
        for i, (position, part, relative) in enumerate([
            (insertion, 0, 0), (insertion + len(paragraphs[0]), 0, len(paragraphs[0])),
            (second_start + insertion, 1, 0),
        ])
    ], ["aid"], string_tag=2)
    nav = index([(1, 1), (3, 1), (4, 1), (6, 2), (21, 1), (22, 1), (23, 1)], [
        (b"0", {1: [insertion], 3: [0], 4: [0], 6: [0, 0], 22: [1], 23: [1]}),
        (b"1", {1: [second_start + insertion], 3: [1], 4: [1], 6: [2, 0], 21: [0]}),
    ], ["Under Glass", "Winter Pears"])
    codes = huff_cdic(phrase)
    resources = [] if shared else [art]
    fields = {0x6c: 2, 0xc0: 2 + len(resources), 0xc4: 2}
    fields[0x70] = fields[0xc0] + 1
    fields[0x74] = len(codes)
    fields[0xfc] = fields[0x70] + len(codes)
    fields[0xf8] = fields[0xfc] + len(skel)
    fields[0xf4] = fields[0xf8] + len(frag)
    record = header(KF8_TITLE, raw, 8, 0x4448, 1, fields, metadata(KF8_TITLE))
    return [record, raw.replace(phrase, b"\xff"), *resources, fdst, *codes, *skel, *frag, *nav]


def main():
    dusk = cover("The Ferry|at Dusk", "#16354c", "#eda673")
    glass = cover("The Glass|Orchard", "#27483e", "#b2cb93")
    (HERE / "kindle-legacy.mobi").write_bytes(pdb(LEGACY_TITLE, legacy(dusk)))
    (HERE / "kindle-legacy.azw").write_bytes(pdb(LEGACY_TITLE, legacy(dusk, windows=True)))
    (HERE / "kindle-orchard.azw3").write_bytes(pdb(KF8_TITLE, kf8(glass)))
    (HERE / "kindle-combo.mobi").write_bytes(pdb(KF8_TITLE, [
        *legacy(glass, combo=True), b"BOUNDARY", *kf8(glass, shared=True),
    ]))
    (HERE / "kindle-protected.mobi").write_bytes(pdb(LEGACY_TITLE, legacy(dusk, encrypted=2)))


if __name__ == "__main__":
    main()
