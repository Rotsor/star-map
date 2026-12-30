"""Makes assets/fonts/cjk_subset_names.ttf from Noto Sans SC (SIL OFL) at Google Fonts. It has the Chinese characters in
src/i18n/names.tsv and in the names of Greek letters and constellations that assets/fonts/cjk_subset.ttf lacks.

    python tools/star-names/font.py
"""

import re
import struct
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "assets/fonts/cjk_subset_names.ttf"


def characters(font):
    """The code points that a TrueType font has."""
    u16 = lambda o: struct.unpack(">H", font[o:o + 2])[0]
    u32 = lambda o: struct.unpack(">I", font[o:o + 4])[0]
    cmap = next(u32(20 + i * 16) for i in range(u16(4)) if font[12 + i * 16:16 + i * 16] == b"cmap")
    found = set()
    for i in range(u16(cmap + 2)):
        o = cmap + u32(cmap + 8 + i * 8)
        if u16(o) == 4:
            n = u16(o + 6)
            ends = [(u16(o + 16 + n + k), u16(o + 14 + k)) for k in range(0, n, 2)]
            found.update(c for a, b in ends if a != 0xFFFF for c in range(a, b + 1))
        elif u16(o) == 12:
            found.update(c for g in range(u32(o + 12)) for c in range(u32(o + 16 + g * 12), u32(o + 20 + g * 12) + 1))
    return found


def get(url):
    # An old browser gets TrueType files.
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "Mozilla/4.0"}), timeout=60) as r:
        return r.read()


def main():
    texts = [(ROOT / "src/i18n" / f).read_text(encoding="utf8") for f in ("names.tsv", "names.rs", "table_astro.rs")]
    needed = {ord(c) for text in texts for c in text if 0x2E80 <= ord(c) <= 0x9FFF}
    needed -= characters((ROOT / "assets/fonts/cjk_subset.ttf").read_bytes())
    text = urllib.parse.quote("".join(map(chr, sorted(needed))))
    css = get(f"https://fonts.googleapis.com/css2?family=Noto+Sans+SC&text={text}").decode()
    font = get(re.search(r"url\(([^)]+)\)", css)[1])
    missing = needed - characters(font)
    assert not missing, f"the font lacks {''.join(map(chr, missing))}"
    OUT.write_bytes(font)
    print(f"{len(needed)} characters, {len(font)} bytes")


if __name__ == "__main__":
    main()
