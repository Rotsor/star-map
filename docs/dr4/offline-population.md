# Offline population of the DR4 star store

Make the packed files for all stars once from ESA's bulk files, then only serve them. The alternative is [lazy population](lazy-population.md).

**Recommendation: do this.** All of DR4 takes a 100 GB download (16 minutes here), then 9 minutes to build.

> **Status: done** (2026-12-27) with [prototypes/dr4-store](../../prototypes/dr4-store/README.md).
>
> - All 2,813 files were read: 2,000,033,276 rows, exactly the size of ESA's table.
> - 1,856,279,490 stars are in the packed files. The other 143,753,786 (7.2%) have no usable distance.
> - **The current format is now [chunk files](chunks.md)**, made from the same cache in 10 minutes. This page describes the packed files that came before them. Which stars there are, and at what distance, is the same.
> - The second version, `packed-2`, no longer puts distant stars next to the Sun, except among the guesses. See [False stars near the Sun](#false-stars-near-the-sun).

The results are in `data/dr4/` of the main checkout (`data.bak/dr4/` since 2026-12-27), which git ignores. The chunk files are in `D:/dr4-cache/chunks-1`:

| | Size | |
|---|---:|---|
| `packed-2/` | 34.5 GB | the newest packed files |
| `gaia-columns/` | 99 GB | the needed columns of ESA's files, to build again without a download |
| `packed/` | 34.5 GB | the first version, with false stars near the Sun. The app opens it by default. |
| `stars-dust.db` | 71.5 GB | the SQLite store that `packed/` was made from |
| `stars.db` | 56.9 GB | an even older store, without dust |

## What to download

Only the `GaiaSource` folder, at `https://cdn.gea.esac.esa.int/Gaia/gdr4/GaiaSource/`:

| File | Size | Use |
|---|---:|---|
| `_data_file_sizes.txt` | 0.2 MB | list of all files |
| `data/region=*/sector_*/GaiaSource_*.parquet` | 581 GB in 2,813 files | read about 17% of each: 100 GB in total |

Thirteen of the columns are needed: `source_id`, `ra`, `dec`, `parallax`, `parallax_error`, `parallax_over_error`, `phot_g_mean_mag`, `bp_rp`, `distance_gspphot`, `tentative_parallax_bias`, `unreliable_astrometry`, and `ebpminrp` and `ag` for dust.

How the files are laid out (checked on the file list and on sample files):

- The region name is a HEALPix pixel: base pixel in hex, then one base-4 digit per order. The regions tile the sky exactly.
- Stars are sorted by `source_id`, which starts with the HEALPix pixel.
- Each column is stored in pages of 20,000 stars, with an index at the end of the file. So columns, and small parts of the sky, can be read with HTTP range requests.

## How it works

Two commands, `fetch` and `build`:

1. `fetch` downloads the needed columns, exactly as published, into one cache file per file of ESA. About 20 connections reach 110 MB/s, and more did not help.
2. `build` reads a small sample of every cache file, and cuts the cells into about 1,000 parts with similar numbers of stars.
3. It reads all cache files on all processor threads, computes the cell of each star, and appends the stars to one temporary file per part.
4. It sorts and compresses the parts, also on all threads, and writes them in order. Each temporary file is deleted once it is read.

This works because the cell of a star depends on that star alone: a tier from its absolute magnitude, then a cube of that tier's size. An octree that keeps "the 8,192 brightest stars of each node" would need all stars before it could place any. Evenly sized downloads come from the last step instead, which cuts the sorted cells into blocks of 8,192 stars.

Measured on the development PC (12 threads, NVMe disk):

| | With a SQLite store (first version) | `fetch` and `build` |
|---|---:|---:|
| Download | part of the next step | 16 minutes, once |
| Read and sort into cells | 30 minutes | 4 minutes |
| Pack | 19 minutes | 5 minutes |
| **To build again** | **49 minutes** | **9 minutes** |

The SQLite store was slow because of small reads and writes all over one large file. The commands `offline` and `pack` still do it that way.

**Can it be streaming?** Yes: `offline` keeps nothing of ESA's files on disk. With the cache, trying another rule for distances takes 9 minutes, so the disk space is worth it on a PC.

## Disk

| | Size |
|---|---:|
| Packed files, all that is served | 34.5 GB (20.0 to draw, 14.5 for details) |
| Cache | 99 GB |
| Temporary files while building | about 50 GB, which shrink while the packed files grow |

So a server needs about 185 GB to do everything itself. A 100 GB server is enough if the files are built on a PC and only the packed files are uploaded, with room for a second version during updates.

## Steps

1. **Choose the distance rule.** It decides the cell of every star, so changing it means a new `build`. The program uses:
   1. the parallax, minus ESA's bias, if it is at least 5 times its error and not marked as `unreliable_astrometry` (13% of the placed stars);
   2. else `distance_gspphot` (41%);
   3. else a stand-in formula that stays positive for noisy parallaxes (46%). **This is not a scientific distance.** Replace it when a DR4 distance catalogue is published. One is [announced for a talk in January 2027](https://conferences.uoa.gr/event/126/contributions/).
2. **Download:** `science fetch --gaia gaia-columns --all yes`, see [science](../../science/README.md). Repeat it if files failed: finished ones are skipped.
3. **Build:** `dr4-store build --cache gaia-columns --out www --all yes`. It fails if the number of rows is not that of ESA's table, or if the packed stars differ from those that were read. Every block is decoded again and compared before it is written.
4. **Verify:** `dr4-store verify --out www` reads the files back from disk and compares them with the checksum in `manifest.json`.
5. **Make the octree:** `roman-star-map --index-dr4 www` writes `octree.bin` (9.4 MB). This is a command of the app. A server needs the file. For a local folder, the app makes its own when it opens the files for the first time.
6. **Serve** `render.bin`, `detail.bin`, `index.bin`, `octree.bin` and `manifest.json` as static files with range requests. Publish a new version under a new name, then switch.

## Dust

Each star keeps two estimates next to its uncorrected colour and magnitude, one byte each in the drawing record:

| Column | Meaning | Step | Code of 0 | No estimate |
|---|---|---:|---:|---:|
| `ebpminrp` | reddening: true colour = `bp_rp - ebpminrp` | 0.018 mag | 15 | 255 |
| `ag` | dimming: true brightness = `G - ag` | 0.06 mag | 8 | 255 |

- The steps cover all of DR4: -0.272 to 4.269 for `ebpminrp`, -0.486 to 14.471 for `ag`, read from the statistics in all 2,813 files.
- 50.4% of all stars have no estimate. In a sample of 2.6 million, that was every star fainter than G = 20. Within 200 pc it is 74%.
- Stars are sorted into cells, and within cells, by their **uncorrected** absolute magnitude. A corrected star can be many magnitudes brighter. A viewer that corrects for dust but skips stars by the uncorrected order will miss some. Each block would need its brightest corrected magnitude in the index, which only takes a new packing run.
- `extinction_origin`, which names the module behind an estimate, is not stored.

## False stars near the Sun

The real density of stars near the Sun is about 0.1 per cubic parsec. Among stars whose parallax is at least 5 times its error, the first version had:

| Distance | Stars | Per cubic parsec | Fainter than G = 20 |
|---|---:|---:|---:|
| 0-25 pc | 843,270 | 12.9 | 76% |
| 25-50 pc | 929,753 | 2.0 | 77% |
| 50-100 pc | 1,845,333 | 0.50 | 72% |
| 100-150 pc | 2,111,273 | 0.21 | 59% |
| 150-200 pc | 2,446,788 | 0.13 | 47% |

The stars exist, but their parallaxes are wrong: they are really much farther away. ESA's own table has the same excess.

**Cause:** Gaia's position fits fail for faint stars in crowded sky that it scanned few times. ESA marks these fits in the column `unreliable_astrometry`. The second version does not use their parallaxes.

### How we know

Tested on 2% of the sky: 240 random regions, 382,059 stars with a parallax beyond 5 mas in either direction and at least 5 times its error.

- **As many impossible parallaxes.** A negative parallax cannot be real, so negative ones show how often the fit fails. Beyond 40 mas there are 31,969 positive and 32,418 negative ones.
- **They do not move like neighbours.** Typical speeds across the sky, from the listed parallax:

| Parallax | Not flagged | Flagged | Impossible (negative, flagged) |
|---|---:|---:|---:|
| 5-10 mas | 29 km/s | 5.2 km/s | 5.6 km/s |
| 10-20 mas | 30 km/s | 3.7 km/s | 3.9 km/s |
| 20-40 mas | 30 km/s | 3.3 km/s | 3.5 km/s |
| over 40 mas | 29 km/s | 2.8 km/s | 2.8 km/s |

- **They are in the wrong places.** Real neighbours are all over the sky. Over the whole sky, 72% of the impossible parallaxes below -20 mas are in 10 of 768 equal areas. Per million stars there are 2,449 of them in the most crowded areas near the ecliptic, where Gaia scans least often, 469 in equally crowded areas far from it, and about 100 in sparse sky.
- **Few observations.** Half of the false ones fainter than G = 20 were seen in 9 separate periods or fewer, against 32 for bright real neighbours.

That crowding and few scans cause the failures is inferred from where they happen. How a single fit goes wrong was not studied.

### Which rule removes them

Impossible parallaxes that pass a rule show how many false positive ones also pass. Stars from the Gaia Catalogue of Nearby Stars, made from the previous release, show how many real ones are lost: 37,522 were looked up in DR4, and the 96.9% that still have a good nearby parallax are counted here.

| Rule | Over 40 mas: + / - | 10-40 mas: + / - | Known neighbours kept |
|---|---:|---:|---:|
| None | 31,969 / 32,418 | 83,188 / 62,395 | 100% |
| Parallax over 10 times its error | 14,559 / 14,519 | 35,239 / 17,282 | 99.9% |
| `ruwe` < 1.4 | 780 / 745 | 17,145 / 11,049 | 82.8% |
| **Not `unreliable_astrometry`** | **128 / 19** | **6,140 / 441** | **99.4%** |
| Both of the last two | 83 / 0 | 4,564 / 3 | 82.5% |

- With the flag, the density is 0.10 per cubic parsec within 25 pc and 0.08 within 100 pc.
- Over the whole sky it leaves 322,274 stars with parallaxes of 10-200 mas, out of 3,597,390. The Gaia Catalogue of Nearby Stars has 331,312 within about 100 pc.
- `ruwe` is a poor rule: it removes many real double stars and misses many false ones.
- About 7% of the remaining stars at 10-40 mas are probably still false.
- The flag also matters farther out: it marks 49% of the good parallaxes at 100-316 pc, 7% at 316-1,000 pc and 1% at 1,000-3,162 pc.
- ESA says the flag also marks many good fits. Away from the Milky Way's plane (over 20 degrees), 1,851 positive and 366 negative parallaxes of 5-10 mas are flagged, so some real stars at 100-200 pc would be lost.

### What the second version does

- A flagged parallax is never used as a good one. The star gets `distance_gspphot` if it has one. Otherwise it counts as a guess, so no star is lost.
- 13.4 million stars changed: 1.1 million now have a distance from their spectrum, and 12.3 million are guesses.

Stars with a good parallax are now as dense as real neighbours:

| Distance | First version | Second version | Per cubic parsec now |
|---|---:|---:|---:|
| 0-25 pc | 843,678 | 7,351 | 0.11 |
| 25-50 pc | 932,814 | 39,165 | 0.09 |
| 50-100 pc | 1,868,111 | 280,767 | 0.08 |
| 100-150 pc | 2,170,312 | 714,535 | 0.07 |
| 150-200 pc | 2,550,333 | 1,258,679 | 0.06 |

What is left:

- **The guesses still have the false cloud:** 12.5 million of them are within 100 pc of the Sun. The app says so in the hint of `+ Guesses`.
- **A few false stars may remain with `+ Spectrum`.** Within 25 pc it adds 1,983 stars to the 7,351 with a good parallax. It was 189 before, and the others are flagged. ESA's estimate from the spectrum may itself have been misled by the wrong parallax. This was not checked.

## Open points

- Stars without a distance (7.2%) are lost to the 3D map. They could be kept in a separate table for a later distance catalogue.
- ESA lists Gaia data under CC BY-NC 3.0 IGO: a public server needs attribution, and commercial use needs a look at ESA's terms.
- Cubes run from 2,560 pc down to 80 pc. In a small sample, starting at 640, 1,280 or 5,120 pc instead changed the packed size by less than 5%.

## How it was checked

- On five regions, `build` gives the same stars as the SQLite store: the same number, cells and checksum.
- Second version against the first, in a sample of 14.7 million stars: 98% identical, 2% moved from a good parallax to another kind of distance, none changed in any other way, none missing.
- Flags from ESA's database, which is not where the files come from: 232,263 stars compared, all treated as they should be.
- The app's `--check-dr4` counted 58 million stars in 2,400 random cubes, and all counts match its octree.
- Six voxels of the first version hold exactly the same records as live queries to ESA's database. ESA did not answer for a seventh, very crowded one, which had matched in the store without dust.
- 268,794 stars of a sample were compared with ESA's dust values by a separate script: none wrong, and all 259,288 missing values still missing.
- The two full stores agree on 56 million stars in everything but dust.
