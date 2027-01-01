"""Makes src/sky/coverage.tsv: where the photos of space telescopes are, from the coverage maps of CDS.

    python tools/photos/coverage.py

Each line is one photo, or several that touch each other: the layer, right ascension, declination and the radius of a
circle around it, all in degrees. Those wider than `WIDEST` are many photos next to each other. They become many small
circles instead, with "part" at the end of the line, and one for each nebula of src/places.tsv inside. The map only asks for tiles within these circles, and marks them as
places with photos, except for parts.
"""
import math
import struct
import urllib.request
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CDS = "https://alasky.cds.unistra.fr/"
# The ids are those in src/sky/layers.rs.
LAYERS = {
    "hubble": "HST-outreach/CDS_P_HST_EPO",
    "webb": "JWST-outreach/CDS_P_JWST_EPO",
    "euclid": "Euclid/ERO/CDS_P_Euclid_ERO_color",
    "rubin": "Rubin/CDS_P_Rubin_FirstLook",
    "andromeda": "PHAT/color",
    "eso": "ESO-outreach/CDS_P_ESO_EPO",
}
# Cells of about 1.7 arc minutes. Photos that are closer than that count as one.
ORDER = 11
WIDEST = 5
# Cells of 3.7 degrees.
PART_ORDER = 4


def uniq_cells(fits):
    """Cells (order, number) of a coverage map in the format that the standard MOC 1.1 calls NUNIQ."""
    cards, at, header_no = {}, 0, 0
    while True:
        block = fits[at:at + 2880]
        at += 2880
        for i in range(0, 2880, 80):
            card = block[i:i + 80].decode("ascii", "replace")
            if card[8:10] == "= ":
                cards[card[:8].strip()] = card[10:].split("/")[0].strip().strip("'").strip()
        if any(block[i:i + 8] == b"END     " for i in range(0, 2880, 80)):
            header_no += 1
            if header_no == 2:
                break
            cards = {}
    assert cards.get("ORDERING", "NUNIQ") == "NUNIQ", cards
    size, count = int(cards["NAXIS1"]), int(cards["NAXIS2"])
    form = {4: ">%di", 8: ">%dq"}[size]
    for uniq in struct.unpack(form % count, fits[at:at + size * count]):
        order = (uniq.bit_length() - 3) // 2
        yield order, uniq - (4 << (2 * order))


def center(order, number):
    """Unit vector of the middle of a cell, by the numbers of the HEALPix paper."""
    face, inside = number >> (2 * order), number & ((1 << (2 * order)) - 1)
    x = sum(((inside >> (2 * i)) & 1) << i for i in range(order))
    y = sum(((inside >> (2 * i + 1)) & 1) << i for i in range(order))
    side = 1 << order
    fx, fy = (x + 0.5) / side, (y + 0.5) / side
    ring = [2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4][face] - fx - fy
    if ring < 1:
        near, z = ring, 1 - ring * ring / 3
    elif ring > 3:
        near, z = 4 - ring, (4 - ring) ** 2 / 3 - 1
    else:
        near, z = 1, (2 - ring) * 2 / 3
    phi = math.pi / 4 * ([1, 3, 5, 7, 0, 2, 4, 6, 1, 3, 5, 7][face] * near + fx - fy) / near
    s = math.sqrt(max(0.0, 1 - z * z))
    return s * math.cos(phi), s * math.sin(phi), z


def circle(group):
    """Around these places, as (ra, dec, radius) in degrees."""
    # The middle of the box around it, so that a dense corner does not pull it away.
    mean = [sum(p[k] for p in group) / len(group) for k in range(3)]
    for _ in range(60):
        far = max(group, key=lambda p: math.dist(p, mean))
        mean = [m + (f - m) * 0.05 for m, f in zip(mean, far)]
    norm = math.hypot(*mean)
    mean = [m / norm for m in mean]
    radius = max(math.dist(p, mean) for p in group) + 0.75 * math.radians(58.6 / (1 << ORDER))
    ra = math.degrees(math.atan2(mean[1], mean[0])) % 360
    return ra, math.degrees(math.asin(mean[2])), math.degrees(2 * math.asin(min(1, radius / 2)))


def nebulae():
    """(ra, dec, radius) in degrees"""
    for line in (ROOT / "src/places.tsv").read_text(encoding="utf-8").splitlines():
        parts = line.split("\t")
        if parts[0] == "N":
            ra, dec, distance, radius = map(float, parts[3:7])
            yield ra, dec, max(math.degrees(radius / distance), 0.2)


def photos(cells):
    """Groups of cells that touch, as (ra, dec, radius, is_part) in degrees."""
    numbers = set()
    for order, number in cells:
        if order >= ORDER:
            numbers.add(number >> (2 * (order - ORDER)))
        else:
            first = number << (2 * (ORDER - order))
            numbers.update(range(first, first + (1 << (2 * (ORDER - order)))))
    numbers = sorted(numbers)
    places = [center(ORDER, n) for n in numbers]
    width = math.radians(58.6 / (1 << ORDER))
    reach = 1.6 * width
    grid = defaultdict(list)
    cell_of = lambda p: tuple(math.floor(v / reach) for v in p)
    for i, p in enumerate(places):
        grid[cell_of(p)].append(i)
    left, groups = set(range(len(places))), []
    while left:
        todo, group = [left.pop()], []
        while todo:
            i = todo.pop()
            group.append(i)
            a, b, c = cell_of(places[i])
            for dx in (-1, 0, 1):
                for dy in (-1, 0, 1):
                    for dz in (-1, 0, 1):
                        for j in grid.get((a + dx, b + dy, c + dz), ()):
                            if j in left and math.dist(places[i], places[j]) < reach:
                                left.remove(j)
                                todo.append(j)
        whole = circle([places[i] for i in group])
        if whole[2] <= WIDEST:
            groups.append((*whole, False))
            continue
        pieces = defaultdict(list)
        for i in group:
            pieces[numbers[i] >> (2 * (ORDER - PART_ORDER))].append(places[i])
        groups += [(*circle(piece), True) for piece in pieces.values()]
        for ra, dec, radius in nebulae():
            a, d = math.radians(ra), math.radians(dec)
            at = (math.cos(d) * math.cos(a), math.cos(d) * math.sin(a), math.sin(d))
            if any(math.dist(at, places[i]) < width for i in group):
                groups.append((ra, dec, radius, False))
    return sorted(groups)


def load(path):
    request = urllib.request.Request(f"{CDS}{path}/Moc.fits", headers={"User-Agent": "star-map-tools"})
    with urllib.request.urlopen(request, timeout=60) as answer:
        return answer.read()


def main():
    with ThreadPoolExecutor() as pool:
        files = dict(zip(LAYERS, pool.map(load, LAYERS.values())))
    lines = []
    for layer, fits in files.items():
        found = photos(uniq_cells(fits))
        print(f"{layer}: {len(found)} photos, radius up to {max(r for _, _, r, _ in found):.2f}°")
        lines += [f"{layer}\t{ra:.4f}\t{dec:.4f}\t{radius:.4f}" + "\tpart" * is_part for ra, dec, radius, is_part in found]
    out = ROOT / "src/sky/coverage.tsv"
    out.parent.mkdir(exist_ok=True)
    out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
