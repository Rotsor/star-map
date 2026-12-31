# How far away the stars are

Gaia measures where a star is on the sky very well, but its distance only through a tiny yearly shift, the *parallax*. For most of the two billion stars, the error of the parallax is about as large as the parallax itself. So the map has to decide where to put them. This page says how each version of the map does that, and why.

Each decision is marked:

- 📄 **Published**: it follows a paper or ESA's documentation.
- ✋ **Ours**: no publication says this. These decide what is shown and how, or fill in where nothing better exists.

The code is in [distance.rs](src/distance.rs), [members.rs](src/members.rs), [bright.rs](src/bright.rs), [hipparcos.rs](src/hipparcos.rs), [corrections.rs](src/corrections.rs) and [star.rs](src/star.rs). There is no second copy of these rules.

| Version | Short answer | Name in files |
|---|---|---|
| [Current distances](#version-1-current-distances) | only what is in Gaia DR4 itself | `none` |
| [New distances](#version-2-new-distances) | a catalogue that also uses the motions of the stars and a model of the Milky Way | `prefer-kinegeo` |
| [New distances, clusters and Clouds in place](#version-3-clusters-and-clouds-in-place) | the same, but members of globular clusters and the Magellanic Clouds are there | `kinegeo-members` |

The map shows the last one unless one chooses another under *Star Data & Downloads*. It is the only one with both the Milky Way and the objects around it where they are thought to be.

## Measured, estimated and unreliable

In every version, the map shows either the stars with a *Measured* or *Estimated* distance or, with *+ Unreliable*, all of them. *Measured* means that the parallax decides the distance, and *Estimated* that a spectrum, a model of the Milky Way or a list of members does.

ESA got the position and the parallax of a star from one of several calculations, and the column `astrometry_origin` says from which. Each has its own rule for a *sound* measurement, by [Hunt et al. 2026](https://arxiv.org/abs/2612.39517) (Sect. 2):

| Calculation | Stars | Sound if | Measured or estimated |
|---|---:|---|---:|
| the usual one, for single stars | 95% | 📄 ESA marks it as fine | 76% |
| for stars close to a brighter one (`gaia_source_environment`) | 4% | 📄 it is not marked, and the error of the parallax is below 0.2 mas | 45% |
| with the orbit or curved path of a double star (`nss_…`) | 0.4% | ✋ always | 100% |
| for the most crowded places (`crowded_field_source`) | below 0.1% | 📄 never: the errors are much larger | 0% |

- 📄 **ESA's mark** is `unreliable_astrometry`. Without it, millions of distant stars would be next to the Sun, because a wrong parallax is often a large one. [ESA says](https://gea.esac.esa.int/archive/documentation/GDR4/Gaia_archive/chap_datamodel/sec_dm_main_source_catalogue/ssec_dm_gaia_source.html) that many marked stars are fine. So they are not deleted, only in the second group.
- 📄 **An empty mark** says that something was missing to decide it. For the usual calculation, that is not good enough. For most of the others it is always empty, and means nothing.
- ✋ **Two groups with these names.** ESA does not say how a map should show marked stars.
- ✋ **Two cuts of that paper are left out:** stars fainter than magnitude 20, and those with `astrometric_gof_al` above 5, which says how well the calculation fits. They make the search for clusters cleaner. For most double stars, the second one is the only cut that the paper has. That is why their rule is marked as ours.

## For every star

- 📄 **All stars of Gaia DR4 are read**, 2,000,033,276 in all. None is filtered out for being faint or badly measured. Only those that ESA has twice or by mistake are [left out](#mistakes-in-esas-main-table).
- 📄 **Parallaxes are corrected** for the small error that all of them share, about 0.05 mas, by ESA's `tentative_parallax_bias`. Only version 1 calculates a distance from this. The catalogue in version 2 has its own.
   - 📄 For stars close to a brighter one, ESA does not give that number, but [says](https://arxiv.org/abs/2612.02792) (Sect. 6.1) to calculate it as for the others. We do, with [ESA's recipe](https://github.com/esa/gaia-dr4-parallax-bias-correction). It needs a colour, which becomes a wavenumber by Eq. 3 of [Lindegren et al. 2021](https://arxiv.org/abs/2012.03380). That is from the release before, and still fits DR4 to 0.007 per μm.
   - ✋ For the few in the most crowded places, it counts as zero. Their errors are much larger than that, and they are never *Measured* by it.
- 📄 **The place** is the direction times the distance, turned to the axes of the Galaxy with the standard matrix of the [Hipparcos catalogue](https://www.cosmos.esa.int/web/hipparcos) (Vol. 1, Sect. 1.5.3).
- 📄 **The true brightness** follows from the brightness on the sky and the distance. A wrong distance makes it wrong too, in just the way that the star looks right from Earth.
- **Dust** is not corrected, unless views without dust are chosen. Those use 📄 ESA's estimates `ag` and `ebpminrp`, which about half of the stars have. ✋ The others stay as they are.
- 📄 **The colour of stars without one**, about 15%, is `BP - RP = 1.41`. That is what ESA assumes for them (1.43 per μm, [the mean of faint stars](https://arxiv.org/abs/2612.03167), and nearly all of these are faint), by the same Eq. 3.
- ✋ **Stars without a brightness** are left out: there is nothing to draw.
- ✋ **Nothing is farther than 100,000 pc**, except stars without a distance in versions 2 and 3.

### Mistakes in ESA's main table

ESA has a [list of known mistakes](https://www.cosmos.esa.int/web/gaia/dr4-known-issues) in DR4. These matter here, and are corrected from ESA's other tables, as that page says:

| Mistake | Stars | What we do |
|---|---:|---|
| 📄 The parallax of some double stars is missing | 3,536,522 | It is taken from the tables about double stars |
| 📄 Dust is that of a hot star, which these are not | 71,213 | The other estimate is used (`ap_xp`) |
| 📄 The brightness cannot be trusted | 32,933 | The other one is used (`raw_g_mean_mag`) |
| 📄 The parallax or the motion is exactly zero | 683 | ✋ The measurement is not sound |
| 📄 One source is there twice, closer than 0.12 arcseconds, or is not real | 118,735 | One of the two is left out |

- Which one of two? 📄 ESA itself [keeps](https://arxiv.org/abs/2612.02792) (Sect. 3.3) the one with the best measurement, where it noticed. ✋ We take the smallest error of the parallax for that.
- `science corrections` collects all of this. The first three numbers are those that ESA gives. ESA counts 118,920 pairs of the same source, and we find 118,823: we do not look across the borders of ESA's files.

## Version 1: Current distances

Each star gets the first of these that it has:

1. **The inverse of the parallax**, if the parallax is at least 5 times its error and the measurement is [sound](#measured-estimated-and-unreliable). *Measured.*
   - 📄 An error of up to 20% is where the simple inverse still works: [Bailer-Jones 2015](https://arxiv.org/abs/1507.02105). Beyond that it is biased, and [Luri et al. 2018](https://arxiv.org/abs/1804.09376) advise against it.
2. **ESA's distance from the spectrum**, `distance_gspphot`. *Estimated.*
   - 📄 ESA calculates it from the spectrum, the brightness and the parallax ([description](https://gea.esac.esa.int/archive/documentation/GDR4/Data_analysis/chap_cu8par/sec_cu8par_apsis/ssec_cu8par_apsis_gspphot.html)). It is known to be often too small for distant stars.
   - ✋ Using it second, and also for marked stars, is ours. It depends on the parallax as well.
3. **A guess.** *Unreliable.*
   - ✋ With the parallax `w` and its error `s`, the distance is `1 / x`, where `x` is the positive solution of `x - s²/x = w`. That is close to the inverse of a good parallax, and never negative or infinite for a bad one. It is not a real estimate, which would need a model of where stars are.

Stars without a parallax are left out.

**Good at:** stars up to a few thousand parsecs away. **Bad at:** the centre of the Galaxy, which becomes a long smear towards the Sun, and everything beyond.

## Version 2: New distances

Every star gets its distance from **gdr4distvel**, a [catalogue](https://dc.g-vo.org/tableinfo/gdr4distvel.main) of 1.86 billion stars by Bailer-Jones and Malhan.

- 📄 **Method:** `r_med_kinegeo` combines the parallax, the motion of the star across the sky, and what is known about the Milky Way ([Bailer-Jones 2023](https://arxiv.org/abs/2311.00374), [2026](https://arxiv.org/abs/2611.17231)). Estimating a distance with such a model, instead of inverting the parallax, is what Luri et al. recommend.
- 📄 **Model of the Milky Way:** a simulated Gaia catalogue, with stars and dust where they are thought to be ([Malhan and Bailer-Jones 2026](https://arxiv.org/abs/2612.23146)). The paper about the final catalogue is not out yet (2026-12-30).
- 📄 **No exceptions.** Also stars with a good parallax have the distance of the catalogue. The two agree there. If the kinegeometric distance is missing, `r_med_geo` of the same catalogue is used, which does without the motion.
- ✋ **Stars that the catalogue lacks** are on a sphere of 110,000 pc around the Sun, in *+ Unreliable*. Nearly all of them have no parallax. So their light is still there in the view from Earth.

**Good at:** the Milky Way itself, above all its centre. **Bad at:** everything that is not in the model. It assumes that each star belongs to the smooth Milky Way, so clusters are pulled apart, and the Magellanic Clouds become a swarm a few thousand parsecs from the Sun.

For faint stars, the distance is mostly what the model expects, and says little about the single star. See [Measured](#measured).

### Why not the spectrum for marked stars?

It seems to be independent of a wrong parallax, but it is not: ESA's description has the parallax among its inputs, with more weight than in DR3. No publication recommends it for these stars either.

A comparison in one of 28 files:

- **Closer to the Sun than 100 pc**, where nearly all marked stars are wrong, are 441 of the marked stars by spectrum, and 3,750 of the same ones by gdr4distvel. So it helps those that have it.
- **Only 7% of the marked stars have it.** All marked stars within 100 pc would go from 103,459 to 100,150.
- **Toward the bulge it is worse.** Half of the marked stars toward M7 that have it are closer than 2.1 kpc by it, and half of all marked ones there closer than 7.2 kpc by gdr4distvel. Most stars there are in the bulge, about 8 kpc away.
- **In globular clusters it is better**, for stars without a mark as well: 26% of those in M5 are within 20% of the true distance, and 3% by gdr4distvel. Lists of members solve that better than either.

No star has a spectrum distance but none from gdr4distvel, because both need a parallax.

## Version 3: Clusters and Clouds in place

Like version 2, except for stars that a published list counts as members of one of these objects. These are at the distance of the object. They are *Estimated*, even if the measurement is not sound: the list is better evidence than the parallax.

### Who is a member

- 📄 **Magellanic Clouds:** ESA's table `lmc_smc_members`. A neural network gave each star a score, by its place, motion, parallax and brightness. A score above 0.01 counts, as in the "clean" samples of [its paper](https://arxiv.org/abs/2612.04025). That is 14,013,185 stars in the Large Cloud and 2,356,728 in the Small one.
- 📄 **Globular clusters:** the lists of [Hunt et al. 2026](https://arxiv.org/abs/2612.39517) ([files](https://zenodo.org/records/25562149)). A probability above 0.5 counts, which they use for their own distances: 618,884 stars.
- ✋ **In both lists?** The cluster counts, because some are in front of the Clouds.

### Where the object is

| Object | Distance | Shape |
|---|---|---|
| Large Cloud | 📄 49,500 pc, as in the paper about the members. That is rounded from 49,590 pc ([Pietrzyński et al. 2019](https://arxiv.org/abs/1903.08096)) | 📄 a flat disc around 80.98°, -69.30°, tilted by 28.5°, with the major axis at 318° (Table 4 there). Our places in the disc agree with ESA's to 9 pc |
| Small Cloud | 📄 62,440 pc ([Graczyk et al. 2020](https://arxiv.org/abs/2010.08754)), by the same method as the Large Cloud | 📄 no disc: its shape is irregular |
| 157 globular clusters | 📄 the [table](https://people.smp.uq.edu.au/HolgerBaumgardt/globular/parameter.html) of Baumgardt et al., see [Baumgardt and Vasiliev 2021](https://arxiv.org/abs/2105.09526) | 📄 round, with the half-light radius of the same table |

Hunt et al. have 17 more globular clusters, mostly candidates. That table does not have them, so their stars stay where version 2 has them. ✋ Clusters are the same in both if their centres are within 0.1°. The worst match is 0.06° off, and the next cluster is always much farther away.

### Where a star is within it

Gaia cannot measure this. With one distance for all of its stars, a cluster would be a flat circle. So **the depth of each single star is simulated**, and only the depth of the whole object is real.

- 📄 **Clouds:** normally distributed around the disc, or around the centre of the Small Cloud. The standard deviations are 3,440 pc and 4,230 pc, [measured](https://arxiv.org/abs/0809.4362) for their discs. The authors warn that a mix of different stars makes them look deeper than they are.
- 📄 **Clusters:** a Plummer sphere (Plummer 1911, MNRAS 71, 460), whose stars are spread as widely in depth as on the sky. ✋ King models are also common, and would be as justified.
- ✋ **The draw** is made from the ID of the star. So it is the same each time, and everybody sees the same map.

### What is still wrong

- The lists end at magnitude 20.5 for the Clouds and 20 for clusters, and lack stars in the most crowded places. Those stay a few thousand parsecs from the Sun, mostly in *+ Unreliable*.
- Dwarf galaxies, such as the one in Sagittarius, are not in place.
- Open clusters are not changed. Most are close enough for the parallax to be good.

## Bright stars

About 4,400 of the stars that the eye can see have a better distance than the one in the star files, or a good one that was hidden, or are not in Gaia. They are on one list, [bright_stars.csv](src/bright_stars.csv). The app shows them from there in every version, with and without *+ Unreliable*, instead of what the star files have. So none of them moves when that changes, and a better distance needs no new star files. The rules are in [bright.rs](src/bright.rs).

**Which stars:**

- ✋ Stars of Gaia up to G = 6.79, unless their distance is a plain measurement that ESA marks as fine, and there is no result for a double star. That one needs no help.
- ✋ Stars of Hipparcos up to V = 5 that Gaia lacks. Gaia has nearly all fainter ones.

**Which parallax:** the first of these that is known to better than 20%, 📄 the same limit as in version 1.

1. **Gaia's own**, for 4,158 stars, unless ESA marks it. Most of these are double stars, for which 📄 ESA calculated the orbit or the curved path as well (the `nss` tables, [described here](https://arxiv.org/abs/2612.06191)). Many bright ones were [found too late](https://arxiv.org/abs/2612.04623) for the main table, and are in extra tables (`_supp`). ESA prefers these results over the usual ones, and so do we. Where the two clearly differ, Hipparcos is closer to the double-star result for 199 of 303 stars. If a star has two such results, the one with the smaller error counts. Their errors are around 0.01 to 0.02 mas. Those of Hipparcos are 30 to 50 times larger. The two agree within the errors.
2. **The one with the smaller error of these two:**
   - 📄 `bright_source_astrometry`, special observations by Gaia of the very brightest stars. Only 21 stars have a parallax there, and it is the best one for 2.
   - 📄 The new reduction of Hipparcos ([van Leeuwen 2007](https://arxiv.org/abs/0708.1752)), for 213 stars. It is up to four times better than the catalogue of 1997.

19 stars have no good parallax anywhere, and stay as they are in the star files.

- 📄 **Places** of stars that Gaia lacks are moved to the date of Gaia DR4 (2017.5) by the motions in Hipparcos (1991.25). The fastest of these stars moved by more than two arcminutes.
- ✋ **The same star** is one within 10 arcseconds after that, and not more than 2 magnitudes fainter in Gaia. In double stars, the one with the most similar brightness counts.

**Known, but not used yet:**

- Hipparcos parallaxes are too small or too large by 0.06 mas on average, says [ESA's validation](https://arxiv.org/abs/2612.02792). We do not correct that.
- [Orbits of double stars](https://arxiv.org/abs/2502.08068) give another 249 parallaxes, and the [Catalogue of Nearby Stars](https://arxiv.org/abs/2211.01449) has the best ones for stars within 25 pc.
- Some famous stars, such as Betelgeuse, have special measurements of their own.

DR3, which the desktop app can show for comparison, only has stars with a parallax of more than 5 times its error, and the inverse of that as the distance.

## Could be better

What a search through ESA's documentation and the papers about DR4 found, and is not done. The most certain gain is first.

1. **Quasars and galaxies are shown as stars.** ESA has [two queries](https://arxiv.org/abs/2612.06191) (Appendix C) that find 2.9 million quasars and 7.0 million galaxies among its candidates. It calls these "purer", but does not say how many true stars are among them. Their distances here are those of stars, and wrong by a factor of thousands. Open is only how to show them: on the sphere of the stars without a distance, or not at all.
2. **Dwarf galaxies**: Hunt et al. have members of 25, like those of the globular clusters.
3. **Open clusters**: the same lists have their members. The distance of a cluster is better than that of its faint stars, but it needs a depth as well.
4. **Stars of a known brightness**, such as RR Lyrae and Cepheids: good distances far beyond the reach of parallaxes, but each kind needs a formula, and there are several published ones.
5. **Pairs of stars that belong together** (`nss_resolved_pair`): the fainter one could have the distance of the brighter one.
6. **M31 and M33**: ESA has lists of members, 80,000 in all.
7. **Dust from maps in 3D** for the half of the stars without an estimate. That would be a model, not a measurement of the star.

## Measured

On 2026-12-31, with `science measure`: in every 28th file (`--every 28`, 67 million stars), and in the two files toward M7 (`--sky 355.86,-4.5`) and the Large Cloud (`--sky 280.47,-32.89`).

**Good for the Milky Way itself:**

- Where the parallax is at least ten times its error, 98% of the new distances are within 4% of those from the parallax alone.
- Toward M7 and the bulge behind it, stars whose distance is from their spectrum have a median of 2.8 kpc in version 1, and 7.4 kpc in gdr4distvel, where the bulge is.
- Of the stars that ESA marks, far fewer are wrongly close to the Sun: 103,450 instead of 315,547 within 100 pc in every 28th file, and about half as many toward M7.
- The measured and estimated stars have no crowd of false neighbours of the Sun: 12,580 of them are within 100 pc in every 28th file. That would be about 350,000 in the whole sky, and [about 330,000](https://arxiv.org/abs/2012.02061) are known to be there. 431 of them are from the calculation for stars close to a brighter one, and 905 are double stars.

**Bad for everything outside of its model.** The catalogue assumes that each source is a star of our Galaxy and says so. Medians in pc of the measured and estimated stars in the middle of each object:

| Object | True distance | Version 1 | Version 2 |
|---|---:|---:|---:|
| M67 (open cluster) | 839 | 840 | 854 |
| M5 | 7,480 | 5,120 | 2,454 |
| M13 | 7,420 | 5,326 | 3,690 |
| M92 | 8,500 | 5,817 | 3,136 |
| M3 | 10,180 | 5,788 | 3,278 |
| M15 | 10,710 | 5,245 | 4,444 |
| M2 | 11,690 | 5,323 | 3,013 |
| Large Magellanic Cloud | 49,600 | 5,821 | 4,241 |
| Small Magellanic Cloud | 62,400 | 9,409 | 3,769 |

From Earth, all of this looks the same. From elsewhere, the Clouds become swarms of dim stars a few thousand parsecs from the Sun. That was so in version 1 too, but they are closer now.

**The estimated distances are often just the model.** ESA's mark is about the quality of the measurement, not about the size of the error. Where the parallax is less than twice its error, the distance is mostly what the model expects. That is 60% of the measured and estimated stars in every 28th file, 66% toward M7, and 90% toward the Large Magellanic Cloud.

**ESA marks many good stars in crowded places.** Toward M7 it marks 59% of the stars with a parallax. Their distances are spread like those of the others, and only 2.5% are within 100 pc. Without them, the measured and estimated group has a third fewer stars there than in version 1.

**Version 3 puts most of the listed stars right.** Stars in the middle of each object that are within 20% of its true distance:

| | Version 1 | Version 2 | Version 3 |
|---|---:|---:|---:|
| Large Cloud, without *Unreliable* | 5.5% | 0% | 77% |
| Large Cloud, + Unreliable | 1.8% | 0% | 34% |
| Small Cloud, without *Unreliable* | 5.2% | 0% | 71% |
| Small Cloud, + Unreliable | 2.1% | 0% | 49% |
| M13, without *Unreliable* | 23% | 12% | 56% |
| M13, + Unreliable | 12% | 6% | 25% |
| M5, without *Unreliable* | 21% | 2% | 70% |
| M5, + Unreliable | 12% | 1% | 27% |
| Omega Centauri, without *Unreliable* | 17% | 23% | 70% |
| Omega Centauri, + Unreliable | 3% | 2% | 6% |

Our plane of the Large Cloud agrees with ESA's own coordinates in that table to 4 pc in the median, and 9 pc at most.
