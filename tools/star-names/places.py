"""Makes src/places.tsv: clusters, nebulae, galaxies and constellations. See docs/star-names.md.

    python tools/star-names/places.py <folder for downloads>

Downloads that are already in the folder are used again. Each line has these columns:

    kind        O open cluster, G globular cluster, N nebula, X galaxy or cluster of galaxies, C constellation,
                = something that src/gaia3d.rs already lists, which only gets its other names and brightness
    name        for `=`, the ID there
    others      other names, divided by |
    ra, dec     in degrees
    distance    in parsecs, 0 for constellations
    radius      in parsecs, for constellations in degrees
    magnitude   absolute, dimmed by the dust that is between it and the Sun
    figure      lines of a constellation, divided by ; with "ra dec distance" of stars divided by ,
"""

import json
import math
import re
import statistics
import sys
import urllib.parse
from pathlib import Path

from build import kept, request, simbad

VIZIER = "https://vizier.cfa.harvard.edu/viz-bin/asu-tsv?-source=J/A%2BA/686/A42/clusters&-out.max=unlimited&-out="
COLUMNS = "Name,AllNames,Type,CST,N,RA_ICRS,DE_ICRS,r50pc,rtpc,dist50,CMDCl50,logAge50,AV50,MassTot"
GLOBULAR = "https://people.smp.uq.edu.au/HolgerBaumgardt/globular/combined_table.txt"
FIGURES = "https://raw.githubusercontent.com/ofrohn/d3-celestial/master/data/"

