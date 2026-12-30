"""Collects the names of stars and which star of Gaia DR4 each belongs to. See docs/star-names.md.

    python tools/star-names/build.py <folder for downloads> <list to write>

Downloads that are already in the folder are used again. The app then makes its files from the list:

    roman-star-map --export-star-names <folder with DR4 files> <list> web
"""

import csv
import html.parser
import io
import json
import re
import sys
import time
import urllib.parse
import urllib.request
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

# A mirror. The original is https://simbad.cds.unistra.fr/simbad/sim-tap/sync.
SIMBAD = "https://simbad.idia.ac.za/simbad/sim-tap/sync"
ESA = "https://gea.esac.esa.int/tap-server/tap/async"
IAU = "https://exopla.net/star-names/modern-iau-star-names/"
AGENT = {"User-Agent": "star-map-names/1.0"}
# ESA stops a query after 60 s. This many take about 10 s.
BATCH = 5000
# Kinds of identifiers in SIMBAD: file name and beginning.
KINDS = {
    "name": "NAME %", "bayer": "* %", "var": "V* %", "hr": "HR %", "hip": "HIP %", "hdall": "HD %", "gj": "GJ %",
    "wolf": "Wolf %", "ross": "Ross %", "lhs": "LHS %", "kepler": "Kepler-%", "k2": "K2-%", "wasp": "WASP-%",
    "hatp": "HAT-P-%", "trappist": "TRAPPIST-%", "toi": "TOI-%",
}
OTHER = ["gj", "wolf", "ross", "lhs", "kepler", "k2", "wasp", "hatp", "trappist", "toi"]
GREEK = dict(zip(
    "alf bet gam del eps zet eta tet iot kap lam mu nu ksi omi pi rho sig tau ups phi chi psi ome".split(),
    "αβγδεζηθικλμνξοπρστυφχψω"))


def request(url, data=None, headers=None, tries=4, wants_address=False):
    """The answer, or the address that it came from after all redirects."""
    for left in reversed(range(tries)):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, data, AGENT | (headers or {})), timeout=100) as r:
                return r.geturl() if wants_address else r.read()
        except OSError:
            if not left:
                raise
            time.sleep(5)


def kept(path, get):
    """The file, after a download if it is not there."""
    if not path.exists():
        data = get()
        part = path.with_suffix(".part")
        part.write_bytes(data)
        part.replace(path)
        print("downloaded", path.name, len(data))
    return path


def rows(path):
    with open(path, encoding="utf8", newline="") as f:
        return list(csv.reader(f))[1:]


def simbad(folder, name, query):
    def get():
        form = {"REQUEST": "doQuery", "LANG": "ADQL", "FORMAT": "csv", "MAXREC": 2000000, "QUERY": query}
        data = request(SIMBAD, urllib.parse.urlencode(form).encode())
        if data.lstrip().startswith(b"<"):
            raise SystemExit(f"SIMBAD did not answer the query for {name}: {data[:300]}")
        return data
    return rows(kept(folder / f"{name}.csv", get))


