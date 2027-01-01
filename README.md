# Star Map Explorer (Rust)

A vastly zoomable (`450,000×+` continuous zoom) native GPU Rust desktop **2D Sky & 3D Gaia Star Map Explorer**. Overlay official **Nancy Grace Roman Space Telescope** gigapixel imagery alongside **JWST**, **Hubble**, **Vera C. Rubin Observatory**, **ESA Euclid**, **Chandra X-Ray**, and deep ground surveys on top of live all-sky surveys — or switch into an interactive **3D Star Map from Gaia DR4** with distance cutoffs and radial parallax error bars.

## Highlights

### 2D Deep-Zoom Multi-Observatory Sky Map (`[V]` or `--2d`)
- **All 6 Official Nancy Grace Roman First Images (Local Linear-Light Mip Pyramids + 100% Gigapixel DZI)**:
  1. **Galactic Center** (`10.5 GP`, 97,501 × 107,819) — Sagittarius
  2. **Orion Nebula (M42)** (`3.2 GP`, 55,320 × 57,844) — Orion
  3. **Carina Nebula Complex (Gum 31)** (`1.3 GP`, 45,680 × 28,406) — Carina
  4. **Large Magellanic Cloud (LMC)** (`1.6 GP`, 52,205 × 31,171) — Dorado
  5. **Fornax A (NGC 1316 / 1317)** (`604 MP`, 30,237 × 19,976) — Fornax
  6. **Abell 3128 Galaxy Cluster** (`651 MP`, 31,000 × 21,000) — Horologium
- **20 Standalone Hubble & JWST High-Res WCS Pictures**: Individually toggleable and stackable (including all 5 overlapping **Pillars of Creation** observations: HST Visible, HST IR, HST Eagle Spire, JWST NIRCam, JWST MIRI) with toggleable **Gaia DR3 astrometry corrections** (`~0.2″` RMS alignment).
- **Live Transparent HiPS Overlays**:
  - **Vera C. Rubin First Look** (`0.2″/px`: Virgo Cluster Treasure Chest & Trifid–Lagoon)
  - **ESA Euclid ERO** (`0.1″/px`: Horsehead, Perseus, M78, IC 342, Abell 2390, NGC 6397)
  - **DESI Legacy Surveys DR10**, **DECaPS DR2** (3.3B stars), **Chandra X-Ray RGB**, and optional **Hubble All-Sky EPO HiPS**
- **12 All-Sky Base Surveys (CDS HiPS / HEALPix + 32-bit Float FITS HDR)**:
  - **DSS2 Color**, **PanSTARRS DR1**, **2MASS Color**, **AllWISE RGB**, **unWISE Color**, **Mellinger RGB**, **Fermi Gamma-Ray**
  - **Gaia DR3 All-Sky Color**, **Star Density**, **Radial Velocity**, plus live **32-bit Float FITS HDR** (`Gaia DR3 HDR Color` & `Gaia DR3 HDR Density`) with real-time Lupton color-preserving `asinh` tone-mapping, linear PSF softening, smooth mip-level cross-fading, and an automatic **Hipparcos bright-star patch** filling in Gaia-saturated stars (`Sirius`, `Canopus`, `α Cen`, `Betelgeuse`, `Rigel`, `Vega`, `Antares`, etc.).
- **Observatory Tools**: Double-precision (`f64`) Stereographic / Gnomonic / Orthographic projections, draggable **Split-Screen Swipe Curtain (`S`)**, unified per-observatory footprint colors (`F`), RA/Dec graticule (`G`), 55+ J2000 landmarks (`L`), Copy/Paste viewport state (`C` / `--view`), and a floating **Network Diagnostics & Retry** panel.

