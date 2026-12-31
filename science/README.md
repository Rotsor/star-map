# science

Every decision about which stars are in the map, and where. Everything else in this repository only stores and draws the result.

**[DISTANCES.md](DISTANCES.md) explains the decisions**: how far away each star is in the three versions of the map, why, and which publication says so.

| File | Contents |
|---|---|
| [star.rs](src/star.rs) | which columns are used, and how a star gets its place and brightness |
| [distance.rs](src/distance.rs) | how far away it is, in each version |
| [members.rs](src/members.rs) | members of the Magellanic Clouds and of globular clusters |
| [bright.rs](src/bright.rs), [bright_stars.csv](src/bright_stars.csv) | bright stars that are shown instead of those in the star files, and which parallax they have |
| [corrections.rs](src/corrections.rs) | known mistakes in the main table of Gaia DR4, and what is used instead |
| [parallax_bias.rs](src/parallax_bias.rs) | the small error that all parallaxes share, by ESA's recipe |
| [hipparcos.rs](src/hipparcos.rs) | how stars of Hipparcos are found in Gaia |
| [files.rs](src/files.rs) and `files/` | downloads and reads the published catalogues. It decides nothing |
| [main.rs](src/main.rs), [measure.rs](src/measure.rs) | the program below |

The rules depend on no other package. The app uses only them (`default-features = false`). [dr4-store](../prototypes/dr4-store/README.md) also uses the files, to pack the stars for the app.

## Repeat it from the published files

From the main folder. The downloads need 130 GB, and take about half a day.

1. **Gaia DR4 and the new distances.** Repeat this if something failed. Finished files are skipped.
   ```
   cargo run --release -p science -- fetch --gaia data/gaia-columns --distances data/gdr4distvel --all yes
   ```
2. **Members.** Download `members.parquet` from [Zenodo](https://zenodo.org/records/25562149) in a browser. The program checks that it is the right version, and gets ESA's list itself.
   ```
   cargo run --release -p science -- members --members data/members --cluster-members members.parquet
   ```
3. **Are the downloads complete?**
   ```
   cargo run --release -p science -- check --gaia data/gaia-columns --distances data/gdr4distvel
   ```
4. **Corrections** of known mistakes in ESA's main table. This asks ESA's archive some questions, which can take an hour, downloads parts of two tables about double stars, and looks for stars that are there twice.
   ```
   cargo run --release -p science -- corrections --gaia data/gaia-columns --corrections data/corrections --answers data/answers
   ```
5. **Decide where each star is**, in all three versions. With `--out <folder>`, it also writes the stars as Parquet files, which Python and most other tools can read. For the whole sky, that needs about 300 GB.
   ```
   cargo run --release -p science -- ingest --gaia data/gaia-columns --corrections data/corrections --distances data/gdr4distvel --members data/members --all yes
   ```

   This is the result, from 2026-12-31. The checksum only depends on which stars there are and where, not on their order:

   | | Current distances (`none`) | New distances (`prefer-kinegeo`) | Clusters and Clouds in place (`kinegeo-members`) |
   |---|---:|---:|---:|
   | Stars | 1,856,175,261 | 1,999,914,541 | 1,999,914,541 |
   | Good parallax | 246,545,120 | 246,545,120 | 246,473,143 |
   | Estimated | 752,418,728 | 1,132,072,090 | 1,132,477,863 |
   | Unreliable | 857,211,413 | 621,297,331 | 620,963,535 |
   | Left out, besides the 118,735 that ESA has twice or by mistake | 143,739,280 | 0 | 0 |
   | Of these stars: without a distance | 0 | 143,739,284 | 143,739,284 |
   | Of these stars: members | 0 | 0 | 16,988,780 |
   | Checksum | `b9ac94288a7982e7` | `fc9bd9acd9801ba0` | `3b348bc88768cce8` |

To try it with a small part of the sky, use `--sky 309.1,14.97` instead of `--all yes` in steps 1 and 5. That is Omega Centauri.

`dr4-store chunks` makes the files for the app. It reads and decides with the same code, so it gets the same stars.

## Other commands

- `measure` compares the distances with each other and with clusters and galaxies whose distance is known. The numbers in DISTANCES.md come from there.
- `clusters` makes [globular_clusters.csv](src/globular_clusters.csv) again, from `clusters.parquet` on Zenodo and the saved [page of Baumgardt et al.](https://people.smp.uq.edu.au/HolgerBaumgardt/globular/parameter.html)

- `bright --answers <folder> --out science/src/bright_stars.csv` makes the list of bright stars again. It asks ESA's archive for nine tables, and keeps the answers in the folder.

## Changing a decision

1. Change the rule, its test and DISTANCES.md, with the source.
2. Run `ingest` and `measure`, and update the numbers.
3. Make new star files with `dr4-store chunks`. Files that are finished keep the old decision.

The list of bright stars is part of the app. Changing it only needs a new version of the app, and new [names](../docs/star-names.md) if other stars are on it.