def ask_esa(ids):
    """The stars of DR4 that ESA lists as possibly the same as these of DR3."""
    cells = "\n".join(f"<TR><TD>{i}</TD></TR>" for i in ids)
    table = ('<?xml version="1.0"?><VOTABLE version="1.3" xmlns="http://www.ivoa.net/xml/VOTable/v1.3"><RESOURCE><TABLE>'
             f'<FIELD name="dr3" datatype="long"/><DATA><TABLEDATA>\n{cells}\n</TABLEDATA></DATA></TABLE></RESOURCE></VOTABLE>\n')
    form = {
        "REQUEST": "doQuery", "LANG": "ADQL", "FORMAT": "csv", "PHASE": "RUN", "MAXREC": "3000000", "UPLOAD": "t,param:up",
        "QUERY": "SELECT n.dr3_source_id, n.source_id, n.magnitude_difference, n.angular_distance, n.probable_match "
                 "FROM tap_upload.t AS u JOIN gaiadr4.dr3_neighbourhood AS n ON n.dr3_source_id=u.dr3",
    }
    mark = uuid.uuid4().hex
    body = io.StringIO()
    for key, value in form.items():
        body.write(f'--{mark}\r\nContent-Disposition: form-data; name="{key}"\r\n\r\n{value}\r\n')
    body.write(f'--{mark}\r\nContent-Disposition: form-data; name="up"; filename="up.vot"\r\n')
    body.write(f"Content-Type: application/x-votable+xml\r\n\r\n{table}\r\n--{mark}--\r\n")
    kind = {"Content-Type": f"multipart/form-data; boundary={mark}"}
    for _ in range(3):
        # The answer leads to the job.
        url = request(ESA, body.getvalue().encode(), kind, wants_address=True)
        while (phase := request(f"{url}/phase").decode().strip()) in ("PENDING", "QUEUED", "EXECUTING"):
            time.sleep(2)
        if phase == "COMPLETED":
            data = request(f"{url}/results/result")
            if data.startswith(b"dr3_source_id"):
                return data
    raise SystemExit(f"ESA did not finish a query: {phase}")


def bridge(folder, ids, part="bridge_part"):
    """The ID in DR4 of each of these stars of DR3 that is still there."""
    ids = sorted(ids)
    batches = [(folder / f"{part}{n:03}.csv", ids[i:i + BATCH]) for n, i in enumerate(range(0, len(ids), BATCH))]
    with ThreadPoolExecutor(3) as pool:
        files = list(pool.map(lambda b: kept(b[0], lambda: ask_esa(b[1])), batches))
    best = {}
    for old, new, mag, distance, probable in (r for f in files for r in rows(f)):
        if probable == "true":
            # A few have two. The one that is nearest and most similar counts, with 0.1 mag like 100 mas.
            badness = abs(float(mag or 1)) + float(distance) / 1000
            best[int(old)] = min(best.get(int(old), (1e9, 0)), (badness, int(new)))
    return {old: new for old, (_, new) in best.items()}


def host_name(planet):
    """The name of a star in a survey, from the one of its planet: `HATS-10` for `HATS-10b`, `TOI-3622` for `TOI-3622.01`."""
    m = re.fullmatch(r"((?:CoRoT|EPIC|HATS|HAT-P|K2|KELT|KOI|Kepler|MASCARA|NGTS|Qatar|TOI|TrES|WASP|WTS|XO)[- ]\d+)[A-C]?(?:\.\d+| ?[a-j])?",
                     " ".join(planet.split()))
    return m and m[1]