### 3D Gaia Star Map
- **Night Sky First**: The map opens on the night sky as seen from Earth, at +3 EV. Bright stars show the uneven rays that most people see around lights, from seams in the lens of the eye, eyelashes and small particles. `Another eye` draws other rays, and `Round`, `Hubble` and `Webb` are other shapes. From there, fly anywhere.
- **Real 3D Positions & Colors**: Stars come from **Gaia DR4**, or from DR3 to compare. About 2,900 **bright stars** come from a list with the best published distance for each, from Gaia or Hipparcos. [How far away the stars are](science/DISTANCES.md) explains how each distance is decided, and which publications that follows.
- **All Stars You Could See From Anywhere**: Wherever you move the camera, the map shows every Gaia star that is bright enough *from there* and whose distance is known to better than 20% (`parallax_over_error > 5`), however faint it looks from Earth. Places whose stars are not downloaded yet are marked with `?`. There are two sources under `Star Data & Downloads` in the panel. `DR4`, the default, reads files prepared for this map from a web server, or from a folder that you choose. `DR3` downloads patches of sky from the ESA Gaia Archive, which is slower. [CACHE_3D.md](CACHE_3D.md) explains how both are stored. A background loader keeps up to 12 million stars in RAM and drops the ones you have not looked at for longest. The GPU keeps these stars in video memory and projects them itself, so a view with 1.3 million visible stars takes about 3 ms per frame on an RTX 4070 Ti SUPER. Signing in to a free ESA account (`🔑 ESA Login`, shown with `DR3`) allows 5 queries at a time instead of 4.
- **Names & Search (`/`)**: 412,000 stars have their traditional names or catalog numbers, from SIMBAD and the IAU, matched to Gaia DR4. Type `δ Cephei`, `delta cep`, `Vega`, `HD 213306` `TRAPPIST-1 e`, or a place: all 88 constellations, 4,300 star clusters, and the best-known nebulae and galaxies. The map flies there, or looks there from Earth if it is only a spot in the sky. `Landmarks [L]` names what is prominent from where you are, and the status line says when you are inside a cluster. [star-names.md](docs/star-names.md) says how.
- **Perfect Views**: `Perfect View`, below the map, saves the current view with the light of every single star, 1.9 billion in all, as a JPEG and as an OpenEXR file with the light itself. It offers to download all stars the first time (18.5 GB). The map uses them too, instead of downloading them again.
- **Places to Visit**: Flights to interesting places, each with a short story. On the way, the camera pulls back until the Sun and the place are both in view.
- **Distance Limits**: Show only stars in a range of distances from the Sun, or around the middle of the view (`I`), to see the shape of a cluster without everything around it. Rings show where the limits are.
- **Parallax Uncertainty & Error Bars (`[P]`)**: Displays exact asymmetric radial distance bounds ($d = 1000 / (\varpi \pm k\sigma_\varpi)$) along the Solar System → Star sightline on hover or across all visible stars (`1σ / 2σ / 3σ / 5σ`), plus a live **`Max parallax error (%)`** precision filter.
- **Transverse $\sigma_r$ Jitter Experiment (`[J]`)**: Optional toggle that adds independent deterministic Gaussian offsets perpendicular to the Sun–star line matching each star's own 1σ radial parallax uncertainty, letting you visually test how much of a cluster's radial "Finger of God" elongation is caused by parallax error.
- **Motion Blur (web and desktop)**: `Motion Blur` draws stars as the streaks a camera would see while the view moves, calculated exactly instead of mixed from several frames. `FPS limit` shows how that looks at 5 to 60 frames per second.
- **Simple First, Everything Else Close**: The panel starts with the search, a few places to go, exposure and what to show. All other settings are in sections below, which are closed at first. Their headers say what is set inside, in amber if it is not as usual, and `Reset` brings the usual settings back.
- **Warns Before It Gets Slow**: Each step of exposure draws about twice as many stars. The slider is marked in amber from where that is probably too much, which is sooner without dust. The map learns this limit from how fast it really is on your computer. If it is slow, it says so at the bottom of the panel, where it moves nothing, and offers to lower what takes the most time, stars or haze, and with `Tune automatically` under **Performance** it does that by itself. A step that does not help is undone. The star limit is only a cap, so a lower exposure still draws fewer stars. Stars that are no dots any more still add their light to the haze.
- **Eight Languages**: English, Chinese, Spanish, French, Portuguese, Russian, Ukrainian and Kyrgyz, chosen at the bottom of the window. The search understands names in all of them, such as `дельта Цефея`, `Антарес` or `仙王座δ`. Some tooltips of the 2D map are in English only.

