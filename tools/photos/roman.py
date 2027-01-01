"""Packs the images of the Roman telescope for the 2D sky, because browsers may not read the tiles at STScI.

    python tools/photos/roman.py <folder> --jpegs <folder with <id>_highres.jpg>
    python tools/photos/roman.py <folder> --full [--less <levels>] [--only <id>,<id>] [--parts]

`roman-images.json` lists the images. To add a new one, describe it there and run this again. Images that are packed already
are left alone, unless `--only` names them.

The first one cuts JPEG files that are there already. The second one downloads all tiles from STScI. Each level that `--less`
leaves out at the fine end makes that four times less. If it stops, run it again: finished blocks are kept in `parts` until their
image is done. It says how many cells the server did not have. With `--parts` it stops before the files, so that two runs can
share the work with `--only`. A run without both then joins all.

Each image gets a folder `<id>-<checksum>`, whose files have at most 256 MB. In them, it is cut into blocks of 32 x 32 cells:
first the length of each cell in bytes as u32, then the cells as JPEG. Cells at the edge of the mosaics are WebP instead, because
the black around the image has to be transparent there. `roman.json` has all that the page has to know about the images, so new
ones need no new page. `src/web/pictures.rs` reads it.
"""
import argparse
import hashlib
import http.client
import io
import json
import math
import shutil
import struct
import threading
import time
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

IMAGES = Path(__file__).with_name("roman-images.json")
BLOCK = 32
MOST_BYTES = 256 << 20
CELL = 256
# The level at which the black around an image is looked for, and how dark it is.
EDGE_LEVEL = 10
BLACK = 12
BORDER = 1


def place(wcs):
    """Where an image is on the sky, as `TanWcs` has it. Images come with a matrix, or with a scale and a rotation."""
    wcs = dict(wcs)
    if "cd" not in wcs:
        (x, y), angle = wcs.pop("scale"), math.radians(wcs.pop("rotation"))
        wcs["cd"] = [x * math.cos(angle), -y * math.sin(angle), x * math.sin(angle), y * math.cos(angle)]
    return wcs


def full_level(width, height):
    return (max(width, height) - 1).bit_length()


