"""Packs the public pictures of ESO for the 2D sky, each in its own right and lined up with the stars of Gaia.

    python tools/photos/eso.py <work folder> download     # 806 originals of ESO, 11 GB
    python tools/photos/eso.py <work folder> circles      # which stars `fit` needs, then:
    dr4-store near --cache <columns of ESA> --circles <work folder>/circles.csv --out <work folder>/gaia
    python tools/photos/eso.py <work folder> fit          # where they really are on the sky, in fits.json
    python tools/photos/eso.py <work folder> bend         # how they are curved compared to that, in bends.json
    python tools/photos/eso.py <work folder> pack <folder>

CDS has them as one HiPS, but that averages pictures that overlap, and many are off by seconds of arc, each in its own way.
So each picture is cut into cells by itself, like those of Roman. Every step can be run again and goes on where it stopped.

The original files say where they are on the sky (AVM). `fit` finds stars in each picture and matches them with Gaia DR4 by the
shift that most of them agree on. Then it fits shift, rotation and scale to the pairs. To judge that, each pair is also predicted
by a fit without its fifth of the pairs.

That is not enough for wide pictures, which are often put together from many, nor for lenses that are not perfect. So `bend` adds
a polynomial of up to the third degree. Each of 25 parts of a picture is predicted by the others to choose the degree.
"""
import argparse
import io
import json
import math
import re
import time
import urllib.request
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
from pathlib import Path

ORIGINALS = "https://cdn.eso.org/images/large/"
AGENT = {"User-Agent": "star-map-tools"}
# Stars are looked for in pictures of at most this size.
FIT_PX = 3000
# Blurry pictures show their stars better when they are small.
SIZES = (3000, 1500, 800)


def again(action, attempts=8):
    for attempt in range(attempts):
        try:
            return action()
        except OSError as e:
            problem = e
            time.sleep(2 ** attempt)
    raise problem


def download(work):
    from outlines import pictures
    work.joinpath("originals").mkdir(parents=True, exist_ok=True)

    def get(name):
        file = work / "originals" / f"{name}.jpg"
        if not file.exists():
            request = urllib.request.Request(f"{ORIGINALS}{name}.jpg", headers=AGENT)
            part = file.with_suffix(".part")

            def copy():
                with urllib.request.urlopen(request, timeout=60) as answer, open(part, "wb") as out:
                    while data := answer.read(1 << 20):
                        out.write(data)
                    if out.tell() != int(answer.headers["Content-Length"]):
                        raise OSError("the file is too short")
            again(copy)
            part.replace(file)
    with ThreadPoolExecutor(5) as pool:
        for i, _ in enumerate(pool.map(get, sorted(pictures("eso"))), 1):
            if i % 50 == 0:
                print(i, flush=True)


def avm(file):
    """What an original says about itself: its place as `TanWcs` in src/wcs.rs has it, its title and whom to thank."""
    with open(file, "rb") as data:
        head = data.read(1 << 20)
    start = head.find(b"<x:xmpmeta")
    text = head[start:head.find(b"</x:xmpmeta>", start)].decode("utf-8", "replace")
    tags = {}
    for name, body in re.findall(r"<((?:avm|dc|photoshop):[\w.]+)>(.*?)</\1>", text, re.S):
        tags[name] = [re.sub(r"\s+", " ", v).strip() for v in re.findall(r"<rdf:li[^>]*>([^<]*)</rdf:li>", body)] or [body.strip()]
    for name, value in re.findall(r'((?:avm|dc|photoshop):[\w.]+)="([^"]*)"', text):
        tags.setdefault(name, [value])
    numbers = lambda name: [float(v) for v in tags[f"avm:Spatial.{name}"]]
    (width, height), (x, y), (ra, dec) = numbers("ReferenceDimension"), numbers("ReferencePixel"), numbers("ReferenceValue")
    (sx, sy), turn = numbers("Scale"), math.radians(numbers("Rotation")[0])
    wcs = {"ref_width": width, "ref_height": height, "crpix1": x, "crpix2": y, "crval1_deg": ra, "crval2_deg": dec,
           "cd": [sx * math.cos(turn), -sy * math.sin(turn), sx * math.sin(turn), sy * math.cos(turn)]}
    return wcs, {k: " ".join(tags.get(t, [""])[:1]) for k, t in (("title", "dc:title"), ("credit", "photoshop:Credit"))}