## Quick Start

### Download
[Releases](https://github.com/Rotsor/star-map/releases) has the app for Windows, Linux and Mac. It needs no installation.

The files are built [on GitHub's machines](.github/workflows/build.yml) from the code in this repository, not on somebody's own computer. Each has a signed statement that says from which commit, and [GitHub's command line tool](https://cli.github.com/) can check it:
```bash
gh attestation verify star-map-explorer-windows-x86_64.zip --repo Rotsor/star-map
```

Windows and Mac warn about the app, because it has no paid certificate of Microsoft or Apple. On Windows, click `More info`, then `Run anyway`. On a Mac, try to open it once, then click `Open Anyway` in System Settings → Privacy & Security.

What the app downloads is in `%LOCALAPPDATA%\Star Map Explorer`, `~/Library/Application Support/Star Map Explorer` or `~/.local/share/star-map-explorer`, or in the folder after `--data`.

### Build & Run
```bash
cargo run --release
```

`--release` is set up to build quickly after a change. The downloads are built with `--profile dist` instead, which takes longer but makes the app a little faster. Use that for benchmarks too.

The app opens in the 3D night sky. To open the **2D sky map** instead (`V` switches between them):
```bash
cargo run --release -- --2d
```

The app needs a graphics driver with DirectX 12, Vulkan or Metal.

If 3D stars look wrong or the graphics driver has trouble, set **Star projection** to **CPU** under **Performance** in the panel, or start with `--cpu-stars`. This applies to both Data Viz and Night Sky. It looks the same but is slower with many stars. The app switches by itself when the GPU reports an error, and while the jitter experiment is on.

### Pre-Download Local Assets via CLI (Optional — Everything Also Downloads On Demand in the UI)
```bash
# Pre-download all 6 Roman First Images (high-res JPEGs + local tile pyramids)
cargo run --release -- --download all --tier highres

# Pre-download the 5 overlapping Pillars of Creation images (HST + JWST)
cargo run --release -- --download pillars

# Pre-download the bright-star catalogs (Gaia DR3 to G 8.2, Hipparcos)
cargo run --release -- --download-gaia3d

# Render an offscreen WCS alignment verification PNG over DSS2 Color
cargo run --release -- --verify-alignment orion_nebula
```

### Web Version
The 3D map also runs in the browser, at <https://starmapexplorer.com/>. It needs WebGPU. `V` switches to a [2D sky](docs/sky-2d.md) with the same stars and photos of Hubble, Webb, Euclid, Rubin and Roman, and back. [docs/web.md](docs/web.md) explains how it works and how to build it.
```bash
cargo xtask web
```

### Run Unit Tests
```bash
cargo test
```

### Check & Benchmark the 3D Star Cache
```bash
# Frame times along a fixed camera tour over the local cache (no network). Sources: dr3, dr4
cargo run --profile dist -- --bench-3d dr3
# The same tour in a real window, including the GPU. Add --cpu-stars to compare with projection on the CPU
cargo run --profile dist -- --bench-3d-window dr3
# Check that Data Viz and Night-Sky look the same drawn on the GPU and on the CPU
cargo run --release -- --verify-gpu-stars

# Time to fill an empty temporary cache from the live ESA archive for three views, one of them 2,000 pc away (several minutes)
cargo run --release -- --bench-populate dr3
# Read Gaia DR4 from files in a folder, or from another web server that has them
cargo run --release -- --dr4-source https://example.org/gaia-dr4
# Prepare a folder with the older packed files for a web server. Chunk files need no preparation
cargo run --release -- --index-dr4 <folder>
# Check random parts of Gaia DR4, also star by star against another folder, server or SQLite store
cargo run --release -- --check-dr4 [--against <source>]
# Download boxes at five places and compare them star by star with direct ESA queries
cargo run --release -- --verify-boxes
# Download everything that --verify-gpu-stars shows, or with --tour what the benchmarks show (hundreds of queries; best with
# --data <empty folder>)
cargo run --release -- --download-views
```

## Controls & Shortcuts

### 2D Sky Map
| Input | Action |
|---|---|
| **Drag** | Pan across the celestial sphere |
| **Scroll Wheel / Pinch** | Smooth cursor-anchored zoom (`175°` → `1.4″`) |
| **Double-Click** | Smoothly zoom toward clicked object |
| **Shift + Drag** / **`R`** | Roll orientation / reset North-Up |
| **`1`–`6`** / **`7`–`8`** / **`9`** | Fly to Roman First Images / Rubin fields / Pillars of Creation |
| **`0`** | Fly out to full-sky view |
| **`Space`** / **`U`** / **`H`** | Toggle Roman / Rubin / Hubble & JWST overlays |
| **`S`** / **`G`** / **`K`** / **`F`** / **`L`** | Split compare / RA-Dec grid / Constellations / Footprints / Landmarks |
| **`C`** / **`Tab`** / **`V`** | Copy viewport config / Toggle sidebar / Switch to **3D Gaia** |

### 3D Gaia Star Map
The app lists these too: press `?` or `H`, or click `? Controls` at the bottom.

| Input | Action |
|---|---|
| **Left-Drag** | Orbit around current 3D pivot |
| **Right / Middle / Shift-Drag** | Pan pivot point in 3D |
| **Scroll Wheel / Pinch** | Zoom closer / farther from pivot |
| **`W A S D` + `Q E`** | Free-fly pivot through 3D space, with **Shift** ten times faster |
| **Touch screen** | One finger orbits, two pan and zoom. The circle on the left flies like `W A S D`, faster the farther it is pushed, and the bar on the right like `Q E` |
| **`I`** | Show only the stars around the middle of the view, or all again |
| **`N`** | Switch between **Night Sky**, a linear HDR mode, and **Data Viz**. The section **Performance** has `Faintest Star` for which stars are dots (the limit follows the exposure between the two ends of that slider, and dragging the tag above it sets both), [`Haze Quality`](docs/dr4/haze.md) for the light of all stars that are too faint for a dot, and `Resolution`. The section **Glow & Motion Blur** has the other settings of the former (rays as seen by an eye, a round halo or Hubble/Webb-style spikes on bright stars, how close to the star its glow starts, `Star Blur` for stars as large as on a coarser screen, colored glows). None of these looks changes how much light a star adds to the image. The section **Tone & Color**, with the presets `Soft` (the default), `Natural`, `Crisp` and `Vivid`, sets how that light becomes shades of the screen: contrast, how soon stars turn white, how colorful they are, color in bright and dim light, and the glow of the sky. Colors too strong for the screen lose saturation, but keep their hue. With **Spill**, which works with every tone, light that is too bright for its pixel goes to the pixels around it, so the brightest stars become larger and everything else stays sharp. With `Over Menus and Labels`, it goes over those too, as if that happened in your eyes, and stars behind them do not spill any light |
| **`C`** / **Click Star** | Copy hovered/pinned star name & Gaia / HIP ID to clipboard / Pin star |
| **`P`** | Cycle radial parallax error bars (`Hover` / `All Visible` / `Off`) |
| **`J`** | Toggle **Transverse $\sigma_r$ Jitter Experiment** |
| **`K`** / **`L`** / **`G`** / **`0`** / **`V`** | Constellations / Landmarks / Galactic grid / Overview / Switch to **2D Sky** |

## Data Credits
Imagery and catalogs are streamed from public astronomical archives: **STScI** (Nancy Grace Roman Space Telescope, JWST, Hubble), **ESA/Webb & ESA/Hubble**, **NSF–DOE Vera C. Rubin Observatory**, **ESA Euclid**, **CDS Strasbourg HiPS / Aladin** (DSS2, 2MASS, WISE, PanSTARRS, DESI, DECaPS, Chandra, Fermi, Gaia DR3), **ESA Gaia Archive**, and **NASA/IPAC IRSA**.