# Clusters that src/gaia3d.rs lists, by their ID there.
LISTED = {
    "m7": "NGC_6475", "pleiades": "Melotte_22", "hyades": "Melotte_25", "m6": "NGC_6405", "beehive_m44": "NGC_2632",
    "coma_mel111": "Melotte_111", "ic2602": "IC_2602", "alpha_persei": "Melotte_20", "ngc2516": "NGC_2516", "double_cluster": "NGC_869",
}
# Other names of the rest that it lists.
LISTED_NAMES = {
    "orion_m42": "M 42|NGC 1976|Great Orion Nebula", "lagoon_m8": "M 8|NGC 6523|NGC 6530", "carina_ngc3372": "Eta Carinae Nebula|Caldwell 92",
    "helix_nebula": "Caldwell 63|Eye of God", "ring_nebula": "M 57|NGC 6720", "north_america_neb": "Caldwell 20|SH 2-117",
    "rosette_nebula": "Caldwell 49|SH 2-275", "galactic_center": "Sgr A*|Sagittarius A*|Milky Way", "solar_system": "Earth|Home",
}
# Names that people know, by the number that comes first.
COMMON = {
    "M 2": "", "M 4": "", "M 5": "Rose Cluster", "M 11": "Wild Duck Cluster", "M 13": "Hercules Cluster", "M 15": "Great Pegasus Cluster",
    "M 16": "", "M 22": "Sagittarius Cluster", "M 25": "", "M 35": "Shoe-Buckle Cluster", "M 36": "Pinwheel Cluster",
    "M 37": "Salt and Pepper Cluster", "M 38": "Starfish Cluster", "M 41": "Little Beehive Cluster", "M 47": "", "M 67": "Golden Eye Cluster",
    "M 93": "Critter Cluster", "M 103": "", "NGC 104": "47 Tucanae", "NGC 5139": "Omega Centauri", "NGC 4755": "Jewel Box",
    "NGC 457": "Owl Cluster", "NGC 7789": "Caroline's Rose", "NGC 3532": "Wishing Well Cluster", "NGC 6231": "Northern Jewel Box",
    "NGC 2264": "Christmas Tree Cluster", "NGC 2362": "Tau Canis Majoris Cluster", "NGC 3766": "Pearl Cluster", "IC 4665": "Summer Beehive",
    "NGC 2301": "Hagrid's Dragon", "NGC 6633": "Tweedledum Cluster", "IC 4756": "Graff's Cluster", "NGC 3293": "Gem Cluster",
    "NGC 663": "Lawnmower Cluster", "IC 2391": "Omicron Velorum Cluster", "NGC 2419": "Intergalactic Wanderer", "NGC 884": "χ Persei Cluster",
    "NGC 1502": "Kemble's Cascade Cluster", "NGC 6530": "Lagoon Cluster", "NGC 6611": "Eagle Cluster", "NGC 2244": "Rosette Cluster",
    "IC 1805": "Heart Cluster", "IC 1848": "Soul Cluster", "Collinder 399": "Coathanger", "NGC 6752": "Great Peacock Cluster",
}
# Name, identifier in SIMBAD, other names, diameter in arcminutes, and the cluster at whose distance it is, or `=` and a
# usual distance in parsecs. Without either, it is the middle one of all distances in SIMBAD.
NEBULAE = """
Crab Nebula|M 1|NGC 1952|7|
Eagle Nebula|M 16|Pillars of Creation|35|NGC_6611
Sagittarius Star Cloud|M 24|IC 4715|90|=3000
Omega Nebula|M 17|Swan Nebula|30|
Trifid Nebula|M 20|NGC 6514|28|
Dumbbell Nebula|M 27|NGC 6853|8|
De Mairan's Nebula|M 43|NGC 1982|20|=412
Little Dumbbell Nebula|M 76|NGC 650|2.7|
Casper Nebula|M 78|NGC 2068|8|=412
Owl Nebula|M 97|NGC 3587|3.4|
Horsehead Nebula|Barnard 33|IC 434|8|=412
Flame Nebula|NGC 2024|Orion B|30|=412
Barnard's Loop|SH 2-276|Orion Loop|600|=412
Running Man Nebula|NGC 1977|NGC 1973, NGC 1975|40|=412
Witch Head Nebula|IC 2118|NGC 1909|180|
California Nebula|NGC 1499|SH 2-220|150|=400
Heart Nebula|IC 1805|SH 2-190|150|IC_1805
Soul Nebula|IC 1848|SH 2-199, Westerhout 5|120|IC_1848
Pacman Nebula|NGC 281|SH 2-184|35|IC_1590
Bubble Nebula|NGC 7635|SH 2-162|15|
Cave Nebula|SH 2-155|Caldwell 9|50|
Elephant's Trunk Nebula|IC 1396|SH 2-131|170|IC_1396
Iris Nebula|NGC 7023|Caldwell 4|18|=340
Wizard Nebula|NGC 7380|SH 2-142|25|NGC_7380
Cocoon Nebula|IC 5146|SH 2-125|12|IC_5146
Pelican Nebula|IC 5070|IC 5067|60|=795
Crescent Nebula|NGC 6888|Caldwell 27, SH 2-105|18|
Veil Nebula|SH 2-103|Cygnus Loop, NGC 6960, NGC 6992, Witch's Broom|180|=725
Sadr Region|IC 1318|Butterfly Nebula in Cygnus, Gamma Cygni Nebula|200|=1200
Tulip Nebula|SH 2-101||16|=2000
Cat's Eye Nebula|NGC 6543|Caldwell 6|0.4|
Blinking Planetary|NGC 6826|Caldwell 15|0.5|
Blue Snowball Nebula|NGC 7662|Caldwell 22|0.6|
Saturn Nebula|NGC 7009|Caldwell 55|0.7|
Eskimo Nebula|NGC 2392|Clown Face Nebula|0.8|
Ghost of Jupiter|NGC 3242|Caldwell 59|0.7|
Southern Ring Nebula|NGC 3132|Eight-Burst Nebula|1.2|
Bug Nebula|NGC 6302|Butterfly Nebula, Caldwell 69|3|
Little Ghost Nebula|NGC 6369||0.6|
Red Spider Nebula|NGC 6537||1.5|
Little Gem Nebula|NGC 6818||0.5|
Skull Nebula|NGC 246|Caldwell 56|4|
Medusa Nebula|SH 2-274|Abell 21|10|
Hourglass Nebula|NAME Engraved Hourglass Nebula|MyCn 18|0.4|=2400
Ant Nebula|PN Mz 3|Menzel 3|0.8|
Jellyfish Nebula|IC 443|SH 2-248|45|
Monkey Head Nebula|NGC 2174|SH 2-252|40|NGC_2175
Cone Nebula|NGC 2264|Fox Fur Nebula, SH 2-273|20|NGC_2264
Hubble's Variable Nebula|NGC 2261|Caldwell 46|2|NGC_2264
Seagull Nebula|IC 2177|SH 2-296|120|=1150
Thor's Helmet|NGC 2359|SH 2-298|10|=4500
Flaming Star Nebula|IC 405|SH 2-229, Caldwell 31|30|=390
Tadpoles Nebula|IC 410|SH 2-236|40|NGC_1893
Lambda Orionis Nebula|SH 2-264|Angelfish Nebula, Meissa Ring|360|=400
Simeis 147|SH 2-240|Spaghetti Nebula|180|=1300
Gum Nebula|NAME GUM Nebula|Gum 12|2160|=450
Vela Supernova Remnant|NAME Vela SNR|Vela XYZ, Pencil Nebula, NGC 2736|480|=287
Running Chicken Nebula|IC 2944|Lambda Centauri Nebula|75|
Statue of Liberty Nebula|NGC 3576|Gum 38|40|
Coalsack|NAME Coalsack|Southern Coalsack, Caldwell 99|350|=180
Dragons of Ara|NGC 6188|Rim Nebula|20|NGC_6193
Cat's Paw Nebula|NGC 6334|SH 2-8|40|
Lobster Nebula|NGC 6357|War and Peace Nebula, SH 2-11|50|NGC_6357
Prawn Nebula|IC 4628|Gum 56|90|
Rho Ophiuchi Cloud|NAME rho Oph Nebula|IC 4604, Rho Ophiuchi Nebula|270|=139
Pipe Nebula|NAME Pipe Nebula|Barnard 78, Barnard 59|300|=150
Taurus Molecular Cloud|TMC-1|TMC-1|900|=140
Snake Nebula|Barnard 72|Barnard 72|6|=150
Blue Horsehead Nebula|IC 4592||150|=139
Corona Australis Nebula|NGC 6729|NGC 6726, NGC 6727|30|=150
Homunculus Nebula|NAME Homunculus Nebula|Eta Carinae Nebula|0.3|=2350
Boomerang Nebula|NAME Boomerang Nebula||1.4|=1500
Egg Nebula|NAME Egg Nebula|CRL 2688|0.5|=1000
Red Rectangle|NAME Red Rectangle|HD 44179|0.7|=710
Retina Nebula|IC 4406||1.7|
Spirograph Nebula|IC 418||0.2|
Blue Planetary|NGC 3918|The Southerner|0.3|
Stingray Nebula|NAME Stingray Nebula|Hen 3-1357|0.05|=1300
Rotten Egg Nebula|NAME Calabash Nebula|Calabash Nebula, OH 231.8+4.2|1.4|=1500
"""
# Name, identifier in SIMBAD, other names, diameter in arcminutes, distance in kiloparsecs, and `V`.
GALAXIES = """
Andromeda Galaxy|M 31|NGC 224|190|765|3.4
Triangulum Galaxy|M 33|NGC 598|70|840|5.7
Large Magellanic Cloud|NAME LMC|LMC|650|49.6|0.4
Small Magellanic Cloud|NAME SMC|SMC, NGC 292|320|62.4|2.2
Tarantula Nebula|NGC 2070|30 Doradus, NGC 2070, Caldwell 103|40|49.6|8
Bode's Galaxy|M 81|NGC 3031|27|3630|6.9
Cigar Galaxy|M 82|NGC 3034|11|3530|8.4
Whirlpool Galaxy|M 51|NGC 5194|11|8580|8.4
Pinwheel Galaxy|M 101|NGC 5457|29|6700|7.9
Sombrero Galaxy|M 104|NGC 4594|9|9550|8
Black Eye Galaxy|M 64|NGC 4826|10|5300|8.5
Sunflower Galaxy|M 63|NGC 5055|13|8990|8.6
Southern Pinwheel Galaxy|M 83|NGC 5236|13|4660|7.5
Virgo A|M 87|NGC 4486|8|16400|8.6
Phantom Galaxy|M 74|NGC 628|10|9770|9.4
Cetus A|M 77|NGC 1068|7|14000|8.9
Cat's Eye Galaxy|M 94|NGC 4736|11|4660|8.2
Triangulum's Needle|NGC 4565|Needle Galaxy, Caldwell 38|16|12700|10.4
Sculptor Galaxy|NGC 253|Silver Coin Galaxy, Caldwell 65|27|3500|7.1
Centaurus A|NGC 5128|Caldwell 77|26|3800|6.8
Hidden Galaxy|IC 342|Caldwell 5|21|3300|8.4
Silver Sliver Galaxy|NGC 891|Caldwell 23|13|9100|9.9
Fireworks Galaxy|NGC 6946|Caldwell 12|11|7720|8.9
Barnard's Galaxy|NGC 6822|Caldwell 57|15|500|9.3
Whale Galaxy|NGC 4631|Caldwell 32|15|7350|9.2
Great Barred Spiral Galaxy|NGC 1365||11|18100|10.3
Fornax A|NGC 1316||12|20800|9.4
Antennae Galaxies|NGC 4038|NGC 4039, Caldwell 60, Caldwell 61|5|22000|10.5
Deer Lick Galaxy|NGC 7331|Caldwell 30|10|14700|10.4
Hamburger Galaxy|NGC 3628|Sarah's Galaxy, Leo Triplet|15|10500|10.2
Cartwheel Galaxy|ESO 350-40||1.1|150000|15.2
Stephan's Quintet|HCG 92|NGC 7317, NGC 7318, NGC 7319, NGC 7320|3|85000|13
Virgo Cluster|NAME Virgo Cluster|Markarian's Chain|480|16500|8
Fornax Cluster|ACO S 373|Abell S373|180|19000|9
Perseus Cluster|ACO 426|Abell 426, NGC 1275|60|72000|11.9
Coma Cluster|ACO 1656|Abell 1656|100|99000|11.5
Abell 2390|ACO 2390||6|900000|16
Bullet Cluster|NAME Bullet Cluster|1E 0657-56|5|1100000|17
Hubble Ultra Deep Field|NAME HUDF|HUDF|3|3000000|25
"""