def flat(ra, dec, wcs):
    """Places on the flat map of a picture, in degrees. Those behind it are nowhere."""
    import numpy as np
    r, d, r0, d0 = np.radians(ra), np.radians(dec), math.radians(wcs["crval1_deg"]), math.radians(wcs["crval2_deg"])
    ahead = math.sin(d0) * np.sin(d) + math.cos(d0) * np.cos(d) * np.cos(r - r0)
    ahead = np.where(ahead > 0.05, ahead, np.nan)
    x = np.cos(d) * np.sin(r - r0) / ahead
    y = (math.cos(d0) * np.sin(d) - math.sin(d0) * np.cos(d) * np.cos(r - r0)) / ahead
    return np.degrees(np.c_[x, y])


def middle_and_radius(wcs):
    """Right ascension and declination of the middle, and the radius of a circle around it all, in degrees."""
    a, b, c, d = wcs["cd"]

    def sky(px, py):
        dx, dy = px * wcs["ref_width"] + 0.5 - wcs["crpix1"], py * wcs["ref_height"] + 0.5 - wcs["crpix2"]
        x, y = (math.radians(v) for v in (a * dx + b * dy, c * dx + d * dy))
        r0, d0 = math.radians(wcs["crval1_deg"]), math.radians(wcs["crval2_deg"])
        v = (math.cos(d0) * math.cos(r0) - x * math.sin(r0) - y * math.sin(d0) * math.cos(r0),
             math.cos(d0) * math.sin(r0) + x * math.cos(r0) - y * math.sin(d0) * math.sin(r0), math.sin(d0) + y * math.cos(d0))
        norm = math.hypot(*v)
        return [n / norm for n in v]
    middle = sky(0.5, 0.5)
    radius = max(2 * math.asin(min(1, math.dist(middle, sky(i, j)) / 2)) for i in (0, 1) for j in (0, 1))
    return math.degrees(math.atan2(middle[1], middle[0])) % 360, math.degrees(math.asin(middle[2])), math.degrees(radius)


def gaia(work, names):
    """Writes the list of circles for `dr4-store near`, which finds the stars in Gaia DR4."""
    lines = []
    for name in names:
        ra, dec, radius = middle_and_radius(avm(work / "originals" / f"{name}.jpg")[0])
        lines.append(f"{name},{ra},{dec},{radius * 1.05 + 0.005}\n")
    (work / "circles.csv").write_text("".join(lines))


