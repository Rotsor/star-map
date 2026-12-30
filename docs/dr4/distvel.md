# Distances from gdr4distvel

[gdr4distvel](https://dc.g-vo.org/tableinfo/gdr4distvel.main) is a catalogue by Bailer-Jones and Malhan with distances for 1.86 billion stars of Gaia DR4. Its *kinegeometric* distances combine the parallax, the motion of the star, and a model of where the Milky Way has its stars and dust. `dr4-store` can download it and use it for new star files. Nothing on the server uses it yet.

## Versions

`catalog.json` lists versions of the star files, and the desktop app shows them as `Version` when `--dr4-source` is the folder with that file.

| Version | `--distvel-mode` | Distances |
|---|---|---|
| Current | `none` | a parallax known to 20%, else ESA's estimate from the spectrum, else a rough guess |
| New | `prefer-kinegeo` | those of gdr4distvel for all stars that it has |
| New, with members | `kinegeo-members` | the same, but stars on published lists of the Magellanic Clouds and of globular clusters are there |

**We do not make up rules about distances.** Each comes from a publication:

| Decision | Source |
|---|---|
| Distances of single stars | `r_med_kinegeo` of gdr4distvel. The [method](https://arxiv.org/abs/2611.17231) and the [model of the Milky Way](https://arxiv.org/abs/2612.23146) are published, the paper about the catalogue is not yet (2026-12-30) |
| Which stars are in the Clouds | ESA's table `gaiadr4.lmc_smc_members`, with a score above 0.01 as in [its paper](https://arxiv.org/abs/2612.04025) |
| Large Cloud | in the plane of its disc, as in that paper: 49.5 kpc away, tilted by 28.5°, with the major axis at 318° |
| Small Cloud | 62.8 kpc away, as in that paper |
| Depth of the Clouds | normally distributed along the line of sight: 3.44 kpc for the Large Cloud and 4.23 kpc for the Small one, the [measured](https://arxiv.org/abs/0809.4362) standard deviations for their disks |
| Which stars are in globular clusters | the list of [Hunt et al. 2026](https://arxiv.org/abs/2612.39517) ([files](https://zenodo.org/records/25562149)), with a probability above 0.5, which they use too |
| Distances and sizes of globular clusters | the [table](https://people.smp.uq.edu.au/HolgerBaumgardt/globular/parameter.html) of Baumgardt et al., for 157 of the 174 in the list. The others are mostly candidates, and stay where gdr4distvel has them |
| Depth in globular clusters | a Plummer sphere with the projected half-light radius of that table |
| Bright stars that ESA marks | the distance from [Hipparcos](https://www.cosmos.esa.int/web/hipparcos), if its parallax is known to better than 20%, the same rule as for the stars of DR3. The others are only in *+ Unreliable* |

**Our own choices** are only about what is shown:

- **Two groups.** *Plausible* has the stars that ESA does not mark as unreliable, and members of the Clouds and clusters. *+ Unreliable* also has those that ESA marks, and those without any mark, because ESA could not decide. ESA [warns](https://gea.esac.esa.int/archive/documentation/GDR4/Gaia_archive/chap_datamodel/sec_dm_main_source_catalogue/ssec_dm_gaia_source.html) that many marked ones are fine.
- **Stars without a distance** are on a sphere of 110 kpc around the Sun, in *+ Unreliable*, so that their light is there in the view from Earth.
- **The depth of a single star is drawn by its ID.** Gaia cannot measure it. At one distance for all, the Clouds and clusters would be flat. A Plummer sphere is a common model of a cluster, but not the only one. The authors say that stars of different kinds add to the measured depth, so the Clouds may be thinner.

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

## Why not the distance from the spectrum

ESA's `distance_gspphot` is the second choice in the current files. An earlier plan for the new ones was to use it for the stars that ESA marks as unreliable, because it seemed independent of a wrong parallax. **It is not:** [ESA's description](https://gea.esac.esa.int/archive/documentation/GDR4/Data_analysis/chap_cu8par/sec_cu8par_apsis/ssec_cu8par_apsis_gspphot.html) has the parallax among its inputs, with more weight than in DR3. It also says that the published uncertainties are too small to be trusted.

`marked-distances` compares both, in one of 28 files:

- **Closer to the Sun than 100 pc**, where nearly all marked stars are wrong, are 441 of the marked stars by spectrum, and 3,750 of the same ones by gdr4distvel. So it helps those that have it.
- **Only 7% of the marked stars have it.** All marked stars within 100 pc would go from 103,459 to 100,150.
- **Toward the bulge it is worse.** Half of the marked stars toward M7 that have it are closer than 2.1 kpc by it, and half of all marked ones there closer than 7.2 kpc by gdr4distvel. Most stars there are in the bulge, about 8 kpc away.
- **In globular clusters it is better**, for stars without a mark as well: 26% of those in M5 are within 20% of the true distance, and 3% by gdr4distvel. Lists of members solve that better than either.

No star has a spectrum distance but none from gdr4distvel, because both need a parallax.

## With members of clusters and Clouds

ESA's list has 14,013,185 stars of the Large Cloud and 2,356,728 of the Small one, the numbers in the paper. Our plane differs from the coordinates in that table by 2.5% of the distance from the centre in the median, probably because those use older angles.

Stars in the middle of both, within 20% of the true distance:

| | Now | prefer-kinegeo | kinegeo-members |
|---|---:|---:|---:|
| Large Cloud, Plausible | 5.5% | 0% | 78% |
| Large Cloud, + Unreliable | 1.8% | 0% | 34% |
| Small Cloud, Plausible | 5.2% | 0% | 71% |
| Small Cloud, + Unreliable | 2.1% | 0% | 49% |
| M13, Plausible | 23% | 10% | 57% |
| M13, + Unreliable | 12% | 6% | 25% |
| M5, Plausible | 21% | 2% | 70% |
| M5, + Unreliable | 12% | 1% | 27% |
| Omega Centauri, Plausible | 17% | 20% | 71% |
| Omega Centauri, + Unreliable | 3% | 2% | 6% |

The lists end at magnitude 20.5 for the Clouds and 20 for clusters, and lack many stars in crowded places. Those stay where gdr4distvel has them, a few kpc from the Sun. So most of the stars of the crowded Omega Centauri are not in it with *+ Unreliable*.

## How to make them

```powershell
dr4-store fetch-distvel --out D:/dr4-cache/gdr4distvel --cache gaia-columns --all yes
dr4-store check-distvel --distvel D:/dr4-cache/gdr4distvel --cache gaia-columns
dr4-store fetch-members --out D:/dr4-cache/members --clusters members.parquet
dr4-store chunks --root D:/dr4-cache --id with-members --label "New distances, clusters and Clouds in place" --cache gaia-columns --distvel D:/dr4-cache/gdr4distvel --distvel-mode kinegeo-members --members D:/dr4-cache/members --all yes
```

The distances take about 10 hours and 30 GB. `check-distvel` found all 1,852,748,614 stars that have a parallax in ESA's files, and 3,536,522 more. Those match a [known issue](https://www.cosmos.esa.int/web/gaia/dr4-known-issues) of DR4: nearly 3 million binary stars lack their parallax there.

A version has 2.0 billion stars, needs about 80 GB, and about 40 GB more while it is made.

## Not done yet

- **Dwarf galaxies.** The list of Hunt et al. has members of 25 of them, such as the one in Sagittarius. Their stars are too close to the Sun.
- **The website** only reads `haze.json`, and cannot switch between versions.
