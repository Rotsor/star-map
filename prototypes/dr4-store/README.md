# dr4-store

A standalone prototype that fills a voxel star store from Gaia DR4, either file by file (offline) or on demand (lazy). The app does not run it, but reads the stores it makes. The designs are in [docs/dr4](../../docs/dr4/offline-population.md).

Run it from this folder. Downloads stay in memory; stores and the file list go to `data/`, which git ignores.

```
cargo run --release -- offline  --db data/off.db --region 110,0012,32112,7003010
cargo run --release -- lazy     --db data/file.db  --strategy file     --like data/off.db --count 40
cargo run --release -- lazy     --db data/col6.db  --strategy column:6 --like data/off.db --count 2 --source tap
cargo run --release -- compare  --db data/off.db --with data/col6.db --whole yes
cargo run --release -- simulate --db data/off.db
cargo run --release -- pack     --db data/off.db --out data/pack
cargo run --release -- verify   --out data/pack
```

- `offline --all yes` fills the full store: 100 GB of downloads and 72 GB on disk.
- `offline` can be stopped and repeated: finished files are skipped.
- `lazy --strategy file` uses the same batches as `offline`, so both can fill one store.
- `--source tap` asks ESA's database, `--source cdn` reads ESA's Parquet files.
- `tools/view_sky_share.py <hpx_tiered folder> <data/_data_file_sizes.txt>` measures how much of the sky a view needs, from the app's DR3 cache.

| File | Contents |
|---|---|
| `model.rs` | distance, cell and 26-byte record of a star |
| `sky.rs` | HEALPix pixels that can hold a cell's stars |
| `source_cdn.rs` | column and page reads from ESA's Parquet files over HTTP |
| `source_tap.rs` | queries to ESA's database |
| `store.rs` | SQLite store with atomic batches |
| `lazy.rs` | the batch strategies |
| `simulate.rs` | replays the strategies on a filled store, without network |
| `pack.rs` | rewrites a store as static files for a web server |
