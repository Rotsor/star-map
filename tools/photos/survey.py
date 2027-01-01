"""Copies a survey from its server as WebP, for servers that are not made for many visitors.

    python tools/photos/survey.py https://www.simg.de/nebulae3/dr0_1/tc8 5 <folder>/nsns-dr0.1-tc8

It has to be a HiPS that may be copied. The names and the layout stay the same, and missing cells are not there either. It can be
run again and goes on where it stopped.
"""
import io
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

# At this quality, the difference to the originals is below the noise of the sky.
QUALITY = 94
# The server belongs to one person.
CONNECTIONS = 6


def fetch(url):
    for attempt in range(6):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "star-map-tools"}), timeout=60) as answer:
                return answer.read()
        except urllib.error.HTTPError as e:
            if e.code == 404:
                return None
            problem = e
        except OSError as e:
            problem = e
        time.sleep(2 ** attempt)
    raise problem


def convert(job):
    """Whether the server has this cell."""
    from PIL import Image
    url, out, order, number = job
    place = f"Norder{order}/Dir{number // 10000 * 10000}/Npix{number}"
    file = out / f"{place}.webp"
    if file.exists():
        return True
    data = fetch(f"{url}/{place}.png")
    if data is None:
        return False
    image = Image.open(io.BytesIO(data))
    image.load()
    file.parent.mkdir(parents=True, exist_ok=True)
    part = file.with_suffix(".part")
    image.save(part, "WEBP", quality=QUALITY, method=4)
    part.replace(file)
    return True


def main():
    url, last, out = sys.argv[1].rstrip("/"), int(sys.argv[2]), Path(sys.argv[3])
    started, there = time.time(), list(range(12))
    total = 0
    with ThreadPoolExecutor(CONNECTIONS) as pool:
        for order in range(last + 1):
            found = list(pool.map(convert, [(url, out, order, n) for n in there]))
            cells = [n for n, is_there in zip(there, found) if is_there]
            total += len(cells)
            print(f"order {order}: {len(cells)} cells, {time.time() - started:.0f} s", flush=True)
            # A cell is there if any finer one inside of it is.
            there = [4 * n + i for n in cells for i in range(4)]
    size = sum(f.stat().st_size for f in out.rglob("*.webp"))
    print(f"{total} cells, {size / 1e9:.2f} GB")


if __name__ == "__main__":
    main()
