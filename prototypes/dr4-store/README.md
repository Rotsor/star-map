# dr4-store

A standalone program that turns Gaia DR4 into the files that the app reads. It can also fill a SQLite store, either file by file (offline) or on demand (lazy), to compare ways of doing so. The app does not run it. The designs are in [docs/dr4](../../docs/dr4/offline-population.md).

**Which stars there are, and how far away they are, is decided in [science](../../science/README.md)**, which also downloads the catalogues. This program only packs them.

Run it from this folder. To make all files for a server, which are two sets of [chunk files](../../docs/dr4/chunks.md) with their [haze](../../docs/dr4/haze.md):

```
# in the main folder:
cargo run --release -p science -- fetch --gaia <cache folder> --all yes
cargo run --release -p science -- corrections --gaia <cache folder> --corrections <corrections> --answers <folder>
# here:
cargo run --release -- chunks        --cache <cache folder> --corrections <corrections> --out <new folder> --all yes
cargo run --release -- verify-chunks --out <new folder> [--against <packed files>]
# The light of every star in some views, to compare the web version with, see docs/dr4/perfect-frames.md
cargo run --release -- perfect-frames --chunks <new folder> --views perfect-frames.json --out <frames>
```

The first set is in the folder `dust`, and the second one, for views without dust, in `nodust`. See [Without dust](../../docs/dr4/chunks.md#without-dust). `--bands seen` or `--bands free` makes only one of them.

For the new distances, add `--distvel <folder> --distvel-mode prefer-kinegeo`, or `kinegeo-members` with `--members <folder>`. With `--root <folder> --id <name> --label <text>` instead of `--out`, the files become a version that the desktop app offers when `--dr4-source` is that folder. One version has 2.0 billion stars and 82 GB, and needs up to 80 GB more while it is made. It takes 19 minutes with 12 threads.

`cargo run --release -- haze --chunks <chunk files>` makes only the haze, for chunk files that are already there.

The older packed files, which the app also reads:

```
cargo run --release -p science -- fetch --gaia <cache folder> --all yes        # in the main folder
cargo run --release -- build  --cache <cache folder> --out <new folder> --all yes
cargo run --release -- verify --out <new folder>
```

- `fetch` keeps the needed columns of ESA's files, about 100 GB. Repeat it if files failed: finished ones are skipped.
- `build` needs about 50 GB of free space for a while, and 35 GB for the result. It does not use the network, except for the list of files the first time.
- `layout-sample` and `layouts` simulate how much data typical views need from other ways to cut the stars. The brightness table in the description of chunk files comes from them.
- With `--region 110,0012` instead of `--all yes`, both work on parts of the sky.
- A new column in `COLUMNS` of `science` means fetching everything again.

The SQLite store and the experiments with it:

```
cargo run --release -- offline  --db data/off.db --region 110,0012,32112,7003010
cargo run --release -- lazy     --db data/file.db  --strategy file     --like data/off.db --count 40
cargo run --release -- lazy     --db data/col6.db  --strategy column:6 --like data/off.db --count 2 --source tap
cargo run --release -- compare  --db data/off.db --with data/col6.db --whole yes
cargo run --release -- simulate --db data/off.db
cargo run --release -- pack     --db data/off.db --out data/pack
cargo run --release -- verify   --out data/pack
```

- These commands do not use the cache. Stores and the file list go to `data/`, which git ignores.
- `offline --all yes` fills the full store: 100 GB of downloads and 72 GB on disk.
- `offline` can be stopped and repeated: finished files are skipped.
- `lazy --strategy file` uses the same batches as `offline`, so both can fill one store.
- `--source tap` asks ESA's database, `--source cdn` reads ESA's Parquet files.
- `tools/view_sky_share.py <hpx_tiered folder> <data/_data_file_sizes.txt>` measures how much of the sky a view needs, from the app's DR3 cache.

| File | Contents |
|---|---|
| `model.rs` | cell and 26-byte record of a star |
| `sky.rs` | HEALPix pixels that can hold a cell's stars |
| `build.rs` | makes the packed files from the cache |
| `source_tap.rs` | queries to ESA's database |
| `store.rs` | SQLite store with atomic batches |
| `lazy.rs` | the batch strategies |
| `simulate.rs` | replays the strategies on a filled store, without network |
| `chunks.rs` | makes and verifies the chunk files |
| `haze.rs` | makes and verifies the haze for chunk files |
| `layouts.rs` | simulates other layouts |
| `pack.rs` | the packed files: compresses, checks and verifies them; also makes them from a store |