def stars_in(image):
    """Places of stars, the brightest first, in pixels from the top left corner."""
    import numpy as np
    from PIL import Image, ImageFilter
    small = image.resize([max(8, s // 4) for s in image.size], Image.BOX).filter(ImageFilter.MedianFilter(7))
    light = np.asarray(image.filter(ImageFilter.GaussianBlur(1)), float) - np.asarray(small.resize(image.size, Image.BILINEAR), float)
    noise = 1.48 * np.median(np.abs(light - np.median(light)))
    edge = 6
    peak = light > max(5 * noise, 6)
    peak[:edge] = peak[-edge:] = peak[:, :edge] = peak[:, -edge:] = False
    for dy in range(-3, 4):
        for dx in range(-3, 4):
            if dx or dy:
                # Of two that are equal, one is enough.
                other = np.roll(light, (dy, dx), (0, 1))
                peak &= light > other if (dy, dx) > (0, 0) else light >= other
    ys, xs = np.nonzero(peak)
    best = np.argsort(-light[ys, xs])[:4000]
    grid_y, grid_x = np.mgrid[-4:5, -4:5]
    found = []
    for y, x in zip(ys[best], xs[best]):
        around = np.clip(light[y - 4:y + 5, x - 4:x + 5], 0, None)
        total = around.sum()
        found.append((x + 0.5 + (around * grid_x).sum() / total, y + 0.5 + (around * grid_y).sum() / total, total))
    found.sort(key=lambda f: -f[2])
    return np.array([f[:2] for f in found]).reshape(-1, 2)


def nearest(a, b):
    """For each place in `a`, the number of the closest one in `b` and its distance."""
    import numpy as np
    number, distance = [], []
    for part in np.array_split(a, len(a) // 500 + 1):
        d = np.hypot(part[:, None, 0] - b[None, :, 0], part[:, None, 1] - b[None, :, 1])
        number.append(d.argmin(1))
        distance.append(d.min(1))
    return np.concatenate(number), np.concatenate(distance)


def pairs(a, b, reach):
    """Those that are closest to each other."""
    import numpy as np
    to_b, distance = nearest(a, b)
    to_a, _ = nearest(b, a)
    return np.nonzero((to_a[to_b] == np.arange(len(a))) & (distance < reach))[0], to_b


def similar(a, b):
    """Shift, rotation and scale from places `a` to `b`, as a matrix with 3 x 2 numbers."""
    import numpy as np
    one, none = np.ones(len(a)), np.zeros(len(a))
    left = np.r_[np.c_[a[:, 0], a[:, 1], one, none], np.c_[a[:, 1], -a[:, 0], none, one]]
    (p, q, x, y), *_ = np.linalg.lstsq(left, np.r_[b[:, 0], b[:, 1]], rcond=None)
    return np.array([[p, -q], [q, p], [x, y]])


def fit(job):
    """Where a picture is by its stars. Pictures that are bent or not sharp may only fit at a smaller size."""
    for size in SIZES:
        name, about = fit_at(*job, size)
        if is_right(about) or max(about["pixels"]) <= size:
            break
    return name, about


def fit_at(work, name, fit_px):
    import numpy as np
    from PIL import Image
    Image.MAX_IMAGE_PIXELS = None
    file = work / "originals" / f"{name}.jpg"
    wcs, _ = avm(file)
    image = Image.open(file)
    size = image.size
    image.draft("RGB", [min(s, fit_px) for s in size])
    shrink = min(1, fit_px / max(size))
    image = image.convert("L")
    image = image.resize([max(1, round(s * shrink)) for s in size], Image.LANCZOS) if max(image.size) > fit_px else image
    about = {"pixels": size, "scale": 3600 * math.sqrt(abs(wcs["cd"][0] * wcs["cd"][3] - wcs["cd"][1] * wcs["cd"][2])) * wcs["ref_width"] / image.width}
    found = stars_in(image)
    known = np.genfromtxt(work / "gaia" / f"{name}.csv", delimiter=",", skip_header=1).reshape(-1, 3)
    # From degrees on the flat map to pixels of this image
    (a, b, c, d), zoom = wcs["cd"], image.width / wcs["ref_width"]
    back = np.linalg.inv(np.array([[a, b], [c, d]])).T
    sky = flat(known[:, 0], known[:, 1], wcs)
    was = sky @ back + [wcs["crpix1"] - 0.5, wcs["crpix2"] - 0.5]
    was = np.c_[was[:, 0], wcs["ref_height"] - was[:, 1]] * zoom
    limits = np.array(image.size)
    near = ((was > -0.1 * limits) & (was < 1.1 * limits)).all(1)
    was, sky = was[near], sky[near]
    about |= {"found": len(found), "known": int(((was > 0) & (was < limits)).all(1).sum())}
    if min(len(found), len(was)) < 8:
        return name, about
    # The shift that most pairs of bright stars agree on, also if the picture is turned a little
    reach, bin_px, best = 0.08 * max(image.size), 4, None
    bright = was[:500], found[:min(500, 2 * len(was))]
    for turn in (0, -0.5, 0.5, -1, 1, -2, 2, -3, 3):
        s, c_ = math.sin(math.radians(turn)), math.cos(math.radians(turn))
        turned = (bright[0] - limits / 2) @ np.array([[c_, s], [-s, c_]]) + limits / 2
        shift = (bright[1][None] - turned[:, None]).reshape(-1, 2)
        shift = shift[(np.abs(shift) < reach).all(1)]
        n = max(4, int(2 * reach / bin_px))
        count = np.histogram2d(*shift.T, bins=n, range=[[-reach, reach]] * 2)[0]
        wide = sum(np.roll(count, (i, j), (0, 1)) for i in (0, 1) for j in (0, 1))
        i, j = np.unravel_index(wide.argmax(), wide.shape)
        clear = (wide[i, j] - wide.mean()) / math.sqrt(wide.mean() + 1)
        if best is None or clear > 1.3 * best[0]:
            best = clear, turned, np.array([i, j]) * (2 * reach / n) - reach, turn
    clear, turned, shift, turn = best
    about |= {"clear": float(clear), "turn": turn}
    # From bright stars to all, and from rough to exact
    s, c_ = math.sin(math.radians(turn)), math.cos(math.radians(turn))
    now = (was - limits / 2) @ np.array([[c_, s], [-s, c_]]) + limits / 2 + shift
    for stars, tolerance in ((500, 8), (500, 5), (1000, 4), (2000, 3), (2000, 2), (2000, 2), (2000, 2)):
        mine, other = pairs(now[:stars], found, tolerance)
        if len(mine) < 6:
            return name, about
        matrix = similar(sky[mine], found[other[mine]])
        now = np.c_[sky, np.ones(len(sky))] @ matrix
    mine, other = pairs(now, found, 2)
    target = found[other[mine]]
    inside = ((now > 0) & (now < limits)).all(1).sum()
    chance = inside * (1 - math.exp(-len(found) * math.pi * 2 ** 2 / (limits[0] * limits[1])))
    error = np.empty((len(mine), 2))
    for part in range(5):
        out = np.arange(len(mine)) % 5 == part
        if (~out).sum() >= 3:
            error[out] = np.c_[sky[mine][out], np.ones(out.sum())] @ similar(sky[mine][~out], target[~out]) - target[out]
    corners = np.array([[0, 0], [0, 1], [1, 0], [1, 1], [0.5, 0.5]]) * limits
    start = np.linalg.lstsq(np.c_[sky, np.ones(len(sky))], was, rcond=None)[0]
    moved = (np.c_[corners - matrix[2], ] @ np.linalg.inv(matrix[:2]) - (corners - start[2]) @ np.linalg.inv(start[:2])) * 3600
    # Back to the numbers of a picture of the original size, whose vertical axis points up
    up = matrix / zoom * [1, -1]
    up[2] += [0.5, wcs["ref_height"] + 0.5]
    inverse = np.linalg.inv(up[:2]).T
    about |= {"pairs": len(mine), "inside": int(inside), "chance": float(chance), "left": float(np.sqrt((error ** 2).sum(1).mean())) * about["scale"],
              "moved": float(np.hypot(*moved[4])), "corner": float(np.hypot(*moved[:4].T).max()),
              "wcs": wcs | {"crpix1": float(up[2][0]), "crpix2": float(up[2][1]), "cd": [float(v) for v in inverse.ravel()]}}
    return name, about


def fit_all(work, only):
    names = only or sorted(f.stem for f in work.joinpath("originals").glob("*.jpg"))
    with ProcessPoolExecutor(6) as pool:
        fits = dict(pool.map(fit, [(work, n) for n in names]))
    if only:
        for name, f in fits.items():
            print(name, {k: round(v, 2) if isinstance(v, float) else v for k, v in f.items() if k != "wcs"})
        return
    (work / "fits.json").write_text(json.dumps(fits, indent=1), encoding="utf-8")


# The same as eso1124d and eso1212b, but with red crosses on the galaxies
LEFT_OUT = {"eso1124a", "eso1212a"}


def is_right(about):
    """Whether as many pairs could not be there by chance, even though thousands of shifts were tried. Two pairs always fit."""
    if "wcs" not in about or about["pairs"] < 6:
        return False
    chance, tried = max(about["chance"], 1e-3), 1e5
    more = range(about["pairs"] - 2, about["pairs"] + 200)
    by_chance = sum(math.exp(n * math.log(chance) - chance - math.lgamma(n + 1)) for n in more)
    # In wrong fits of pictures full of stars, twice or thrice as many pairs as by chance come from the search itself.
    return tried * by_chance < 1e-3 and about["pairs"] > 5 * chance


def powers(places, degree):
    """All products of the two coordinates up to a degree: 1, x, y, x², xy, y², ..."""
    import numpy as np
    return np.stack([places[:, 0] ** (d - i) * places[:, 1] ** i for d in range(degree + 1) for i in range(d + 1)], 1)


def close_pairs(a, b, reach):
    """As `pairs`, but much faster for a small reach."""
    import numpy as np

    def nearest_within(a, b):
        order = np.argsort(b[:, 0])
        xs = b[order, 0]
        first = np.searchsorted(xs, a[:, 0] - reach)
        count = np.searchsorted(xs, a[:, 0] + reach) - first
        at = first[:, None] + np.arange(max(1, count.max(initial=0)))
        other = order[np.minimum(at, len(b) - 1)]
        distance = np.hypot(a[:, None, 0] - b[other, 0], a[:, None, 1] - b[other, 1])
        distance[at >= (first + count)[:, None]] = np.inf
        best = distance.argmin(1)
        rows = np.arange(len(a))
        return np.where(distance[rows, best] < reach, other[rows, best], -1)
    to_b, to_a = nearest_within(a, b), nearest_within(b, a)
    mine = np.nonzero(to_b >= 0)[0]
    mine = mine[to_a[to_b[mine]] == mine]
    return mine, to_b[mine]


def shifts(places, found, dims, parts, reach=60):
    """For each part of a photo with enough stars, the shift that clearly most of its stars agree on: the middle of the part, the
    shift, and how clear it is. This needs no fit, so it also shows where one is wrong."""
    import numpy as np
    clear = []
    for i in range(parts):
        for j in range(parts):
            low, high = dims * [i / parts, j / parts], dims * [(i + 1) / parts, (j + 1) / parts]
            mine = places[((places > low) & (places < high)).all(1)][:150]
            other = found[((found > low - reach) & (found < high + reach)).all(1)][:1500]
            if min(len(mine), len(other)) < 10:
                continue
            shift = (other[None] - mine[:, None]).reshape(-1, 2)
            count = np.histogram2d(*shift[(np.abs(shift) < reach).all(1)].T, bins=reach // 2, range=[[-reach, reach]] * 2)[0]
            # Peaks can lie between bins of 4 pixels.
            count = sum(np.roll(count, (a, b), (0, 1)) for a in (0, 1) for b in (0, 1))[1:, 1:]
            x, y = np.unravel_index(count.argmax(), count.shape)
            usual = np.median(count)
            how_clear = (count.max() - usual) / math.sqrt(usual + 1)
            if how_clear > 7 and count.max() >= 8:
                clear.append((*((low + high) / 2), (x + 1) * 4 - reach, (y + 1) * 4 - reach, how_clear))
    return np.array(clear).reshape(-1, 5)


# A photo is cut into this many parts along each side, to see whether each of them fits.
PARTS = 5


def bend(work, name, about, fit_px=FIT_PX, seed=False, is_flat_map=False):
    """How a photo is curved, from a fit that is right at least somewhere. Grows outward from there, or starts with the shifts of
    its parts. `is_flat_map` is for a map whose sides are galactic longitude and latitude.

    Wide photos are made of many, and lenses are not perfect, so no shift, rotation and scale fits all of such a photo. The place
    in the straight photo that belongs to a place in the real one is that place plus a polynomial of it."""
    import numpy as np
    stars = np.load(work / "stars" / f"{name}.npz")
    if f"s{fit_px}" not in stars:
        return None
    found, dims, wcs = stars[f"s{fit_px}"], stars[f"d{fit_px}"].astype(float), about["wcs"]
    known = np.genfromtxt(work / "gaia" / f"{name}.csv", delimiter=",", skip_header=1).reshape(-1, 3)
    (a, b, c, d), zoom = wcs["cd"], dims[0] / wcs["ref_width"]
    if min(len(known), len(found)) < 12:
        return None
    straight = flat(known[:, 0], known[:, 1], wcs) @ np.linalg.inv(np.array([[a, b], [c, d]])).T
    straight = np.c_[straight[:, 0] + wcs["crpix1"] - 0.5, wcs["ref_height"] - (straight[:, 1] + wcs["crpix2"] - 0.5)] * zoom
    known, straight = known[np.isfinite(straight).all(1)], straight[np.isfinite(straight).all(1)]
    half = dims.max() / 2
    scaled = lambda places: (places - dims / 2) / half
    solve = lambda q, move, degree: np.linalg.lstsq(powers(q, degree), move, rcond=None)[0]
    is_near = (np.abs(scaled(straight)) < 1.3).all(1)
    known, straight = known[is_near], straight[is_near]
    if len(known) < 12:
        return None
    q = scaled(straight)
    begin = len(close_pairs(straight, found, 2.5)[0])
    now = straight.copy()
    if is_flat_map:
        longitude, latitude = galactic(known[:, 0], known[:, 1])
        pixel = math.sqrt(abs(a * d - b * c)) / zoom
        now = dims / 2 - np.c_[longitude, latitude] / pixel
    # Its curve is known, so that only a shift, a rotation and a scale are left.
    base = now.copy() if is_flat_map else straight
    if seed:
        clear = shifts(now, found, dims, 1 if is_flat_map else 4)
        if len(clear) == 0:
            return None
        at, move = scaled(clear[:, :2]), clear[:, 2:4]
        degree = 2 if len(at) >= 10 else 1 if len(at) >= 5 else 0
        # Single parts can be wrong by chance.
        kept = np.ones(len(at), bool)
        for _ in range(4):
            curve = solve(at[kept], move[kept], degree)
            off = np.hypot(*(powers(at, degree) @ curve - move).T)
            kept = off <= max(6, 2 * np.median(off))
        now = now + powers(q, degree) @ curve
    mine, other = close_pairs(now, found, 5 if seed else 2)
    if len(mine) < 12:
        return None
    start = q[mine][np.argmax([(np.hypot(*(q[mine] - p).T) < 0.25).sum() for p in q[mine]])]
    far = np.hypot(*(q - start).T)
    for radius in np.arange(0.25, 2.9, 0.05):
        degree = 1 if is_flat_map else 3 if seed else min(3, 1 + int(radius / 0.25))
        radius = math.inf if seed else radius
        for reach in (6, 3.5, 2.5):
            mine, other = close_pairs(now, found, reach)
            is_near = far[mine] < radius
            mine, other = mine[is_near], other[is_near]
            if len(mine) >= 3 * (degree + 1) * (degree + 2) // 2:
                now = base + powers(q, degree) @ solve(q[mine], found[other] - base[mine], degree)
    # Places far outside can be folded back into the photo.
    now[(np.abs(q) > 1.25).any(1)] = -1e6
    inside = ((now > 0) & (now < dims)).all(1)
    part = lambda places: np.clip(places / dims * PARTS, 0, PARTS - 1e-9).astype(int) @ [1, PARTS]
    mine, other = close_pairs(now, found, 2.5)
    here, there, parts = scaled(found[other]), base[mine], part(found[other])
    result = {"stars": int(inside.sum()), "pairs": len(mine), "begin": begin, "wcs": wcs, "chance": float(inside.sum() * (1 - math.exp(-len(found) * math.pi * 2.5 ** 2 / dims.prod())))}
    # Each part is predicted by the other ones.
    errors = {}
    for degree in (1, 2, 3):
        error = np.full(len(mine), np.nan)
        for p in np.unique(parts):
            out = parts == p
            if (~out).sum() >= 2 * (degree + 1) * (degree + 2) // 2:
                error[out] = np.hypot(*(found[other][out] + powers(here[out], degree) @ solve(here[~out], (there - found[other])[~out], degree) - there[out]).T)
        errors[degree] = float(np.sqrt(np.mean(error ** 2))) if len(mine) >= 12 and np.isfinite(error).all() else math.inf
    corners = np.array([[i, j] for i in (0, 1) for j in (0, 1)]) * dims
    # Curves go astray where no star holds them.
    if len(mine) < 40 or any(np.hypot(*(here - c).T).min() > 0.5 for c in scaled(corners)):
        errors[2] = errors[3] = math.inf
    best = min(errors, key=errors.get)
    # A simpler one that is nearly as good
    degree = next(k for k in (1, 2, 3) if errors[k] <= 1.1 * errors[best])
    if not math.isfinite(errors[degree]):
        return None
    curve = solve(here, there - found[other], degree)
    if is_flat_map:
        degree, errors = 3, errors | {3: errors[degree]}
        curve = solve(scaled(now[inside]), (straight - now)[inside], degree)
    shares = []
    for p in range(PARTS * PARTS):
        all_here = inside & (part(now) == p)
        if all_here.sum() >= 12:
            shares.append(float((parts == p).sum() / all_here.sum()))
    full = np.zeros((10, 2))
    full[:len(curve)] = curve
    return result | {"degree": degree, "errors": [errors[k] for k in (1, 2, 3)], "scale": about["scale"], "shares": shares,
                     "moved": float(np.hypot(*(powers(scaled(corners), degree) @ curve).T).max()),
                     # In halves of the longer side
                     "bend": (full / half).T.tolist()}


def galactic(ra, dec):
    """Longitude (-180 to 180) and latitude in degrees."""
    import numpy as np
    ra, dec = np.radians(ra), np.radians(dec)
    to_galactic = np.array([[-0.0548755604162154, -0.8734370902348850, -0.4838350155487132],
                            [0.4941094278755837, -0.4448296299600112, 0.7469822444972189],
                            [-0.8676661490190047, -0.1980763734312015, 0.4559837761750669]])
    x, y, z = to_galactic @ [np.cos(dec) * np.cos(ra), np.cos(dec) * np.sin(ra), np.sin(dec)]
    return np.degrees(np.arctan2(y, x)), np.degrees(np.arcsin(z))


# An infrared map of the Milky Way
FLAT_MAPS = {"eso1606h"}


def save_stars(job):
    """The stars of an original at all sizes that are tried."""
    import numpy as np
    from PIL import Image
    work, name = job
    out = work / "stars" / f"{name}.npz"
    if out.exists():
        return
    Image.MAX_IMAGE_PIXELS = None
    image = Image.open(work / "originals" / f"{name}.jpg")
    size, saved = image.size, {}
    image.draft("RGB", [min(s, FIT_PX) for s in size])
    image = image.convert("L")
    for px in SIZES:
        small = [max(1, round(s * min(1, px / max(size)))) for s in size]
        saved[f"s{px}"] = stars_in(image.resize(small, Image.LANCZOS) if image.size != tuple(small) else image)
        saved[f"d{px}"] = small
        if max(size) <= px:
            break
    np.savez(out, size=size, **saved)


def bend_one(job):
    """The best of all starts, or none if it is no better than the straight fit."""
    work, name, about = job
    save_stars((work, name))
    published = avm(work / "originals" / f"{name}.jpg")[0]
    has_fit = is_right(about)
    starts = ([about["wcs"]] if has_fit else []) + [published]
    for px in SIZES:
        tried = [bend(work, name, {"wcs": wcs, "scale": about["scale"]}, px, seed, name in FLAT_MAPS) for wcs in starts for seed in (True, False)]
        # At least five times as many as by chance, and each part is where the others say.
        good = [t for t in tried if t and t["pairs"] >= 20 and t["pairs"] > 5 * t["chance"] and t["errors"][t["degree"] - 1] < 2]
        if good:
            best = max(good, key=lambda t: t["pairs"])
            before = max((t["begin"] for t in tried if t and t["wcs"] == about.get("wcs")), default=0) if has_fit else 0
            is_straighter = best["degree"] > 1 and best["pairs"] >= before and best["errors"][best["degree"] - 1] < 0.85 * best["errors"][0]
            is_better = is_straighter or best["pairs"] > max(1.03 * before, before + 3)
            return name, best | {"px": px, "before": before} if is_better else None
    return name, None


def bend_all(work, only):
    work.joinpath("stars").mkdir(exist_ok=True)
    fits = json.loads((work / "fits.json").read_text(encoding="utf-8"))
    names = only or sorted(fits)
    with ProcessPoolExecutor(10) as pool:
        bends = {n: b for n, b in pool.map(bend_one, [(work, n, fits[n]) for n in names], chunksize=3) if b}
    print(f"{len(bends)} of {len(names)} get a better fit, {sum(b['degree'] > 1 for b in bends.values())} of them a curved one")
    if only:
        for n, b in bends.items():
            print(n, {k: v for k, v in b.items() if k not in ("bend", "wcs", "shares")})
    else:
        (work / "bends.json").write_text(json.dumps(bends, indent=1), encoding="utf-8")


def placed(fits, bends, name):
    """What the index says about where a picture really is."""
    if name in bends:
        return {"aligned": bends[name]["wcs"], "bend": [[float(f"{v:.4g}") for v in side] for side in bends[name]["bend"]]}
    return {"aligned": fits[name]["wcs"]} if is_right(fits[name]) else {}


class Original:
    """Cells that are cut from an original file, each level made from the one before."""

    def __init__(self, path):
        from PIL import Image
        Image.MAX_IMAGE_PIXELS = None
        self.level = Image.open(path).convert("RGB")
        self.width, self.height = self.level.size

    def whole(self, size):
        from PIL import Image
        return self.level.resize(size, Image.BOX)

    def shrink(self, size):
        from PIL import Image
        if size != self.level.size:
            self.level = self.level.resize(size, Image.LANCZOS, reducing_gap=3)

    def cell(self, column, row):
        from roman import BORDER, CELL
        left, top = (max(0, v * CELL - BORDER) for v in (column, row))
        right, bottom = (min(s, (v + 1) * CELL + BORDER) for v, s in zip((column, row), self.level.size))
        out = io.BytesIO()
        self.level.crop((left, top, right, bottom)).save(out, "JPEG", quality=88)
        return out.getvalue()


def pack_one(job):
    """Write all cells of a picture, and say where they are. The same form as by `roman.py`."""
    import hashlib
    import shutil
    import struct
    from roman import BLOCK, BORDER, CELL, EDGE_LEVEL, Edge, Files, full_level, size_at
    work, out, name = job
    done = work / "packed" / f"{name}.json"
    if done.exists():
        about = json.loads(done.read_text(encoding="utf-8"))
        if (out / about["folder"]).exists():
            return about
    source = Original(work / "originals" / f"{name}.jpg")
    width, height, last = source.width, source.height, full_level(source.width, source.height)
    first, edge_level = min(last, 8), min(EDGE_LEVEL, last)
    edge = Edge(source.whole(size_at(width, height, edge_level)), edge_level)
    folder = out / f"{name}-new"
    if folder.exists():
        shutil.rmtree(folder)
    folder.mkdir()
    files, levels, lengths = Files(folder), [], []
    for level in range(last, first - 1, -1):
        source.shrink(size_at(width, height, level))
        columns, rows = (-(-s // CELL) for s in size_at(width, height, level))
        blocks = []
        for top in range(0, rows, BLOCK):
            for left in range(0, columns, BLOCK):
                at = [(c, r) for r in range(top, min(rows, top + BLOCK)) for c in range(left, min(columns, left + BLOCK))]
                cells = [edge.cell(source.cell(*a), level, *a) for a in at]
                blocks.append(files.add(struct.pack(f"<{len(cells)}I", *map(len, cells)) + b"".join(cells)))
        levels.insert(0, blocks)
        # Short lists go to the index, which saves a request for each picture in a wide view.
        lengths.insert(0, list(map(len, cells)) if columns * rows <= 16 else [])
    files.out.close()
    checksum = hashlib.sha256()
    for file in sorted(folder.iterdir(), key=lambda f: int(f.stem)):
        with open(file, "rb") as data:
            while part := data.read(1 << 22):
                checksum.update(part)
    final = f"{name}-{checksum.hexdigest()[:16]}"
    if (out / final).exists():
        shutil.rmtree(folder)
    else:
        folder.rename(out / final)
    wcs, text = avm(work / "originals" / f"{name}.jpg")
    about = {"id": name, "name": text["title"] or name, "credit": text["credit"] or "ESO",
             "credit_url": f"https://www.eso.org/public/images/{name}/", "wcs": wcs, "folder": final, "width": width, "height": height,
             "cell": CELL, "border": BORDER, "full_level": last, "first_level": first, "blocks": levels, "lengths": lengths}
    done.write_text(json.dumps(about), encoding="utf-8")
    return about


def pack(work, out, only):
    work.joinpath("packed").mkdir(exist_ok=True)
    out.mkdir(parents=True, exist_ok=True)
    fits, bends = (json.loads((work / f"{f}.json").read_text(encoding="utf-8")) for f in ("fits", "bends"))
    names = only or sorted(fits.keys() - LEFT_OUT, key=lambda n: -fits[n]["pixels"][0] * fits[n]["pixels"][1])
    # The largest take several GB of memory each.
    large = [n for n in names if fits[n]["pixels"][0] * fits[n]["pixels"][1] > 1.5e8]
    images, started = [], time.time()
    for group, workers in ((large, 3), ([n for n in names if n not in large], 8)):
        with ProcessPoolExecutor(workers) as pool:
            for image in pool.map(pack_one, [(work, out, n) for n in group]):
                images.append(image)
                if len(images) % 50 == 0:
                    print(f"{len(images)} pictures, {time.time() - started:.0f} s", flush=True)
    kept = []
    for image in images:
        a, b, c, d = image["wcs"]["cd"]
        pixel = 3600 * math.sqrt(abs(a * d - b * c)) * image["wcs"]["ref_width"] / image["width"]
        # Pictures of black holes are far too small to see here.
        if pixel * max(image["width"], image["height"]) > 1:
            kept.append((pixel, image | placed(fits, bends, image["id"])))
    # Later ones are drawn over earlier ones, so the finest pixels come last.
    kept.sort(key=lambda k: (-k[0], k[1]["id"]))
    text = json.dumps({"format": "photos-2", "images": [i for _, i in kept]}, separators=(",", ":"), ensure_ascii=False)
    (out / "eso.json").write_text(text, encoding="utf-8")
    size = sum(f.stat().st_size for i in images for f in (out / i["folder"]).iterdir())
    print(f"{len(kept)} pictures, {sum('aligned' in i for _, i in kept)} of them lined up, {size / 1e9:.2f} GB, index {len(text) / 1e3:.0f} KB")


def main():
    options = argparse.ArgumentParser()
    options.add_argument("work", type=Path)
    options.add_argument("step", choices=["download", "circles", "fit", "bend", "pack"])
    options.add_argument("rest", nargs="*")
    options = options.parse_args()
    if options.step == "download":
        download(options.work)
    elif options.step == "circles":
        gaia(options.work, sorted(f.stem for f in options.work.joinpath("originals").glob("*.jpg")))
    elif options.step == "fit":
        fit_all(options.work, options.rest)
    elif options.step == "bend":
        bend_all(options.work, options.rest)
    else:
        pack(options.work, Path(options.rest[0]), options.rest[1:])


if __name__ == "__main__":
    main()
