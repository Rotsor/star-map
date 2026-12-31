# Names of stars and places, and the search for them

**412,723 stars on the map have a name or a catalog number**, 88,391 of them one in words or letters: δ Cephei, Barnard's Star, 61 Cygni A, V1500 Cygni, TRAPPIST-1. The rest have a number in the catalogs HD, HIP or HR. Before, it was a table of about 110 stars in the code.

The search is at the top of the panel, key `/`. It knows `δ Cephei`, `delta cep`, `del Cep`, `27 Cep`, `HD 213306`, `HIP 110991`, `HR 8571` and `2200153454733285248` as the same star. The name of a planet leads to its star. [Places](#places) are found too. From Earth, it turns to a star, and `▶` flies there. From elsewhere it always flies. A star without any name cannot be found, not even by its Gaia ID, because nothing on the server lists stars by ID.

## Where the names are from

No catalog has names for the IDs of DR4 (as of December 2026). ESA made no cross-match of DR4 with Hipparcos or Tycho, and SIMBAD does not have these IDs. So there are three steps:

| Step | Source | |
|---|---|---|
| name → ID in DR3 | [SIMBAD](https://simbad.cds.unistra.fr/) | all identifiers that begin with `NAME`, `*` (Bayer and Flamsteed), `V*`, `HD`, `HIP`, `HR`, `GJ`, and some others, and the stars that it links to planets |
| ID in DR3 → ID in DR4 | `gaiadr4.dr3_neighbourhood` in [ESA's archive](https://gea.esac.esa.int/archive/) | only pairs with `probable_match`, 409,078 of 420,878 |
| official names | [IAU Catalog of Star Names](https://exopla.net/star-names/modern-iau-star-names/) | these come first, before letters and numbers |

**An ID of DR3 must not be used for DR4 directly.** It is often the same, as for δ Cephei, but can be gone or mean another star.

Bright stars that DR3 lacks are found by their place: at most 3″ away (6″ up to magnitude 7), and at most 1.5 mag brighter or fainter. That adds 4,299. The 48 stars that only Hipparcos has are found by their HIP number. So are 82 of the [list of bright stars](../science/DISTANCES.md#bright-stars) whose number SIMBAD lacks.

**Still without a name:** stars that DR4 lacks or that the map has no place for, such as R CrB and β LMi, and the fainter stars of close pairs. A name of a whole system is at the star of it that Gaia has: Algieba is at γ² Leonis, because γ¹ is too bright. Views of DR3 use the older table.

## Places

[places.tsv](../src/places.tsv) is part of the program. It has 262 KB before compression:

| What | How many | Source |
|---|---:|---|
| Open clusters and moving groups | 4,095 | [Hunt & Reffert 2024](https://doi.org/10.1051/0004-6361/202348662), from Gaia DR3: those that are significant and look like one population, and all with an NGC, IC or similar number |
| Globular clusters | 167 | [Baumgardt and others](https://people.smp.uq.edu.au/HolgerBaumgardt/globular/) |
| Nebulae | 79 | chosen by hand, with places from SIMBAD |
| Galaxies | 65 | all in the Messier catalog, and others chosen by hand |
| Constellations | 70 | figures of [d3-celestial](https://github.com/ofrohn/d3-celestial), whose lines follow the stars on the map. The other 18 are in [constellations.rs](../src/constellations.rs) |

[gaia3d.rs](../src/gaia3d.rs) has 33 more, which the panel lists. Of the Messier catalog, only M40 and M73 are missing, a pair and a small group of stars.

**Distances of nebulae are rough.** They are those of a cluster in them, or the middle one of all in SIMBAD, or a usual value typed in by hand (`=` in `places.py`).

**Lines of constellations end at the stars that the map shows**, in every version of the stars, and so do the landmarks for single stars and Orion in the film tour. `follow_stars` in [constellations.rs](../src/constellations.rs) finds each star by its direction and brightness. The distances in the lists are those of the usual version, and are only used until the names are loaded.

**Constellations and galaxies are spots in the sky.** Going there means looking there from Earth, or from where the camera is if they are within 5° of their place from there. That is nearly everywhere for Andromeda, but only near the Sun for Orion.

**`Landmarks [L]`** names up to 18 things, the most prominent ones from the camera. [places.rs](../src/places.rs) has the rules:

- Stars with an official name, a Greek letter or a Flamsteed number, by their brightness from there.
- Clusters by the light of all their stars together. For open clusters, it follows from mass and age, which agrees with catalogs to about a magnitude. Groups that only have a number of a survey need to be much nearer.
- Nebulae, galaxies and constellations by their size, and galaxies by their brightness too.
- Nothing that is around the camera. The status line says `Inside Wild Duck Cluster (M11), 3.0 pc from its center` instead.

## Other languages

| Kind of name | In other languages |
|---|---|
| A letter or number and a constellation | made by a rule in [names.rs](../src/i18n/names.rs): `δ Цефея`, `仙王座δ`. Spanish, French, Portuguese and Kyrgyz keep the Latin `δ Cephei` |
| Words: `Antares`, `Tulip Nebula` | [names.tsv](../src/i18n/names.tsv), 25 KB and part of the program. It is made from [Wikidata](https://www.wikidata.org/) (CC0). The 33 listed landmarks, the constellations and a few stars are in the tables of [src/i18n](../src/i18n), which come first |
| Catalog numbers | the same everywhere |

**The search knows all languages at once**, whichever is chosen: `дельта Цефея`, `дельта цеф`, `alfa do Centauro`, `心宿二` and `Régulus` work in English too.

**A name without a translation stays in English**, because an invented one would be worse. That is so for about half of the names in words in Chinese, and for most of the others. The others often have none, or use the Latin one. Kyrgyz has almost none.

`translate.py` takes something in Wikidata only if it has the same name and is at the same place in the sky, and leaves out numbers, other scripts, and star names that do not sound like the English one (not in Chinese, which has its own old names). It also has a short list of corrections typed in by hand, `FIXED`. Nobody who speaks all of the languages has checked the list.

## Make them again

This is worth it when SIMBAD has IDs of DR4 (then the second step can go), when the IAU has new names, or when the star files change:

```bash
python tools/star-names/build.py <folder for downloads> names.tsv
cargo run --release -- --export-star-names <folder of with-members> names.tsv web
cargo run --release -- --export-star-places <folder of current> web web/star-places-gaia.bin
cargo run --release -- --export-star-places <folder of milky-way-model> web web/star-places-model.bin
```

`python tools/star-names/places.py <folder for downloads>` makes the list of places in less than a minute.

For the translations, with the same `names.tsv`, about 5 minutes because Wikidata allows few requests, and then the font with their Chinese characters:

```bash
python tools/star-names/translate.py <folder for downloads> names.tsv
python tools/star-names/font.py
```

`build.py` takes about 10 minutes, because ESA stops queries after 60 s, so the IDs go there in 84 parts. Downloads in the folder are used again. `--export-star-names` reads the details of all stars and takes 25 s. It needs the chunk files with `detail`, on a fast disk.

`build.py` asks a mirror of SIMBAD in South Africa, because the original was not available in December 2026.

## The files

| File | Size | Stars | The page loads it |
|---|---:|---:|---|
| `web/star-names.bin` | 2.3 MB | 88,391 | when the first view is complete |
| `web/star-numbers.bin` | 7.0 MB | 324,332 | when somebody searches or pins a star |
| `web/star-places-gaia.bin` | 8.0 MB | 408,056 | the same, or with *Landmarks*, if a version with distances from Gaia alone is shown |
| `web/star-places-model.bin` | 0.2 MB | 9,542 | the same for `milky-way-model` |

The desktop app has all four built in. The first two are for the default version of the stars, and the other two have only the places of the same stars in [other versions](../science/DISTANCES.md). Without them, the search would fly to the wrong place: 29,817 of these stars are more than 1% closer or farther in `current`. Each star comes with its place, brightness, color, dust and errors as on the map, so the search can go there and mark it before anything around it is loaded. [star_names.rs](../src/star_names.rs) describes the format, and has the rules for how names are written and compared. [star_search.rs](../src/star_search.rs) is the card in the panel.

## Credits

Names and identifiers are from the SIMBAD database, operated at CDS, Strasbourg, France. SIMBAD is under the [ODbL](https://opendatacommons.org/licenses/odbl/1-0/), according to [its usage note as quoted by the MIT Libraries](https://libguides.mit.edu/simbad). The page of CDS itself could not be read. That license asks to name the source, and to offer a database made from it, such as the files here, under the same terms. The names of the IAU are free to use. The panel of the page names both.

The catalog of open clusters is from VizieR, CDS. The figures of constellations are © 2015 Olaf Frohn under the [BSD license](../tools/star-names/d3-celestial-LICENSE.txt).