def size_at(width, height, level):
    step = 1 << (full_level(width, height) - level)
    return -(-width // step), -(-height // step)


class Edge:
    """The black around an image. Dark places within it have to stay."""

    def __init__(self, image, level):
        import numpy as np
        dark = np.asarray(image).max(axis=2) <= BLACK
        self.level, (rows, columns) = level, dark.shape
        outside = np.zeros_like(dark)
        outside[[0, -1]], outside[:, [0, -1]] = dark[[0, -1]], dark[:, [0, -1]]
        # Let it spread along rows and columns until nothing changes.
        while True:
            before = outside.sum()
            for axis in (0, 1):
                for flip in (False, True):
                    o, d = (np.flip(v, axis) if flip else v for v in (outside, dark))
                    at = np.arange(d.shape[axis]).reshape((-1, 1) if axis == 0 else (1, -1))
                    last_light = np.maximum.accumulate(np.where(d, -1, at), axis)
                    last_outside = np.maximum.accumulate(np.where(o, at, -1), axis)
                    o |= d & (last_outside > last_light)
            if outside.sum() == before:
                break
        # Its border can be anywhere within a pixel, and JPEG blurs it.
        wide = np.pad(outside, 2)
        self.outside = np.any([wide[y:y + rows, x:x + columns] for y in range(5) for x in range(5)], axis=0)

    def cell(self, data, level, column, row):
        """The file of a cell, as it is or with the black made transparent."""
        import numpy as np
        from PIL import Image
        if not data:
            return data
        scale = 2.0 ** (self.level - level)
        left, top = (max(0, v * CELL - BORDER) for v in (column, row))
        rows, columns = self.outside.shape
        reach = (CELL + 2 * BORDER) * scale
        y, x = int(top * scale), int(left * scale)
        if not self.outside[y:int(top * scale + reach) + 2, x:int(left * scale + reach) + 2].any():
            return data
        pixels = np.asarray(Image.open(io.BytesIO(data)).convert("RGB"))
        ys = np.minimum(((top + np.arange(pixels.shape[0]) + 0.5) * scale).astype(int), rows - 1)
        xs = np.minimum(((left + np.arange(pixels.shape[1]) + 0.5) * scale).astype(int), columns - 1)
        black = self.outside[np.ix_(ys, xs)] & (pixels.max(axis=2) <= 2 * BLACK)
        if not black.any():
            return data
        out = io.BytesIO()
        alpha = np.where(black, 0, 255).astype("uint8")
        Image.fromarray(np.dstack([pixels, alpha])).save(out, "WEBP", quality=88)
        return out.getvalue()


class Jpegs:
    """Cells that are cut from one JPEG file."""

    def __init__(self, path):
        from PIL import Image
        Image.MAX_IMAGE_PIXELS = None
        self.image = Image.open(path).convert("RGB")
        self.width, self.height = self.image.size
        self.levels = {}

    def whole(self, level):
        from PIL import Image
        return self.image.resize(size_at(self.width, self.height, level), Image.LANCZOS)

    def prepare(self, level):
        from PIL import Image
        size = size_at(self.width, self.height, level)
        self.level = self.image if size == self.image.size else self.image.resize(size, Image.LANCZOS)

    def cell(self, level, column, row):
        left, top = (max(0, v * CELL - BORDER) for v in (column, row))
        right, bottom = (min(s, (v + 1) * CELL + BORDER) for v, s in zip((column, row), self.level.size))
        out = io.BytesIO()
        self.level.crop((left, top, right, bottom)).save(out, "JPEG", quality=90)
        return out.getvalue()


class Tiles:
    """Cells from the server of STScI, which cuts them in the same way."""

    def __init__(self, width, height, url, kind):
        self.width, self.height, self.url, self.kind = width, height, url, kind
        self.mine = threading.local()

    def whole(self, level):
        from PIL import Image
        size = size_at(self.width, self.height, level)
        image = Image.new("RGB", size)
        for row in range(-(-size[1] // CELL)):
            for column in range(-(-size[0] // CELL)):
                part = Image.open(io.BytesIO(self.cell(level, column, row)))
                image.paste(part, (max(0, column * CELL - BORDER), max(0, row * CELL - BORDER)))
        return image

    def prepare(self, level):
        pass

    def cell(self, level, column, row):
        url = urllib.parse.urlsplit(f"{self.url}/manifest_files/{level}/{column}_{row}.{self.kind}")
        for attempt in range(8):
            try:
                # Each thread keeps its connection, which is faster and less work for the server.
                if getattr(self.mine, "connection", None) is None:
                    self.mine.connection = http.client.HTTPSConnection(url.netloc, timeout=60)
                self.mine.connection.request("GET", url.path, headers={"User-Agent": "star-map-tools"})
                answer = self.mine.connection.getresponse()
                data = answer.read()
                if answer.status == 200 and self.kind == "jpg" and data[:2] == b"\xff\xd8" and data[-2:] == b"\xff\xd9":
                    return data
                if answer.status == 200 and self.kind == "png" and data[:4] == b"\x89PNG" and data[-8:-4] == b"IEND":
                    return self.smaller(data)
                if answer.status in (403, 404):
                    return b""
            except (OSError, http.client.HTTPException):
                pass
            if getattr(self.mine, "connection", None):
                self.mine.connection.close()
            self.mine.connection = None
            time.sleep(2 ** attempt)
        raise RuntimeError(f"cannot download {url.geturl()}")

    def smaller(self, data):
        """PNG takes several times the space."""
        from PIL import Image
        out = io.BytesIO()
        Image.open(io.BytesIO(data)).convert("RGB").save(out, "JPEG", quality=92, subsampling=0)
        return out.getvalue()


class Files:
    """Files of one image with the blocks one after the other."""

    def __init__(self, folder):
        self.folder, self.number, self.out = folder, -1, None
        self.next()

    def next(self):
        if self.out:
            self.out.close()
        self.number += 1
        self.out = open(self.folder / f"{self.number}.bin", "wb")

    def add(self, block):
        if self.out.tell() and self.out.tell() + len(block) > MOST_BYTES:
            self.next()
        at = (self.number, self.out.tell())
        self.out.write(block)
        return at


def pack(name, source, folder, less, parts):
    last = full_level(source.width, source.height) - less
    # Coarser levels have a single cell.
    first = min(last, 8)
    files, levels = folder and Files(folder), []
    missing = total = 0
    started = time.time()
    edge_level = min(EDGE_LEVEL, full_level(source.width, source.height))
    edge = Edge(source.whole(edge_level), edge_level)
    get = lambda level, at: edge.cell(source.cell(level, *at), level, *at)
    with ThreadPoolExecutor(16) as pool:
        for level in range(first, last + 1):
            source.prepare(level)
            columns, rows = (-(-s // CELL) for s in size_at(source.width, source.height, level))
            blocks = []
            for top in range(0, rows, BLOCK):
                for left in range(0, columns, BLOCK):
                    at = [(c, r) for r in range(top, min(rows, top + BLOCK)) for c in range(left, min(columns, left + BLOCK))]
                    part = parts / f"{name}-{level}-{left}-{top}"
                    if part.exists():
                        block = part.read_bytes()
                    else:
                        cells = list(pool.map(lambda p: get(level, p), at))
                        block = struct.pack(f"<{len(cells)}I", *map(len, cells)) + b"".join(cells)
                        unfinished = part.with_suffix(".new")
                        unfinished.write_bytes(block)
                        unfinished.replace(part)
                    missing += struct.unpack_from(f"<{len(at)}I", block).count(0)
                    total += len(at)
                    if files:
                        blocks.append(files.add(block))
            levels.append(blocks)
            print(f"{name}: level {level}, {columns} x {rows} cells, {total} so far, {missing} missing, {time.time() - started:.0f} s", flush=True)
    if files:
        files.out.close()
    return {"width": source.width, "height": source.height, "cell": CELL, "border": BORDER,
            "full_level": full_level(source.width, source.height), "first_level": first, "blocks": levels}


def main():
    options = argparse.ArgumentParser()
    options.add_argument("out", type=Path)
    options.add_argument("--jpegs", type=Path)
    options.add_argument("--full", action="store_true")
    options.add_argument("--less", type=int, default=0)
    options.add_argument("--only")
    options.add_argument("--parts", action="store_true")
    options = options.parse_args()
    # Parts depend on where the pixels came from.
    parts = options.out / "parts" / ("full" if options.full else "jpegs")
    parts.mkdir(parents=True, exist_ok=True)
    index = options.out / "roman.json"
    packed = {i["id"]: i for i in json.loads(index.read_text(encoding="utf-8"))["images"]} if index.exists() else {}
    images = json.loads(IMAGES.read_text(encoding="utf-8"))
    for image in images:
        name = image["id"]
        if name not in options.only.split(",") if options.only else name in packed:
            continue
        if options.full:
            source = Tiles(image["width"], image["height"], image["tiles"], image["format"])
        else:
            source = Jpegs(options.jpegs / f"{name}_highres.jpg")
        if options.parts:
            pack(name, source, None, options.less, parts)
            continue
        folder = options.out / f"{name}-new"
        # What an earlier run left is made again from its parts.
        if folder.exists():
            shutil.rmtree(folder)
        folder.mkdir()
        about = pack(name, source, folder, options.less, parts)
        checksum = hashlib.sha256()
        files = sorted(folder.iterdir(), key=lambda f: int(f.stem))
        for file in files:
            with open(file, "rb") as data:
                while part := data.read(1 << 22):
                    checksum.update(part)
        final = f"{name}-{checksum.hexdigest()[:16]}"
        print(f"{final}: {sum(f.stat().st_size for f in files) / 1e6:.0f} MB", flush=True)
        if (options.out / final).exists():
            shutil.rmtree(folder)
        else:
            folder.rename(options.out / final)
        packed[name] = {k: image[k] for k in ("id", "name", "credit", "credit_url")} | {
            "distance_pc": image.get("distance_pc"), "wcs": place(image["wcs"]), "folder": final} | about
        # In the order of the list: later ones are drawn over earlier ones.
        order = [packed[i["id"]] for i in images if i["id"] in packed]
        text = json.dumps({"format": "photos-2", "images": order}, separators=(",", ":"), ensure_ascii=False)
        index.write_text(text, encoding="utf-8")
        for part in parts.glob(f"{name}-[0-9]*"):
            part.unlink()


if __name__ == "__main__":
    main()
