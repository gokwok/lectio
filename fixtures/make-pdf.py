#!/usr/bin/env python3
"""Build Lectio's small, redistributable PDF fixture with the Python standard library."""

from pathlib import Path


def pdf_string(text):
    return "(" + text.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)") + ")"


def text(x, y, size, font, label):
    return f"BT /{font} {size} Tf {x} {y} Td {pdf_string(label)} Tj ET"


def page_content(number, width, height, heading, paragraph):
    ink = "0.055 0.18 0.22"
    tide = "0.015 0.33 0.36"
    inset = 29
    top = height - inset
    horizon = 98 if width > height else 155
    commands = [
        f"0.97 0.96 0.91 rg 0 0 {width} {height} re f",
        f"{tide} rg",
        text(inset, top - 9, 10, "Mono", "COASTAL OBSERVATORY  /  FIELD NOTES"),
        f"{tide} RG 0.6 w {inset} {top - 23} m {width - inset} {top - 23} l S",
        f"{ink} rg",
        text(inset, top - 68, 32, "Bold", heading),
    ]
    for index, line in enumerate(paragraph):
        commands.append(text(inset, top - 96 - 16 * index, 11, "Body", line))
    for index in range(5):
        x = inset + index * (width - 2 * inset) / 4
        commands += [
            f"0.80 0.84 0.79 RG 0.4 w {x:.2f} {horizon - 23} m {x:.2f} {horizon + 58} l S",
            f"{tide} rg",
            text(round(x) - 5, horizon - 38, 7, "Mono", f"{index * 25:02d}"),
        ]
    commands += [
        f"{tide} RG 1.3 w {inset} {horizon} m",
        f"{width * 0.24:.2f} {horizon + 21} {width * 0.30:.2f} {horizon + 56} "
        f"{width * 0.49:.2f} {horizon + 32} c",
        f"{width * 0.65:.2f} {horizon + 10} {width * 0.77:.2f} {horizon - 12} "
        f"{width - inset} {horizon + 18} c S",
        f"{ink} rg",
        text(inset, 25, 9, "Mono", "LINA CHEN" if number == 1 else "TIDELINE ATLAS"),
        text(width - 47, 25, 10, "Mono", f"{number:02d}"),
    ]
    return "\n".join(commands).encode("ascii")


def build():
    pages = [
        (420, 600, "Tideline Atlas", ["A short notebook for observing the shoreline.",
                                   "Six plates follow a single walk from dunes to harbor."]),
        (420, 600, "Dune Marker", ["Pick one fixed marker before you start the survey.",
                                  "The grass line moves with the wind. The post does not."]),
        (420, 600, "Foam Line", ["Trace the edge of each wave without chasing it.",
                                "Three observations show how the water is moving."]),
        (630, 360, "Across the Inlet", ["A wide plate makes room for both banks of the inlet.",
                                       "Draw a continuous transect between the outer markers."]),
        (420, 600, "Harbor Light", ["Use the lamp on the breakwater to fix the eastern bearing.",
                                   "Record the reflection separately from the light itself."]),
        (420, 600, "Return Notes", ["Compare the last mark with the first.",
                                   "Bring the notebook back on the next falling tide."]),
    ]
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R /Outlines 7 0 R"
        b" /Names << /Dests << /Names [(inlet) << /D [18 0 R /Fit] >>] >> >> >>",
        b"<< /Type /Pages /Count 6 /Kids [12 0 R 14 0 R 16 0 R 18 0 R 20 0 R 22 0 R]"
        b" /Resources << /Font << /Body 4 0 R /Bold 5 0 R /Mono 6 0 R >> >> >>",
        b"<< /Title (Tideline Atlas) /Author (Lina Chen) >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
        b"<< /Type /Outlines /First 8 0 R /Last 11 0 R /Count 4 >>",
        b"<< /Title (The shoreline) /Parent 7 0 R /Next 10 0 R /First 9 0 R /Last 9 0 R"
        b" /Count 1 /Dest [12 0 R /Fit] >>",
        b"<< /Title (Foam line) /Parent 8 0 R /Dest [16 0 R /Fit] >>",
        b"<< /Title (Across the inlet) /Parent 7 0 R /Prev 8 0 R /Next 11 0 R"
        b" /A << /S /GoTo /D (inlet) >> >>",
        b"<< /Title (Return notes) /Parent 7 0 R /Prev 10 0 R /Dest [22 0 R /Fit] >>",
    ]
    for number, (width, height, heading, paragraph) in enumerate(pages, start=1):
        content = page_content(number, width, height, heading, paragraph)
        objects.append(
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}]"
            f" /Contents {len(objects) + 2} 0 R >>".encode("ascii")
        )
        objects.append(f"<< /Length {len(content)} >>\nstream\n".encode("ascii")
                       + content + b"\nendstream")
    return assemble(objects)


def assemble(objects):
    pdf = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
    offsets = []
    for number, obj in enumerate(objects, start=1):
        offsets.append(len(pdf))
        pdf += f"{number} 0 obj\n".encode("ascii") + obj + b"\nendobj\n"
    xref = len(pdf)
    size = len(objects) + 1
    pdf += f"xref\n0 {size}\n0000000000 65535 f \n".encode("ascii")
    pdf += b"".join(f"{offset:010} 00000 n \n".encode("ascii") for offset in offsets)
    pdf += f"trailer\n<< /Size {size} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode("ascii")
    return pdf


if __name__ == "__main__":
    Path(__file__).with_name("tideline-atlas.pdf").write_bytes(build())