def tight(name):
    """`M13` for `M 13`, as on most maps."""
    return re.sub(r"^M (\d)", r"M\1", name)


def spaced(name):
    return " ".join(name.replace("_", " ").split())


def look(seen, distance):
    """The absolute magnitude of something that is this bright from here."""
    return seen - 5 * math.log10(distance) + 5


def median_distance(rows, oid):
    scale = {"pc": 1, "kpc": 1e3, "Mpc": 1e6}
    all_ = [float(d) * scale[u.strip()] for o, d, u in rows if o == oid and d and float(d) > 0 and u.strip() in scale]
    return statistics.median(all_) if all_ else None


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    out, lines = Path("src/places.tsv"), []

    def write(kind, name, others, ra=0, dec=0, distance=0, radius=0, magnitude=99, figure=""):
        others = "|".join(dict.fromkeys(o for o in others if o and o != name))
        numbers = [f"{ra:.4f}", f"{dec:.4f}", f"{distance:.4g}", f"{radius:.3g}", f"{magnitude:.1f}"]
        lines.append("\t".join([kind, name, others, *numbers, figure]))

    # Numbers in the Messier catalog, by those in others.
    query = ("SELECT i.oidref, i.id, b.otype, b.ra, b.dec, b.galdim_majaxis, v.flux FROM ident i JOIN basic b ON b.oid=i.oidref "
             "LEFT JOIN flux v ON v.oidref=b.oid AND v.filter='V' WHERE i.oidref IN (SELECT oidref FROM ident WHERE id LIKE 'M %') "
             "AND (i.id LIKE 'M %' OR i.id LIKE 'NGC %' OR i.id LIKE 'IC %' OR i.id LIKE 'Cl Melotte %')")
    objects = {}
    for oid, name, *facts in simbad(folder, "messier", query):
        objects.setdefault(oid, (set(), facts))[0].add(spaced(name).removeprefix("Cl "))
    messier = {}
    for ids, facts in objects.values():
        for m in (i for i in ids if re.fullmatch(r"M \d+", i)):
            messier[m] = (ids - {m}, facts)
    by_other = {i: m for m, (ids, _) in messier.items() for i in ids}
    done = set()

    def title(names):
        """The best name of a cluster: a common one with its number, or the number alone."""
        number = next((by_other[n] for n in names if n in by_other), names[0])
        done.add(number)
        common = next((COMMON[n] for n in [number, *names] if COMMON.get(n)), None)
        return (f"{common} ({tight(number)})" if common else tight(number)), [number if common else "", *names]

    # Open clusters, with their mass and age, from which their brightness follows.
    table = kept(folder / "clusters.tsv", lambda: request(VIZIER + COLUMNS)).read_text(encoding="utf8").splitlines()
    table = [[c.strip() for c in line.split("\t")] for line in table if line.strip() and not line.startswith("#")]
    clusters = [dict(zip(table[0], row)) for row in table[3:]]
    is_known = re.compile(r"(NGC|IC|Melotte|Collinder|Trumpler|Stock|Tr|Pismis|Markarian)_\d+")
    def is_good(c):
        if c["Type"] == "o" and is_known.fullmatch(c["Name"]):
            return True
        return c["Type"] in "om" and float(c["CST"]) >= 5 and float(c["CMDCl50"] or 0) >= 0.5
    table = kept(folder / "globular.txt", lambda: request(GLOBULAR)).read_text(encoding="utf8").splitlines()
    globular = [c for c in (line.split() for line in table if not line.startswith("#")) if len(c) >= 19]
    # The catalog of open clusters takes a few of these for open ones.
    is_globular = {c[0] for c in globular}
    good = [c for c in clusters if is_good(c) and not is_globular & {c["Name"], *c["AllNames"].split(",")}]
    main_names = {c["Name"] for c in good}
    distances = {c["Name"]: float(c["dist50"]) for c in clusters}
    listed = {name: id_ for id_, name in LISTED.items()}
    for c in good:
        distance = float(c["dist50"])
        # Mass and light of a cluster of this age. For the Pleiades, it gives magnitude 1 as seen from here.
        age = float(c["logAge50"] or 8)
        light = float(c["MassTot"] or 50) / 10 ** (0.7 * (age - 10) + 0.35)
        magnitude = 4.83 - 2.5 * math.log10(max(light, 1)) + float(c["AV50"] or 0)
        # Most of the stars are in twice the radius with half of them.
        radius = min(2 * float(c["r50pc"]), float(c["rtpc"]))
        # A name of another cluster is of one that overlaps.
        others = [n for n in c["AllNames"].split(",") if n not in main_names and not n.startswith("MWSC")]
        name, others = title([spaced(n) for n in [c["Name"], *others]])
        if c["Name"] in listed:
            write("=", listed[c["Name"]], [name, *others], magnitude=magnitude)
        else:
            write("O", name, others, float(c["RA_ICRS"]), float(c["DE_ICRS"]), distance, radius, magnitude)

    for id_, others in LISTED_NAMES.items():
        write("=", id_, others.split("|"))
        done.update(re.findall(r"M \d+", others))

    for c in globular:
        distance = float(c[3]) * 1000
        name, others = title([re.sub(r"\bPal\b", "Palomar", spaced(c[0]))])
        write("G", name, others, float(c[1]), float(c[2]), distance, 2 * float(c[16]), look(float(c[11]), distance))

    nebulae = [line.split("|") for line in NEBULAE.strip().splitlines()]
    galaxies = [line.split("|") for line in GALAXIES.strip().splitlines()]
    wanted = {n[1] for n in nebulae + galaxies}
    quoted = ", ".join("'" + w.replace("'", "''") + "'" for w in sorted(wanted))
    ids = simbad(folder, "places", f"SELECT i.id, b.oid, b.ra, b.dec FROM ident i JOIN basic b ON b.oid=i.oidref WHERE i.id IN ({quoted})")
    where = {spaced(i): (oid, float(ra), float(dec)) for i, oid, ra, dec in ids if ra}
    oids = ", ".join(w[0] for w in where.values())
    measured = simbad(folder, "distances", f"SELECT oidref, dist, unit FROM mesDistance WHERE oidref IN ({oids})")
    for name, id_, others, size, at in nebulae:
        if id_ not in where:
            print("SIMBAD does not know", id_)
            continue
        oid, ra, dec = where[id_]
        if at.startswith("="):
            distance = float(at[1:])
        else:
            distance = distances[at] if at else median_distance(measured, oid)
        if not distance:
            print("no distance of", name)
            continue
        done.add(id_)
        radius = distance * math.radians(float(size) / 120)
        label = name if name == tight(id_) or not re.match(r"(M|NGC|IC) \d", id_) else f"{name} ({tight(id_)})"
        write("N", label, [id_.removeprefix("NAME "), *others.split(", ")], ra, dec, distance, radius)
    rest = [
        [tight(m), m, ", ".join(sorted(ids)), f[3] or "5", None, f[4] or "10"]
        for m, (ids, f) in messier.items() if f[0] in ("G", "GiG", "GiP", "GiC", "Sy2", "AGN", "LIN", "SyG", "SBG", "H2G", "Sy1", "IG", "EmG", "rG")
        and m not in {g[1] for g in galaxies}
    ]
    far = {m: median_distance([(m, d, u) for i, d, u in simbad(folder, "distances_messier",
           "SELECT i.id, m.dist, m.unit FROM ident i JOIN mesDistance m ON m.oidref=i.oidref WHERE i.id LIKE 'M %'") if spaced(i) == m], m)
           for m in (r[1] for r in rest)}
    for name, id_, others, size, distance, seen in galaxies + rest:
        if id_ not in where and id_ not in messier:
            print("SIMBAD does not know", id_)
            continue
        ra, dec = where[id_][1:] if id_ in where else map(float, messier[id_][1][1:3])
        distance = float(distance) * 1000 if distance else far[id_] or 1.6e7
        done.add(id_)
        label = name if name == tight(id_) or not re.match(r"(M|NGC|IC) \d", id_) else f"{name} ({tight(id_)})"
        write("X", label, [id_.removeprefix("NAME "), *others.split(", ")], ra, dec, distance,
              distance * math.radians(float(size) / 120), look(float(seen), distance))

    # Constellations. Those whose lines src/constellations.rs has only get a direction there.
    own = set(re.findall(r'abbr: "(\w+)"', Path("src/constellations.rs").read_text(encoding="utf8").split("pub fn all_constellations")[1]))
    get = lambda name: json.loads(kept(folder / name, lambda: request(FIGURES + name)).read_text(encoding="utf8"))["features"]
    info = {}
    for f in get("constellations.json"):
        info.setdefault(f["id"], f)
    figures = {}
    for f in get("constellations.lines.json"):
        figures.setdefault(f["id"], []).extend(f["geometry"]["coordinates"])
    stars = simbad(folder, "bright", "SELECT b.ra, b.dec, b.plx_value, v.flux FROM basic b JOIN flux v ON v.oidref=b.oid AND v.filter='V' "
                   "WHERE v.flux<6.6 AND b.plx_value>0")
    vector = lambda ra, dec: (math.cos(math.radians(dec)) * math.cos(math.radians(ra)),
                              math.cos(math.radians(dec)) * math.sin(math.radians(ra)), math.sin(math.radians(dec)))
    stars = [(vector(float(r), float(d)), 1000 / float(p), float(v)) for r, d, p, v in stars]
    # Those that are in the list already are as on the map, see `test_lines_end_at_the_stars_of_each_version`.
    before = [line.split("\t")[8] for line in out.read_text(encoding="utf8").splitlines() if line.startswith("C\t")] if out.exists() else []
    before = {tuple(end.split(" ")[:2]): float(end.split(" ")[2]) for f in before for end in f.replace(";", ",").split(",") if end}
    unknown = 0
    def star(ra, dec):
        """The distance of the star at the end of a line."""
        nonlocal unknown
        if known := before.get((f"{ra % 360:.3f}", f"{dec:.3f}")):
            return known
        p = vector(ra, dec)
        near = [(math.dist(p, s[0]) * 600 + s[2] / 3, s[1]) for s in stars if math.dist(p, s[0]) < math.radians(0.15)]
        unknown += not near
        # Hipparcos could not tell the distances of the farthest ones well.
        return min(min(near)[1], 1500) if near else 200
    for id_, lines_ in sorted(figures.items()):
        name = spaced(info[id_]["properties"]["la"]) if id_ != "Boo" else "Boötes"
        if id_ in own:
            continue
        figure = ";".join(",".join(f"{ra % 360:.3f} {dec:.3f} {star(ra, dec):.4g}" for ra, dec in line) for line in lines_)
        write("C", name, [id_], figure=figure)
    print(f"{unknown} ends of lines are at no star")

    print("not there:", ", ".join(f"M {i}" for i in range(1, 111) if f"M {i}" not in done))
    out.write_text("\n".join(lines) + "\n", encoding="utf8", newline="\n")
    kinds = [line[0] for line in lines]
    print({k: kinds.count(k) for k in "OGNXC="}, out.stat().st_size // 1000, "KB")


if __name__ == "__main__":
    main()
