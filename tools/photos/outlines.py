"""Makes src/sky/outlines.tsv: outline and resolution of each picture in the photos of ESO, Hubble and Webb.

    python tools/photos/outlines.py

CDS has enlarged all pictures of a tile set to the same finest level, which says nothing about how sharp they are. But it
lists which pictures are at each place, with their corners ("HpxFinder"). Their sizes in pixels come from the first bytes of
the original files. Each line is one picture: the layer, right ascension and declination of its middle, width and height
in degrees on a flat map around it, the direction of its width from east to north in degrees, and arc seconds per pixel.
"""
import json
import math
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor

from coverage import CDS, LAYERS, ROOT, load, uniq_cells

# Where the originals are, and the level of the cells that the list is read at. Webb only has the finest.
SOURCES = {
    "eso": ("https://cdn.eso.org/images/large/", 3),
    "hubble": ("https://cdn.esahubble.org/archives/images/large/", 3),
    "webb": ("https://cdn.esawebb.org/archives/images/large/", 14),
}
# One cell of the finest level is read for each of these, which are smaller than any picture of Webb.
SAMPLE_ORDER = 12


def fetch(url, most=None):
    """`None` if there is no such file."""
    headers = {"User-Agent": "star-map-tools"} | ({"Range": f"bytes=0-{most - 1}"} if most else {})
    for attempt in range(5):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=40) as answer:
                return answer.read(most)
        except urllib.error.HTTPError as e:
            if e.code == 404:
                return None
            problem = e
        except OSError as e:
            problem = e
        time.sleep(2 ** attempt)
    raise problem


def cells_to_read(cells, order):
    if order <= 3:
        return {n >> (2 * (o - order)) if o >= order else n << (2 * (order - o)) for o, n in cells}
    chosen = {}
    for o, n in cells:
        if o < SAMPLE_ORDER:
            first, count = n << (2 * (SAMPLE_ORDER - o)), 1 << (2 * (SAMPLE_ORDER - o))
            chosen |= {k: k << (2 * (order - SAMPLE_ORDER)) for k in range(first, first + count)}
        else:
            chosen[n >> (2 * (o - SAMPLE_ORDER))] = n << (2 * (order - o))
    return set(chosen.values())


def jpeg_size(data):
    at = 2
    while at + 9 < len(data) and data[at] == 0xFF:
        kind = data[at + 1]
        if 0xC0 <= kind <= 0xCF and kind not in (0xC4, 0xC8, 0xCC):
            return int.from_bytes(data[at + 7:at + 9], "big"), int.from_bytes(data[at + 5:at + 7], "big")
        at += 2 + int.from_bytes(data[at + 2:at + 4], "big")
    return None


def outline(corners):
    """Middle, width, height and direction of four corners, in degrees."""
    places = []
    for ra, dec in corners:
        a, d = math.radians(ra), math.radians(dec)
        places.append((math.cos(d) * math.cos(a), math.cos(d) * math.sin(a), math.sin(d)))
    # The diagonals cross in the middle, whatever the picture is turned by.
    middle = [sum(p[k] for p in places) for k in range(3)]
    norm = math.hypot(*middle)
    middle = [m / norm for m in middle]
    a, d = math.atan2(middle[1], middle[0]), math.asin(middle[2])
    east = (-math.sin(a), math.cos(a), 0)
    north = (-math.sin(d) * math.cos(a), -math.sin(d) * math.sin(a), math.cos(d))
    dot = lambda p, q: sum(x * y for x, y in zip(p, q))
    flat = [(dot(p, east) / dot(p, middle), dot(p, north) / dot(p, middle)) for p in places]
    width, height = (0.5 * (math.dist(flat[i], flat[i + 1]) + math.dist(flat[i + 2], flat[(i + 3) % 4])) for i in (0, 1))
    turn = math.atan2(flat[1][1] - flat[0][1], flat[1][0] - flat[0][0])
    return math.degrees(a) % 360, math.degrees(d), math.degrees(width), math.degrees(height), math.degrees(turn) % 180


def pictures(layer):
    """The corners of all pictures of a layer, by their names."""
    _, order = SOURCES[layer]
    found = {}
    urls = [f"{CDS}{LAYERS[layer]}/HpxFinder/Norder{order}/Dir{n // 10000 * 10000}/Npix{n}"
            for n in sorted(cells_to_read(list(uniq_cells(load(LAYERS[layer]))), order))]
    with ThreadPoolExecutor(8) as pool:
        for text in pool.map(fetch, urls):
            for line in (text or b"").decode("utf-8", "replace").splitlines():
                if line.strip().startswith("{"):
                    picture = json.loads(line)
                    numbers = [float(v) for v in picture["stc"].split()[2:]]
                    found[picture["name"]] = list(zip(numbers[::2], numbers[1::2]))
    return found


def outlines(layer):
    corners_of = pictures(layer)
    originals, _ = SOURCES[layer]
    with ThreadPoolExecutor(8) as pool:
        def size(name):
            # The size can be behind a large preview.
            return next((s for most in (1 << 16, 1 << 20) if (s := jpeg_size(fetch(f"{originals}{name}.jpg", most) or b""))), None)
        sizes = dict(zip(corners_of, pool.map(size, corners_of)))
    lines = []
    for name, corners in sorted(corners_of.items()):
        if not sizes[name] or len(corners) != 4:
            print(f"{layer}: nothing known about {name}")
            continue
        ra, dec, width, height, turn = outline(corners)
        pixel = 3600 * math.sqrt(width * height / (sizes[name][0] * sizes[name][1]))
        # Pictures of black holes are far too small to see here.
        if max(width, height) * 3600 > 1:
            lines.append(f"{layer}\t{ra:.4f}\t{dec:.4f}\t{width:.4f}\t{height:.4f}\t{turn:.1f}\t{pixel:.3g}")
    print(f"{layer}: {len(lines)} of {len(corners_of)} pictures", flush=True)
    return lines


if __name__ == "__main__":
    with ThreadPoolExecutor() as layers:
        found = [line for lines in layers.map(outlines, SOURCES) for line in lines]
    (ROOT / "src/sky/outlines.tsv").write_text("\n".join(found) + "\n", encoding="utf-8", newline="\n")