class Tables(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.tables, self.cell = [], None

    def handle_starttag(self, tag, _):
        if tag == "table":
            self.tables.append([])
        elif tag == "tr" and self.tables:
            self.tables[-1].append([])
        elif tag in ("td", "th") and self.tables and self.tables[-1]:
            self.cell = []

    def handle_endtag(self, tag):
        if tag in ("td", "th") and self.cell is not None:
            self.tables[-1][-1].append(" ".join("".join(self.cell).split()))
            self.cell = None

    def handle_data(self, data):
        if self.cell is not None:
            self.cell.append(data)


def iau(folder):
    page = Tables()
    page.feed(kept(folder / "iau.html", lambda: request(IAU)).read_text(encoding="utf8"))
    head, *table = max(page.tables, key=len)
    return [dict(zip(head, r)) for r in table if len(r) == len(head) and r[0] and r[0] != head[0]]


def star_name(text):
    """A name from `* ` in SIMBAD the way it is usually written, with its rank, or None for planets."""
    m = re.fullmatch(r"([A-Za-z]+\.?|\d+)(\d\d)? ([A-Z][A-Za-z]{2})(?: ([A-Z]{1,2}\d?))?", " ".join(text[1:].split()))
    if not m:
        return None
    first, number, constellation, part = m.groups()
    letter = GREEK.get(first.rstrip("."), first)
    number = str(int(number)).translate(str.maketrans("0123456789", "⁰¹²³⁴⁵⁶⁷⁸⁹")) if number else ""
    rank = "c" if first.isdigit() else "b"
    return rank, " ".join(filter(None, [letter + number, constellation, part]))


def main():
    folder, out = Path(sys.argv[1]), Path(sys.argv[2])
    folder.mkdir(parents=True, exist_ok=True)
    same = "LEFT JOIN ident g ON c.oidref=g.oidref AND g.id LIKE 'Gaia DR3 %'"
    found = {
        kind: simbad(folder, f"f_{kind}", f"SELECT c.oidref, c.id, g.id AS g FROM ident c {same} WHERE c.id LIKE '{like}'")
        for kind, like in KINDS.items()
    }
    # Each object of SIMBAD, with its star of DR3.
    dr3 = {int(r[0]): int(r[2].split()[-1]) for table in found.values() for r in table if r[2]}
    dr4 = bridge(folder, set(dr3.values()))
    # Stars with planets, many of which SIMBAD only lists by names of other catalogs.
    query = ("SELECT h.parent, i.id, g.id AS g FROM h_link h JOIN basic b ON b.oid=h.child JOIN ident i ON i.oidref=h.child "
             "JOIN ident g ON g.oidref=h.parent AND g.id LIKE 'Gaia DR3 %' WHERE b.otype IN ('Pl','Pl?')")
    hosts = [(int(oid), host_name(name), int(g.split()[-1])) for oid, name, g in simbad(folder, "planets", query) if host_name(name)]
    more = {oid: star for oid, _, star in hosts if oid not in dr3}
    dr4 |= bridge(folder, set(more.values()) - set(dr3.values()), "bridge_hosts")
    dr3 |= more
    print(f"{len(dr3)} objects with a star of DR3, {len(set(dr3.values()) & dr4.keys())} of these stars are in DR4")

    # Where bright stars are that DR3 lacks, or whose ID is that of a component.
    places = {}
    for kind in ("hip", "hr", "bayer", "name"):
        query = ("SELECT DISTINCT b.oid, b.ra, b.dec, b.pmra, b.pmdec, v.flux AS v FROM basic b JOIN ident c ON b.oid=c.oidref "
                 f"LEFT JOIN flux v ON v.oidref=b.oid AND v.filter='V' WHERE c.id LIKE '{KINDS[kind]}'")
        for oid, ra, dec, pmra, pmdec, v in simbad(folder, f"p_{kind}", query):
            if ra and dec:
                places[int(oid)] = [float(x) if x else None for x in (ra, dec, pmra, pmdec, v)]

    names, numbers = {}, {}
    def add(oid, rank, name):
        names.setdefault(oid, {}).setdefault(name, rank)

    hips = {}
    for kind, prefix in ((k, p) for k, p in (("hdall", "HD"), ("hip", "HIP"), ("hr", "HR"))):
        for oid, text, _ in found[kind]:
            text = " ".join(text.split())
            if m := re.fullmatch(rf"{prefix} (\d+)", text):
                numbers.setdefault(int(oid), {}).setdefault(prefix, int(m[1]))
                if prefix == "HIP":
                    hips[int(m[1])] = int(oid)
            elif re.fullmatch(rf"{prefix} \d+[A-Z]+", text):
                add(int(oid), "f", text)
    by_text = {}
    for oid, text, _ in found["name"]:
        text = " ".join(text.split())[5:]
        by_text.setdefault(text.lower(), int(oid))
        # "Barnard's Star", but not "Haro 6-10S".
        is_plain = re.fullmatch(r"[A-Z][a-z]+(['’ -][A-Za-z]?[a-z]*)*( [A-C])?", text)
        add(int(oid), "d" if is_plain else "g", text)
    for oid, text, _ in found["bayer"]:
        if name := star_name(text):
            add(int(oid), *name)
    for oid, text, _ in found["var"]:
        # Stars with a Greek letter are variables under the same name.
        if m := re.fullmatch(r"V\* ([A-Z]{1,2}|V\d+) ([A-Z][A-Za-z]{2})( [A-Z]+)?", " ".join(text.split())):
            add(int(oid), "e", f"{m[1]} {m[2]}{m[3] or ''}")
    for kind in OTHER:
        for oid, text, _ in found[kind]:
            # The only star of its survey that everybody knows.
            add(int(oid), "d" if kind == "trappist" else "f", " ".join(text.split()))

    for oid, name, _ in hosts:
        # Those of candidates are numbers that few people know.
        add(oid, "g" if name.startswith(("KOI", "EPIC")) else "f", name)

    lacks = []
    mags = {}
    official = iau(folder)
    # Planet hosts are often only known by the name of a survey. SIMBAD puts some in another way.
    designations = {r["proper names"]: r["Designation"].removesuffix(" Parent Star") for r in official}
    asked = ", ".join(f"'{d}'" for d in sorted(set(designations.values())) if re.fullmatch(r"[\w+. -]{4,}", d))
    query = f"SELECT oidref, id FROM ident WHERE id IN ({asked})"
    by_designation = {" ".join(text.split()): int(oid) for oid, text in simbad(folder, "designations", query)}
    for oid, text, g in (r for kind in OTHER for r in found[kind]):
        # `WASP-19b` and `HAT-P-3b` are planets, and their star can be listed as `WASP-19A`.
        by_designation.setdefault(" ".join(text.split()).removesuffix("A"), int(oid))
    for row in official:
        name = row["proper names"]
        spellings = [row["Simbad spelling"].lower().removeprefix("name "), name.lower()]
        oids = [by_text[s] for s in spellings if s in by_text]
        hip = re.match(r"\d+", row["HIP"])
        if hip and int(hip[0]) in hips:
            oids.append(hips[int(hip[0])])
        if designations[name] in by_designation:
            oids.append(by_designation[designations[name]])
        # SIMBAD can have the name at a whole system, and the star of Gaia at a component.
        oid = next((o for o in oids if dr3.get(o) in dr4), oids[0] if oids else None)
        if oid is None:
            lacks.append(name)
            continue
        names.setdefault(oid, {})[name] = "a"
        if re.fullmatch(r"-?\d+(\.\d+)?", row["mag"]):
            mags[oid] = float(row["mag"])
    print(f"{len(lacks)} names of the IAU are of objects that SIMBAD does not list by them: {', '.join(lacks)}")

    lines = [line.split(",") for line in Path("science/src/bright_stars.csv").read_text(encoding="utf8").splitlines()[2:]]
    only_hipparcos = {int(cells[1]) for cells in lines if not cells[0]}
    counts = {"G": 0, "H": 0, "P": 0}
    unplaced = 0
    with open(out, "w", encoding="utf8", newline="\n") as f:
        for oid in sorted(names.keys() | numbers.keys()):
            mine, number = names.get(oid, {}), numbers.get(oid, {})
            if number.get("HIP") in only_hipparcos:
                key = f"H{number['HIP']}"
            elif dr3.get(oid) in dr4:
                key = f"G{dr4[dr3[oid]]}"
            else:
                ra, dec, pmra, pmdec, v = places.get(oid, [None] * 5)
                v = mags.get(oid) if v is None else v
                # Only bright ones can be told from their neighbors. Clusters and nebulae only have names in words.
                is_star = number or set(mine.values()) & set("abc")
                if not is_star or ra is None or v is None or v > 10:
                    unplaced += 1
                    continue
                key = f"P{ra} {dec} {pmra or 0} {pmdec or 0} {v}"
            counts[key[0]] += 1
            text = "|".join(rank + name for name, rank in sorted(mine.items(), key=lambda n: (n[1], len(n[0]), n[0])))
            f.write("\t".join([key, text, *(str(number.get(n, 0)) for n in ("HD", "HIP", "HR"))]) + "\n")
    print(f"wrote {counts}, left out {unplaced} that are no single stars of Gaia")


if __name__ == "__main__":
    main()
