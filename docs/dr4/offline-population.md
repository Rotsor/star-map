# Offline population of the DR4 star store

Fill the whole voxel store once from ESA's bulk files, then only serve it. The alternative is [lazy population](lazy-population.md).

**Recommendation: do this.** All of DR4 takes about 100 GB of downloads, half an hour of streaming and 20 minutes of packing. It needs no copy of ESA's files on disk.

> **Status: full run done** (2026-12-27) with [prototypes/dr4-store](../../prototypes/dr4-store/README.md).
>
> - All 2,813 files were read without a failure: 2,000,033,276 rows, exactly the size of ESA's table.
> - 1,856,279,490 stars are in the store. The other 143,753,786 (7.2%) have no usable distance.
> - **Open problem:** millions of stars with false parallaxes surround the Sun. See [False stars near the Sun](#false-stars-near-the-sun).

The results are in `data/dr4/` of the main checkout, which git ignores:

| | Size | |
|---|---:|---|
| `packed/` | 34.5 GB | files for a web server, with dust |
| `stars-dust.db` | 71.5 GB | the store they were made from |
| `stars.db` | 56.9 GB | the first full run, without dust. **The app on `main` reads this one by default, so do not delete it yet.** |

## What to download

Only the `GaiaSource` folder, at `https://cdn.gea.esac.esa.int/Gaia/gdr4/GaiaSource/`:

| File | Size | Use |
|---|---:|---|
| `_data_file_sizes.txt` | 0.2 MB | list of all files |
| `data/region=*/sector_*/GaiaSource_*.parquet` | 581 GB in 2,813 files | read about 17% of each: 100 GB in total |

Twelve of the columns are needed: `source_id`, `ra`, `dec`, `parallax`, `parallax_error`, `parallax_over_error`, `phot_g_mean_mag`, `bp_rp`, `distance_gspphot`, `tentative_parallax_bias`, and `ebpminrp` and `ag` for dust.

How the files are laid out (checked on the file list and on sample files):

- The region name is a HEALPix pixel: base pixel in hex, then one base-4 digit per order. The regions tile the sky exactly.
- Stars are sorted by `source_id`, which starts with the HEALPix pixel.
- Each column is stored in pages of 20,000 stars, with an index at the end of the file. So columns, and small parts of the sky, can be read with HTTP range requests.

## Can it be streaming?

**Yes, and the prototype does it.** Per file: read the index, fetch the twelve columns of one row group in parallel, decode, compute cells, and write the stars to the store in one transaction. Nothing but the store is written to disk.

This works because the cell of a star depends on that star alone: a tier from its absolute magnitude, then a cube of that tier's size. An octree that keeps "the 8,192 brightest stars of each node" would need all stars before it could place any. Evenly sized downloads come from the packing step instead, which cuts the sorted cells into blocks of 8,192 stars.

Measured for the full run with 5 workers, on the development PC (12 threads, 33 GB of free memory):

| | |
|---|---:|
| Reading and storing | 30 minutes |
| Packing, 12 threads | 19 minutes |
| Reading the packed files back and comparing them | 17 seconds |
| Fragments per cell | 1.52 |
| SQLite store | 38.5 bytes per star |
| Packed for serving | 18.6 bytes per star (10.8 to draw, 7.8 for ID and errors) |

Writing to the store is the bottleneck, not the download: 0.6 to 0.8 s per file for most of the run. Packing with one thread would have taken over an hour, because it reads the store in small pieces from all over the file.

## Disk

| | Size |
|---|---:|
| Packed files, all that is served | 34.5 GB (20.0 to draw, 14.5 for details) |
| SQLite store, needed until packing is done | 71.5 GB |
| Both at once | 106 GB |

The store uses 16 KB database pages: 16% larger than with 4 KB, but 28% less time spent writing in a test on 45 regions.

So: a 160 GB server can do everything itself. A 100 GB server is enough if the store is built elsewhere and only the packed files are uploaded, with room for a second version during updates.

## Steps

1. **Choose the distance rule first.** It decides the cell of every star, so changing it means a new run. The prototype uses:
   1. the parallax, minus ESA's bias, if it is at least 5 times its error (14% of the placed stars in a sample);
   2. else `distance_gspphot` (40%);
   3. else a stand-in formula that stays positive for noisy parallaxes (46%). **This is not a scientific distance.** Replace it when a DR4 distance catalogue is published. One is [announced for a talk in January 2027](https://conferences.uoa.gr/event/126/contributions/).
2. **Fill the store:** `dr4-store offline --db stars.db --all yes --jobs 5`. This can run on the server, so that nothing needs to be uploaded.
3. **Watch the write times** in the `PROGRESS` lines. Here they stayed at about 1 s per file or less. Network disks could be much slower, because fragments go to random places in the table. In that case build the store on a PC and upload the packed files.
4. **Repeat the command** after an interruption or if files failed. Each file is one transaction together with its entry in `batch`, and finished files are skipped.
5. **Check the result:** the last line must say 2,813 batches from 2,000,033,276 rows.
6. **Pack:** `dr4-store pack --db stars.db --out www/`. Every block is decoded again and compared before it is written. Then `dr4-store verify --out www/` reads the files back from disk and compares them with the checksum in `manifest.json`. Add the summed light of each octree node here, for the haze of stars that are not loaded.
7. **Serve** `render.bin`, `detail.bin`, `index.bin` (9 MB) and `manifest.json` as static files with range requests. Publish a new version under a new name, then switch.
8. **Delete the SQLite store**, or keep it to rebuild with other settings.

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

The real density of stars near the Sun is about 0.1 per cubic parsec. Among stars whose parallax is at least 5 times its error, the store has:

| Distance | Stars | Per cubic parsec | Fainter than G = 20 |
|---|---:|---:|---:|
| 0-25 pc | 843,270 | 12.9 | 76% |
| 25-50 pc | 929,753 | 2.0 | 77% |
| 50-100 pc | 1,845,333 | 0.50 | 72% |
| 100-150 pc | 2,111,273 | 0.21 | 59% |
| 150-200 pc | 2,446,788 | 0.13 | 47% |

So nearly all stars shown within 50 pc are not really there. This comes from the catalogue, not from the store: ESA's own table has 3,635,399 stars with a parallax above 10 mas and at least 5 times its error, and the store has 3,618,356 within 100 pc.

The parallax error alone cannot tell them apart. Another quality column is probably needed, such as `ruwe`, or a rule that combines several. That means finding a good rule first, then one more full run.

## Open points

- Stars without a distance (7.2%) are lost to the 3D map. They could be kept in a separate table for a later distance catalogue.
- ESA lists Gaia data under CC BY-NC 3.0 IGO: a public server needs attribution, and commercial use needs a look at ESA's terms.
- Cubes run from 2,560 pc down to 80 pc. In a small sample, starting at 640, 1,280 or 5,120 pc instead changed the packed size by less than 5%.

## How it was checked

- Six voxels of the store with dust hold exactly the same records as live queries to ESA's database. ESA did not answer for a seventh, very crowded one, which had matched in the store without dust.
- 268,794 stars of a sample were compared with ESA's dust values by a separate script: none wrong, and all 259,288 missing values still missing.
- The two full stores agree on 56 million stars in everything but dust.
