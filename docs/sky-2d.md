# The 2D sky of the web version

`V`, or `2D Sky` in the panel, turns the 3D map into a map of the sky as seen from Earth, with photos of telescopes on it. The code is in [src/sky](../src/sky), and the parts that only browsers need are in [sky_2d.rs](../src/web/sky_2d.rs) and [pictures.rs](../src/web/pictures.rs). The desktop app still has its own 2D map ([renderer.rs](../src/renderer.rs)).

## The stars

It is the same scene as in 3D, with the camera exactly at the Sun and a lens that zooms from 110° to 7″. So the sky looks the same as in 3D by construction, with the same settings, and **needs no files of its own**. Other ways would have been:

- A picture of the sky made from our haze. It would be the same light a second time, with a fixed tone and a fixed limit between dots and haze.
- The [Gaia flux maps of CDS](https://alasky.cds.unistra.fr/ancillary/GaiaDR3/), which the 2D map of the desktop app has. They end at 0.8′ per pixel, and are of DR3.

The lens works like a telescope: at half the field of view, each part of the sky gets four times the light (2 EV), so stars that are 1.5 mag fainter appear. Since the view gets four times smaller, there are about as many dots as before, and as much to download. At 17 EV all stars of Gaia are shown, and it stops there. Fields wider than the 50° of the 3D map get no less light than that.

The star files have positions in steps of at most 0.05″ as seen from the Sun. The list of [bright stars](../science/README.md) is coarser, so the nearest of them can be some arc seconds off in a very narrow view.

## Between 3D and 2D

On the way to 2D, the camera flies back from the place in the middle of the view until it is at the Sun, and the lens gets longer at the same rate. So that place stays in the middle and as large as it is, and the light that it loses by the distance is exactly what the lens gains. Meanwhile the camera turns to the direction from Earth.

The 2D sky keeps how far that place is from the Sun, and shows it at the top. Moving and zooming do not change it, because it would be a guess what somebody looks at. Only choosing something does: a star, or a photo, landmark or search result with a known distance.

On the way there, photos fade in when the camera has arrived, but load during the flight. On the way back, photos in the view fade out first, because they are only right as seen from the Sun. Then the camera goes to where the middle of the 2D sky is now, at that distance. It looks from the side of the Sun, and everything there is as large as in 2D. From the view from Earth, it goes back to that view. If nothing was moved or chosen, it goes back to exactly where it was, with its orientation.

**Where a flight goes stays in view on the way,** as soon as it is there. If place, direction and zoom just change at the same time, it does not: the view shrinks much faster than the way to its middle. So flights between 2D and 3D steer by where the place is on the screen, and it goes straight to the middle. Turns in the 2D sky, and flights in 3D, take the path of [van Wijk and Nuij](../src/zoom_path.rs), which zooms out just as far as needed.

Anything that flies through 3D, like *Overview* or *Show me around*, ends the 2D sky. The search and the names of landmarks turn it instead.

## The photos

| Photos | From | License |
|---|---|---|
| Hubble, Webb, Euclid, Rubin | [HiPS](https://aladin.cds.unistra.fr/hips/) of CDS in Strasbourg, straight from there | ODbL 1.0, and credits for each |
| Andromeda by Hubble (PHAT) | HiPS of CDS | ODbL 1.0, with credit |
| ESO | our own storage, [see below](#the-photos-of-eso) | pictures CC BY 4.0, with the credit of each |
| Roman | our own storage, `photos/` next to `gaia-dr4/` | STScI: free to use with credit |
| DSS2, Pan-STARRS, DESI Legacy (CC BY 4.0), DECaPS, 2MASS, WISE, to show instead of the Gaia stars | HiPS of CDS | ODbL 1.0, and credits for each |

**The credits below the panel only list what is on the screen:** telescopes that are shown and have a picture in view, and the star data, unless a survey hides all of it. Pan-STARRS, DESI Legacy and DECaPS have gaps in which the Gaia stars can be seen, so the page looks for gaps in the cells of the view. Clusters and constellations are listed while they are marked. "All sources..." always shows the whole list.

NSNS is the [Northern Sky Narrowband Survey](https://www.simg.de/nebulae3/dr0_1/) by Stefan Ziegenbalg, CC BY-NC-SA 4.0, for large and faint nebulae such as Barnard's Loop. It covers 65% of the sky, north of −16°, with 13″ per pixel. Its server belongs to one person, so our own storage has a copy, made by [survey.py](../tools/photos/survey.py): the "true-color" tiles of DR0.1 as WebP, 1.7 GB instead of 7.9 GB. DR0.2 has no such version. A copy that is made differently needs another folder name, because browsers keep the tiles.

The servers of CDS allow all pages to read them. Those of STScI with the tiles of Roman only allow pages of STScI, so those have to be copied. Left out: the HiPS of Chandra, which states no license, and Mellinger's panorama, whose author reserves all rights.

Where photos overlap, those with more detail are on top: Webb, Hubble, Andromeda, Roman, Euclid, Rubin, ESO. The panel can change that, hide each of them, and make them transparent. **Clicking a mark brings its photos to the top,** so that what was chosen is never hidden.

**Single pictures** can be switched off in a list below each telescope, which has those in view, and the others on demand. Clicking a mark switches its pictures on again. Pictures of ESO and Roman are separate, so they are just not loaded. Those of Euclid, Rubin and Andromeda come as one tile set each, so [cut.rs](../src/sky/cut.rs) cuts them out of the cells, by a square around each. Hubble and Webb have no list: about half of Hubble's 1,810 pictures and 120 of Webb's 195 lie mostly under others, and CDS has merged them. That would need tiles of our own, as for ESO.

Those of ESO are hidden until somebody ticks them or clicks one of their marks. They cover 4% of the sky, and around the center of the Milky Way they are 40° wide, partly in radio light, and would hide the stars. There, only small parts of the area count as photos, and the nebulae in it are marked.

The DESI Legacy Surveys show large northern galaxies, like M51 and M81, in cyan. It is like that in their own pictures, in DR10 as well as DR11.

Where a sharper tile is missing, there is a mark as for missing stars in 3D, by the same setting (*Star Data & Downloads*, *Show as*): a small circle, or the shaded tile with *Cubes*. It is blue and turns while the tile loads, and is yellow while it waits. A place without one is as sharp as it gets at this zoom.

A tile set of CDS has every tile that has finer ones inside. So the page asks for a coarser tile first, and not for the 16 finer ones inside if there is none. A line at the top says whether zooming in would show more, or the photos in the middle are at their full resolution.

That there are finer tiles does not mean that they show more: CDS enlarges all pictures of a tile set to the same level. So [outlines.tsv](../src/sky/outlines.tsv) has the outline of each picture of ESO, Hubble and Webb, and the size of a pixel of the original. [outlines.py](../tools/photos/outlines.py) makes it from the list of CDS that says which picture is where, and from the original files. Rubin, Euclid and Andromeda have one size each, in `Layer::pixel_arcsec`. Finer tiles than that are not loaded. The panel also uses the outlines to dim telescopes without a picture in the view.

The panel names whose photos are shown. At most ten cells are downloaded at a time, and the browser keeps them. 320 MB of video memory are for photos.

**Marks** show where photos are, in 3D too, and a click leads there. [coverage.py](../tools/photos/coverage.py) makes their list, [coverage.tsv](../src/sky/coverage.tsv), from the coverage maps of CDS. The page also uses it to skip places without photos. A few cells in between are still asked for and answered with 404, which is normal. Names and distances are those of a cluster, nebula or galaxy of ours whose middle is in the photo. Open clusters do not count for photos wider than a degree, which always have some. Only photos with such a distance are marked away from the Sun. This match is only for display, and a cluster in front of what the photo shows can be taken for it.

Some photos have black areas where the telescope saw nothing. `withoutGaps` in [index.html](../web/index.html) makes them transparent, so that they do not hide the stars.

## The photos of ESO

CDS has them as one HiPS, but that averages photos that overlap (up to 20 in one place), and many were published a few arcseconds off, each in its own way. So [eso.py](../tools/photos/eso.py) makes our own tiles from the 806 originals (11 GB), each photo by itself, in the same form as those of Roman: 780 photos in 8.8 GB. Left out are 24 that are less than 1″ wide, such as black holes, and two that only repeat others with red crosses. Finer photos are drawn over coarser ones, and those that are hidden completely are not loaded.

**Line up with Gaia:** the originals say where they are on the sky. `fit` finds stars in each one, and matches them with the brightest 2,000 of Gaia DR4 there. That gives shift, rotation and scale. `eso.json` has both places, and a checkbox in the panel chooses (on by default, `align=0` in links).

- **630 of the 780** could be lined up this way, and 3 more by `bend`. Half of them move by more than 1.2″, and 17 by more than 10″ (NGC 2442 by 62″).
- **Afterwards, stars are within 0.23″ of Gaia** in the median photo, which is less than a pixel. This is measured on stars that were left out of the fit.
- A fit only counts if as many pairs of stars could not be there by chance: less than once in 1,000 tries, for 100,000 places tried, and at least 5 times as many as expected. These limits are our own choice. Wrong fits are far below them, and right ones mostly far above.
- **147 stay where they were published.** Most show too few stars that Gaia knows, such as close-ups of galaxies, and infrared or radio pictures.

**Curved photos:** that is not enough for wide photos, which are often put together from many. With shift, rotation and scale alone, Acrab was 0.4° off in the 33° wide photo of the Milky Way (`eso0934a`). So `bend` adds a polynomial of up to the third degree to 111 photos, and a better straight fit to 29. It predicts each of 25 parts of a photo from the others to choose the degree, and only bends photos with stars near all corners. `eso1606h` is not a photo but a flat map in galactic coordinates, so there the curve follows from that. A few photos are put together from parts that do not fit each other (such as `eso1639g` and `eso1903a`), and stay up to 5″ off in places. Photos with too few stars stay where they were published.

```
python tools/photos/eso.py <folder> download
python tools/photos/eso.py <folder> circles
dr4-store near --cache <ESA's columns> --circles <folder>/circles.csv --out <folder>/gaia
python tools/photos/eso.py <folder> fit
python tools/photos/eso.py <folder> bend
python tools/photos/eso.py <folder> pack <tiles>
rclone copy <tiles> r2:star-map/photos --include "/*/*.bin" --header-upload "Cache-Control: public, max-age=31536000, immutable"
rclone copy <tiles> r2:star-map/photos --include "/eso.json" --header-upload "Cache-Control: no-cache"
```

`dr4-store near` is in [prototypes/dr4-store](../prototypes/dr4-store), and reads the columns of ESA that [were downloaded for the star files](dr4/offline-population.md). It takes 1.5 minutes, the fit 15, the curves 4 (and 6 once, to find the stars), and the tiles 13. Without `eso.json`, the page shows the HiPS of CDS.

## The images of Roman

[roman.py](../tools/photos/roman.py) packs them, each into a folder of its own with files of at most 256 MB. The black around the mosaics becomes transparent. It needs Python with Pillow and NumPy.

```powershell
# From the JPEG files that the desktop app downloads, up to 7,750 pixels wide: 74 MB for all six
python tools/photos/roman.py <folder> --jpegs data/roman
# With every pixel: 366,000 tiles of STScI, 12.6 GB, about half an hour
python tools/photos/roman.py <folder> --full
```

Upload the files first, and the list that names their folders last:

```powershell
rclone copy <folder> r2:star-map/photos --exclude "*.json" --exclude "/parts/**" --transfers 4 --s3-chunk-size 32M --header-upload "Cache-Control: public, max-age=31536000, immutable" --progress
rclone copy <folder> r2:star-map/photos --include "/roman.json" --header-upload "Cache-Control: no-cache"
```

The cache rule for `*.bin` and the CORS policy in [web.md](web.md#cloudflare-r2) cover them too. Without these files, the page works and only lacks the images of Roman.

**To add a new image,** describe it in [roman-images.json](../tools/photos/roman-images.json), then run the same three commands. Only the new image is packed and uploaded, and **the page does not have to be built again**: it gets places, names and credits from `roman.json`. An image needs

- the address, format and size of its tiles, which its `manifest.dzi` at STScI has,
- its place on the sky, as `cd`, or as `scale` and `rotation`. The image files have it in their AVM tags (`Spatial.*`),
- its name and credit. A name is only translated if the page knows it already,
- its distance with a source, if our stars reach that far. Then it is marked in 3D, too.

An image that was made again gets a new folder, so nobody sees a mixture of both. The old folder can be deleted a day after the new list was uploaded.

### Other sources of the same images

| | Size | Pixels |
|---|---|---|
| Tiles of STScI, used here | 12.6 GB | 0.11″, JPEG |
| [TIFF files at IPAC](https://roman.ipac.caltech.edu/image/roman20261207g) | 42 GB for all six | the same ones, without JPEG losses |
| Measurements in the archive MAST, one file for each filter and visit | many TB, about 9 TB for the Galactic Center alone | 0.055″, up to eight filters |

The last ones would allow colors of our own, and the sampling is twice as fine. They need a pipeline that evens out the background, fills in the middle of bright stars, and maps filters to colors.

The marks of places with photos have a checkbox of their own, *Photo marks*, below *Landmarks*.

## Brightness

The sky has the same brightness at any zoom, as in the photos. Zooming in, the lens gains light, up to 17 stops. Zooming out beyond the 50° of the 3D map, it loses some, because there is more sky in each pixel. A flat picture also stretches the sky towards its edges, by 1 / cos³ of the angle in area, which thins out the light of stars and haze. At 110°, that would be 2.4 stops at the top and bottom. `lens_gain` in [tone.wgsl](../src/web/tone.wgsl) makes up for it in wide views.

## Links

`sky=<yaw>,<pitch>,<field in degrees>,<distance of the middle in pc>` at the start of the address is the 2D sky. `layers=rubin,hubble,roman:0.5` has the photos that are shown, from the lowest to the topmost, with their opacity, and `survey=dss2` shows a survey. `align=0` has photos where they were published. `hide=eso:eso0934a.eso1606h,euclid:!867_0` switches single pictures off, by their names. After a `!` come those that stay on.
