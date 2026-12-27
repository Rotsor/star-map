# Lazy population of the DR4 star store

Fetch stars from ESA when someone first looks at a voxel, and keep them. The alternative is [offline population](offline-population.md).

**Verdict:** workable, and fast for single voxels. But a *view* is not a single voxel: most views need stars from much of the sky, so a few of them trigger most of the offline download anyway. Use lazy population to start showing stars before the offline run is finished, or if the server cannot hold 35 GB. Not instead of the offline run.

**Status (2026-12-27):** all strategies below work in [prototypes/dr4-store](../../prototypes/dr4-store/README.md). The app does not use them. The offline run has been done since, so this is only of use for a smaller server. The measurements are from before the columns for dust and unreliable parallaxes were added, which make downloads about 7% larger.

## Two sources at ESA

| | Database (TAP queries) | Parquet files (CDN) |
|---|---|---|
| First new voxel, measured | 5-14 s | 0.2-1 s |
| Can filter by | sky, distance, magnitude | sky only, in pages of 20,000 stars |
| Work for ESA | a scan of the sky patch, on a server that often answered "overloaded" | a file download |
| Limits | silently cuts results at 50,000 rows unless `MAXREC` is sent | none seen |

**Use the files.** Then "duplicate work at ESA" is only repeated downloads, and the database is not involved at all.

## The trade-off

A star's ID gives its place in the sky, not its distance. So ESA must read a patch of sky at *all* distances to find one voxel in it. The choice is how much of what was read to keep.

- **Simulated** on 2.6 million stars from four regions. "First request" is the median of 300 random voxels. "Worst case" is how often each star is read at ESA once every voxel has been asked for.
- **Kept per star needed** counts all stars a request returns, for each star of the voxel. They are not lost: they fill other voxels.
- **Whole sky** is the number of batches until everything is stored.
- **Seconds** are live measurements for two voxels about 2 and 2.6 kpc away, or for 40 voxels from the files. They vary a lot with the load on ESA's database.

| Batch | Read at ESA, first request | Kept per star needed | Worst case | Whole sky | Database | Files |
|---|---:|---:|---:|---:|---:|---:|
| **A. Voxel only** | 78,000 stars | 13 | **2,960x** | 7.7 million | 14, 5 s | - |
| **B. Sky pixel, 8 distance shells** (order 6) | 46,000 | 317 | 8x | 393,000 | 13, 14 s | - |
| **C. Sky pixel, 3 magnitude slices** (order 6) | 62,000 | 2,400 | 3x | 147,000 | 12, 10 s | - |
| **D8. Sky pixel**, order 8 | 22,000 | 1,400 | 1x | 786,000 | - | 0.5 s, at most 2.3 s |
| **D6. Sky pixel**, order 6 | 45,000 | 3,000 | 1x | 49,000 | 7, 6 s | 0.2 s, at most 0.8 s |
| **D5. Sky pixel**, order 5 | 80,000 | 5,700 | 1x | 12,000 | 12 s | - |
| **E. Whole ESA file** | 590,000 | 36,000 | 1x | 2,813 | - | 0.5-1.0 s per new file |

What this shows:

- **A is the worst choice.** It keeps the disk small, but saves no time, because reading the sky patch is the slow part. Neighbours along the line of sight repeat it thousands of times.
- **Any fixed grid of batches bounds the repeated work**: by the number of shells or slices, or 1 without them.
- **B and C buy a smaller store, not speed.**
- **D and E never read a star twice from the database.** With the files, small pixels do repeat some work: a page of 20,000 stars is the least one can read, and every request reads the file's index again. Measured bytes per star kept: 50 for E, 169 for D6, 445 for D8.
- **Order 6 to 8 on the files is quickest per voxel. E is hardly slower, simpler, and wastes nothing.**

**Best point: E, whole files.** Its batches are the same as the offline run's, so both can fill one store.

## Where lazy population breaks down

**Voxels near the Sun.** They span a large part of the sky, whatever the strategy:

