# Distances from gdr4distvel

[gdr4distvel](https://dc.g-vo.org/tableinfo/gdr4distvel.main) is a catalogue by Bailer-Jones and Malhan with distances for 1.86 billion stars of Gaia DR4. Its *kinegeometric* distances combine the parallax, the motion of the star, and a model of where the Milky Way has its stars and dust. `dr4-store` can download it and use it for new star files. Nothing on the server uses it yet.

`--distvel-mode prefer-kinegeo` makes two groups:

- **Plausible:** all stars that ESA does not mark as unreliable, at their kinegeometric distance.
- **+ Unreliable:** those that ESA marks, and stars without any distance, on a sphere of 110 kpc around the Sun.

## Measured (2026-12-30)

With `compare-distvel` and `known-distances`, in the parts of the sky that were downloaded.

**Good for the Milky Way itself:**

- Where the parallax is at least ten times its error, 98% of the new distances are between 10% smaller and 6% larger than those from the parallax alone.
- Toward M7 and the bulge behind it, stars whose distance is from their spectrum have a median of 2.8 kpc now, and 7.4 kpc in gdr4distvel, where the bulge is.
- Of the stars that ESA marks, far fewer are wrongly close to the Sun: 284 instead of 7,667 within 100 pc in one region away from the disk (`100`), and about half as many toward M7.

**Bad for everything outside of its model.** The catalogue assumes that each source is a star of our Galaxy and says so. Medians in pc of the stars in the middle of each object, without guesses:

| Object | True distance | Now | prefer-kinegeo |
|---|---:|---:|---:|
| M67 (open cluster) | 860 | 841 | 854 |
| M5 | 7,480 | 5,123 | 2,446 |
| M13 | 7,420 | 5,328 | 3,679 |
| M92 | 8,500 | 5,830 | 3,131 |
| M3 | 10,180 | 5,786 | 3,272 |
| M15 | 10,710 | 5,246 | 4,393 |
| M2 | 11,690 | 5,315 | 2,972 |
| Large Magellanic Cloud | 49,600 | 5,816 | 2,140 |

From Earth, all of this looks the same. From elsewhere, the Magellanic Cloud becomes a swarm of 0.9 million dim stars about 2 kpc from the Sun in this one field, up from 0.35 million at 6 kpc.

**The plausible distances are often just the model.** ESA's mark is about the quality of the measurement, not about the size of the error. Where the parallax is less than twice its error, the distance is mostly what the model expects. That is 34 to 43% of the plausible stars away from the disk, 67% toward M7, and 92% toward the Large Magellanic Cloud.

**ESA marks many good stars in crowded places.** Toward M7 it marks 59% of the stars with a parallax. Their distances are spread like those of the others, and only 2.5% are within 100 pc. Without them, the plausible group has a fifth fewer stars there than now.

## Before new star files are made

1. **Download the range of each distance too** (`r_lo_kinegeo` and `r_hi_kinegeo`). `fetch-distvel` does so since 2026-12-30, and replaces older files without it last. The first group can then mean that the distance itself is known, for example to 30%.
2. **Put known objects where they are:** stars of the Magellanic Clouds and of globular clusters, by their place and motion on the sky.
3. **Keep marked stars** in the first group if their distance is well known otherwise, or not suspiciously small.
4. **Say in `manifest.json` where the distances come from.** The app calls the second kind `from spectrum`, which would be wrong. Only `catalog.json` says it now, which the web version does not read.
5. **Let the web version read `haze-all.json`.** It only knows `haze.json`.
