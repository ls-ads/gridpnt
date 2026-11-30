"""Regenerate tables.txt with Python's pinned Unicode 3.2 / RFC 3454 tables."""
from pathlib import Path
import stringprep as sp
from unicodedata import ucd_3_2_0 as ucd

prohibited = (sp.in_table_a1, sp.in_table_c21, sp.in_table_c22, sp.in_table_c3,
              sp.in_table_c4, sp.in_table_c5, sp.in_table_c6, sp.in_table_c7,
              sp.in_table_c8, sp.in_table_c9)
lines = []
previous = None
for code in range(0x110000):
    ch = chr(code)
    flags = (sp.in_table_b1(ch) | (sp.in_table_c12(ch) << 1)
             | (any(test(ch) for test in prohibited) << 2)
             | (sp.in_table_d1(ch) << 3) | (sp.in_table_d2(ch) << 4))
    prop = (flags, ucd.combining(ch))
    if prop != previous:
        lines.append(f"R {code:x} {flags:x} {prop[1]:x}")
        previous = prop
    # Hangul syllables decompose and compose algorithmically.
    if 0xAC00 <= code < 0xD7A4:
        continue
    norm = ucd.normalize("NFKD", ch)
    if norm != ch:
        lines.append(f"D {code:x} " + " ".join(f"{ord(c):x}" for c in norm))
    canonical = ucd.decomposition(ch).split()
    if len(canonical) == 2 and not canonical[0].startswith("<"):
        pair = "".join(chr(int(c, 16)) for c in canonical)
        if ucd.normalize("NFC", pair) == ch:
            lines.append(f"C {ord(pair[0]):x} {ord(pair[1]):x} {code:x}")
Path(__file__).with_name("tables.txt").write_text("\n".join(lines) + "\n", encoding="ascii")