| Voxel | Distance | Files needed | Download |
|---|---:|---:|---:|
| 80 pc | 50 pc | 460 | 15 GB |
| 80 pc | 200 pc | 49 | 1.6 GB |
| 80 pc | 1,000 pc | 8 | 0.3 GB |
| 80 pc | 3,000 pc | 4 | 0.14 GB |
| 640 pc | 1,000 pc | 148 | 4.9 GB |

**Whole views.** Files that hold at least one visible star, from the app's DR3 cache (G < 15.2, so these are lower limits):

| Camera | Limit | 60° view | All directions |
|---|---:|---:|---:|
| At the Sun, towards the centre | 11 | 37 GB | 93 GB |
| 1 kpc above the plane, looking down | 9 | 1 GB | 53 GB |
| 1 kpc above the plane, looking down | 11 | 87 GB | 93 GB |
| 5 kpc towards the centre | 11 | 18 GB | 85 GB |

At the speed measured for the offline run (about 95 MB/s), the first view from the Sun would take over 6 minutes.

## Making it usable: a bright seed

Load all stars brighter than some G, seen from Earth, in advance. Then only stars close to the camera are missing: a star fainter than G = S can appear brighter than m only if it is nearer to the camera than 10^(-(S-m)/5) times its distance from the Sun. Seen from the Sun, those stars lie in a small circle around the camera's direction, **however far away the camera is**:

| Seed | Seed size, packed | Circle at limit 11 | Average download per new place | At limit 13 |
|---|---:|---:|---:|---:|
| G < 15 | 0.6 GB | 9.1° | 0.6 GB | 3.8 GB |
| G < 16 | 1.3 GB | 5.7° | 0.2 GB | 1.5 GB |
| **G < 17** | **2.6 GB** | **3.6°** | **0.1 GB, about 1 s** | 0.6 GB |
| G < 18 | 5.1 GB | 2.3° | 0.04 GB | 0.2 GB |

These are calculated, not tested. Downloads are averages over the sky: the Milky Way's plane needs several times more. Whole files also round small circles up to at least one file (about 33 MB).

The catch: the files cannot be filtered by magnitude, so **making the seed reads all 93 GB as well**. It saves disk, not downloading.

## Steps

1. **Use one store for both ways:** `lazy --strategy file` and `offline` write the same batches. Tested: a lazy request continued a store started offline.
2. **Make the seed** with an offline run that keeps only G < 17. This filter is not written yet. Seed stars must be skipped when their file is loaded later, for example by storing the seed as its own table and dropping G < 17 from file batches.
3. **On a request,** list the files whose region can hold stars of the wanted voxels (`sky::cover`), and drop the ones already in `batch`.
4. **Load the missing files,** nearest to the camera first, at most 4 at a time for the whole server. Two users who need the same file must share one download: keep a table of running downloads by file name.
5. **Answer at once** with what is there, and mark incomplete voxels so the app can draw them as unknown. It already has such a mode.
6. **Use idle time to load the remaining files.** After about half an hour on a fast connection, this has become the offline run.
7. **If disk is limited,** delete the batches used least recently, but never the seed. This needs an index on `batch` and is not in the prototype.

## Pitfalls found on the way

- **50,000-row limit.** Without `MAXREC`, ESA returns exactly 50,000 rows and no error. The prototype now sends it, and rejects results of exactly that size.
- **Missing bias values.** About 5% of the parallaxes have no `tentative_parallax_bias`. A plain subtraction in the query drops those stars without a warning.
- **Many small queries.** Each costs seconds before the first star arrives. Merge neighbouring pixels into one query and split the result locally.
- **Dropped connections and "overloaded" answers** are common on the database. Retry with pauses.

## How it was checked

- For every strategy in the table, the requested voxels held exactly the same records as in the offline store.
- For D and E, all stars in the shared sky were compared too: up to 1.5 million, all identical. The database and the files give the same values.
- All 2.6 million sample stars lie inside the sky area computed for their voxel.
- Not tested: several users at once, voxels right around the Sun, eviction, and the seed.
