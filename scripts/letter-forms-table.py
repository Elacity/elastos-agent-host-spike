#!/usr/bin/env python3
"""Writes elastos/crates/elastos-server/src/letter_forms.txt from Python's Unicode data.

    python3 scripts/letter-forms-table.py > elastos/crates/elastos-server/src/letter_forms.txt
    python3 scripts/letter-forms-table.py --proof    the SHA-256 that letter_forms.rs tests
"""
import hashlib
import sys
import textwrap
import unicodedata as u

everything = [chr(c) for c in range(0x110000) if not 0xD800 <= c <= 0xDFFF]
hangul = range(0xAC00, 0xD7A4)
parts = {c: [int(x, 16) for x in u.decomposition(c).split()] for c in everything
         if u.decomposition(c) and not u.decomposition(c).startswith("<") and ord(c) not in hangul}


def table():
    tokens = []
    for c, to in parts.items():
        sign = "=" if len(to) == 1 or u.normalize("NFC", c) == c else "!"
        tokens.append(f"{ord(c):X}{sign}" + "+".join(f"{x:X}" for x in to))
    runs = []
    for c in everything:
        rank = u.combining(c)
        if rank and runs and runs[-1][1] == ord(c) - 1 and runs[-1][2] == rank:
            runs[-1][1] += 1
        elif rank:
            runs.append([ord(c), ord(c), rank])
    tokens += [f"{a:X}-{b:X}:{rank}" for a, b, rank in runs]
    print(f"# Unicode {u.unidata_version}, by scripts/letter-forms-table.py. A letter and its parts (! when they")
    print("# are not joined again), then the marks with the rank that orders them.")
    print(textwrap.fill(" ".join(tokens), 110, break_on_hyphens=False, break_long_words=False))


def proof():
    marks = [c for c in everything if u.combining(c)]
    text = "".join(c + "̧̣́" for c in parts) + "".join("â" + m + "̣" for m in marks)
    text += "".join(chr(0x1100 + i % 19) + chr(0x1161 + i % 21) + chr(0x11A7 + i % 28) + chr(0xAC00 + i) for i in range(11172))
    text += "".join(u.normalize("NFD", c) for c in parts)
    print(len(text), hashlib.sha256(u.normalize("NFC", text).encode()).hexdigest())


proof() if "--proof" in sys.argv else table()
