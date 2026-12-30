//! One Gaia DR4 star, and where it goes in the voxel store.
//!
//! The cell of a star depends on that star alone: a tier from its absolute magnitude, then a cube of
//! that tier's size. So files and queries can be processed in any order, in parallel, or on demand.

pub const TIERS: u8 = 11;
/// Faint limit of tier 0. Every further tier is 1.5 mag fainter.
const TIER0_FAINT: f64 = -0.5;
const MAG_STEP: f64 = 1.5;
pub const MAX_DIST_PC: f64 = 100_000.0;
/// Outer shell (pc) for 2-parameter stars with no usable parallax/distance, kept visibly
/// distinct from the 100 kpc clamp shell so View from Earth still receives all of Gaia's light.
pub const NO_DISTANCE_SHELL_PC: f64 = 110_000.0;
const POS_BITS: u32 = 21;
const AXIS_BITS: u32 = 19;
pub const RENDER_BYTES: usize = 14;
pub const DETAIL_BYTES: usize = 12;

/// Raw columns, exactly as published. Missing values are NaN.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Row {
    pub source_id: u64,
    pub ra: f64,
    pub dec: f64,
    pub parallax: f64,
    pub parallax_error: f32,
    pub parallax_over_error: f32,
    pub g: f32,
    pub bp_rp: f32,
    pub distance_gspphot: f32,
    pub parallax_bias: f64,
    /// Dust: reddening of BP-RP and dimming in G, in mag.
    pub ebpminrp: f32,
    pub ag: f32,
    /// ESA's warning that the position fit, and so the parallax, may be wrong. Missing counts as false.
    pub unreliable: bool,
    /// Optional Bailer-Jones & Malhan (`gdr4distvel.main`) geometric distance median (pc). NaN if absent.
    pub r_med_geo: f32,
    /// Optional Bailer-Jones & Malhan (`gdr4distvel.main`) kinegeometric distance median (pc). NaN if absent.
    pub r_med_kinegeo: f32,
    /// Optional `gdr4distvel.main` processing flag `1ABCD` (0 if absent).
    pub distvel_flag: u16,
}

/// How optional `gdr4distvel` distances are incorporated into [`Row::distance_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DistVelMode {
    /// Ignore `gdr4distvel`; use the original `Parallax -> Gspphot -> Weak` rule.
    #[default]
    None,
    /// Keep `Parallax` and `Gspphot`; replace the `Weak` stand-in with `r_med_kinegeo` (fallback `r_med_geo`).
    ReplaceWeak,
    /// Keep `Parallax` and `Gspphot`; replace `Weak` with purely geometric `r_med_geo`.
    GeoOnly,
    /// Scientist-aligned 2-tier model:
    /// - Plausible (`Parallax`/`Gspphot`, `haze.json`): all `unreliable_astrometry == false` stars
    ///   using `r_med_kinegeo` (fallback `r_med_geo` -> `distance_gspphot` -> `1000/w`).
    /// - + Unreliable (`Weak`, `haze-all.json`): `unreliable_astrometry == true` stars (using
    ///   `distance_gspphot` when present to avoid `<25 pc` artifacts, else `r_med_kinegeo`/clamped
    ///   fallback up to `MAX_DIST_PC`), plus 2-parameter no-distance stars on `NO_DISTANCE_SHELL_PC`.
    PreferKinegeo,
}

impl DistVelMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ReplaceWeak => "replace-weak",
            Self::GeoOnly => "geo-only",
            Self::PreferKinegeo => "prefer-kinegeo",
        }
    }

    pub fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "none" => Ok(Self::None),
            "replace-weak" => Ok(Self::ReplaceWeak),
            "geo-only" => Ok(Self::GeoOnly),
            "prefer-kinegeo" => Ok(Self::PreferKinegeo),
            _ => anyhow::bail!(
                "--distvel-mode must be none, replace-weak, geo-only or prefer-kinegeo, not {s:?}"
            ),
        }
    }
}

pub const COLUMNS: [&str; 13] = [
    "source_id",
    "ra",
    "dec",
    "parallax",
    "parallax_error",
    "parallax_over_error",
    "phot_g_mean_mag",
    "bp_rp",
    "distance_gspphot",
    "tentative_parallax_bias",
    "ebpminrp",
    "ag",
    "unreliable_astrometry",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistKind {
    Parallax = 1,
    Gspphot = 2,
    /// Stand-in for a real statistical distance. Do not use it for science.
    Weak = 3,
}

impl Row {
    pub fn unbiased_parallax(&self) -> f64 {
        self.parallax
            - if self.parallax_bias.is_nan() {
                0.0
            } else {
                self.parallax_bias
            }
    }

    /// Distance in pc. Every branch is a monotonic function of the parallax, so a distance range can
    /// also be written as plain arithmetic in ADQL (see `source_tap::distance_predicate`).
    pub fn distance(&self) -> Option<(f64, DistKind)> {
        self.distance_with(DistVelMode::None)
    }

    /// Distance in pc, optionally incorporating `gdr4distvel` geometric/kinegeometric estimates.
    pub fn distance_with(&self, mode: DistVelMode) -> Option<(f64, DistKind)> {
        let w = self.unbiased_parallax();
        let weak_fallback = || -> Option<f64> {
            if w.is_finite() && self.parallax_error > 0.0 {
                // Positive root of x - s^2/x = w: close to w for good parallaxes, always above zero.
                let s = self.parallax_error as f64;
                Some(2000.0 / (w + (w * w + 4.0 * s * s).sqrt()))
            } else {
                None
            }
        };
        let distvel_kine_or_geo = || -> Option<f64> {
            if self.r_med_kinegeo > 0.0 {
                Some(self.r_med_kinegeo as f64)
            } else if self.r_med_geo > 0.0 {
                Some(self.r_med_geo as f64)
            } else {
                None
            }
        };
        // Clean 2-tier scientist-aligned model:
        // - Reliable astrometry (!unreliable): uniformly use r_med_kinegeo (no SNR=5 seam) in OK-ish tier.
        // - Unreliable astrometry: strictly in Very bad tier (prefer gspphot so broken parallaxes don't swarm <25 pc).
        // - 2-parameter stars with no distance at all: placed on NO_DISTANCE_SHELL_PC (110 kpc) in Very bad tier.
        if mode == DistVelMode::PreferKinegeo {
            if !self.unreliable {
                if let Some(d) = distvel_kine_or_geo() {
                    let kind = if self.parallax_over_error >= 5.0 && w > 0.0 {
                        DistKind::Parallax
                    } else {
                        DistKind::Gspphot
                    };
                    return Some((d.min(MAX_DIST_PC), kind));
                }
                if self.distance_gspphot > 0.0 {
                    return Some(((self.distance_gspphot as f64).min(MAX_DIST_PC), DistKind::Gspphot));
                }
                if self.parallax_over_error >= 5.0 && w > 0.0 {
                    return Some(((1000.0 / w).min(MAX_DIST_PC), DistKind::Parallax));
                }
                if let Some(d) = weak_fallback() {
                    return Some((d.min(MAX_DIST_PC), DistKind::Weak));
                }
            } else {
                if self.distance_gspphot > 0.0 {
                    return Some(((self.distance_gspphot as f64).min(MAX_DIST_PC), DistKind::Weak));
                }
                if let Some(d) = distvel_kine_or_geo().or_else(weak_fallback) {
                    return Some((d.min(MAX_DIST_PC), DistKind::Weak));
                }
            }
            if self.ra.is_finite() && self.dec.is_finite() {
                return Some((NO_DISTANCE_SHELL_PC, DistKind::Weak));
            }
            return None;
        }
        // Flagged parallaxes put millions of distant stars next to the Sun, see docs/dr4.
        let (d, kind) = if self.parallax_over_error >= 5.0 && w > 0.0 && !self.unreliable {
            (1000.0 / w, DistKind::Parallax)
        } else if self.distance_gspphot > 0.0 {
            (self.distance_gspphot as f64, DistKind::Gspphot)
        } else {
            let d = match mode {
                DistVelMode::None => weak_fallback()?,
                DistVelMode::ReplaceWeak => distvel_kine_or_geo().or_else(weak_fallback)?,
                DistVelMode::GeoOnly => {
                    if self.r_med_geo > 0.0 {
                        self.r_med_geo as f64
                    } else {
                        weak_fallback()?
                    }
                }
                DistVelMode::PreferKinegeo => unreachable!(),
            };
            (d, DistKind::Weak)
        };
        Some((d.min(MAX_DIST_PC), kind))
    }
}

/// One-byte code for a dust value. Zero is exact, and "no estimate" is not the same as zero.
#[derive(Debug, Clone, Copy)]
pub struct DustCode {
    pub step: f32,
    /// Code of 0 mag. Some published values are slightly negative.
    pub zero: u8,
}

/// No estimate. About half of all stars have none.
pub const NO_DUST: u8 = 255;
/// Fits the whole of DR4, which has -0.272 to 4.269.
pub const EBPMINRP: DustCode = DustCode {
    step: 0.018,
    zero: 15,
};
/// Fits the whole of DR4, which has -0.486 to 14.471.
pub const AG: DustCode = DustCode {
    step: 0.06,
    zero: 8,
};

impl DustCode {
    pub fn encode(self, mag: f32) -> u8 {
        if mag.is_nan() {
            return NO_DUST;
        }
        ((mag / self.step).round() + self.zero as f32).clamp(0.0, (NO_DUST - 1) as f32) as u8
    }

    pub fn decode(self, code: u8) -> Option<f32> {
        (code != NO_DUST).then(|| (code as f32 - self.zero as f32) * self.step)
    }
}

/// Cube sizes: tier 0 is `base_pc`, each tier halves it down to `min_pc`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    pub base_pc: f64,
    pub min_pc: f64,
}

impl Grid {
    pub fn size(&self, tier: u8) -> f64 {
        (self.base_pc / (1u64 << tier) as f64).max(self.min_pc)
    }
}

pub fn tier_of(abs_mag: f64) -> u8 {
    (((abs_mag - TIER0_FAINT) / MAG_STEP).floor() + 1.0).clamp(0.0, (TIERS - 1) as f64) as u8
}

/// Absolute magnitudes of a tier, `[lo, hi)`.
pub fn tier_mags(tier: u8) -> (f64, f64) {
    let hi = TIER0_FAINT + MAG_STEP * tier as f64;
    (
        if tier == 0 {
            f64::NEG_INFINITY
        } else {
            hi - MAG_STEP
        },
        if tier == TIERS - 1 { f64::INFINITY } else { hi },
    )
}

/// `tier | Morton(ix, iy, iz)`: cells that are close in space are close in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Cell(pub u64);

impl Cell {
    pub fn new(tier: u8, i: [i64; 3]) -> Self {
        let mut code = (tier as u64) << (3 * AXIS_BITS);
        for (axis, v) in i.into_iter().enumerate() {
            let u = (v + (1 << (AXIS_BITS - 1))) as u64;
            for b in 0..AXIS_BITS {
                code |= (u >> b & 1) << (3 * b + axis as u32);
            }
        }
        Cell(code)
    }

    pub fn at(tier: u8, p: [f64; 3], grid: &Grid) -> Self {
        let l = grid.size(tier);
        Self::new(tier, p.map(|v| (v / l).floor() as i64))
    }

    pub fn tier(self) -> u8 {
        (self.0 >> (3 * AXIS_BITS)) as u8
    }

    pub fn index(self) -> [i64; 3] {
        std::array::from_fn(|axis| {
            let u = (0..AXIS_BITS).fold(0i64, |u, b| {
                u | ((self.0 >> (3 * b + axis as u32) & 1) as i64) << b
            });
            u - (1 << (AXIS_BITS - 1))
        })
    }

    pub fn origin(self, grid: &Grid) -> [f64; 3] {
        self.index().map(|i| i as f64 * grid.size(self.tier()))
    }

    /// Nearest and farthest distance of the cube from the Sun.
    pub fn sun_distances(self, grid: &Grid) -> (f64, f64) {
        let l = grid.size(self.tier());
        let (mut near, mut far) = (0.0, 0.0);
        for o in self.origin(grid) {
            near += if o > 0.0 {
                o * o
            } else if o + l < 0.0 {
                (o + l) * (o + l)
            } else {
                0.0
            };
            far += o.abs().max((o + l).abs()).powi(2);
        }
        (near.sqrt(), far.sqrt())
    }

    /// Range of magnitudes seen from Earth that stars of this cell can have.
    pub fn g_range(self, grid: &Grid) -> (f64, f64) {
        let (near, far) = self.sun_distances(grid);
        let (lo, hi) = tier_mags(self.tier());
        (
            lo + 5.0 * (near.max(1e-3) / 10.0).log10(),
            hi + 5.0 * (far / 10.0).log10(),
        )
    }
}

/// A star in its cell, in the two fixed-size records of the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub cell: Cell,
    pub mag: u16,
    pub source_id: u64,
    /// Position in the cube (3 x 21 bits), absolute magnitude, colour, distance quality, reddening
    /// of the colour, dimming of the magnitude. Magnitude and colour are not corrected for dust.
    pub render: [u8; RENDER_BYTES],
    /// Gaia ID, parallax error (0.1 uas), G (mmag).
    pub detail: [u8; DETAIL_BYTES],
}

impl Placed {
    /// The magnitude and the ID are part of the records.
    pub fn from_records(cell: Cell, render: [u8; RENDER_BYTES], detail: [u8; DETAIL_BYTES]) -> Self {
        Placed {
            cell,
            mag: u16::from_le_bytes([render[8], render[9]]),
            source_id: u64::from_le_bytes(detail[..8].try_into().unwrap()),
            render,
            detail,
        }
    }
}

/// Everything a batch needs to know about a star besides its records.
#[derive(Debug, Clone, Copy)]
pub struct Placement {
    pub star: Placed,
    /// Galactic, in pc.
    pub position: [f64; 3],
    pub dist: f64,
    pub g: f64,
}

pub fn place(r: &Row, grid: &Grid) -> Option<Placement> {
    place_with(r, grid, DistVelMode::None)
}

pub fn place_with(r: &Row, grid: &Grid, mode: DistVelMode) -> Option<Placement> {
    let (dist, kind) = r.distance_with(mode)?;
    let g = r.g as f64;
    if g.is_nan() {
        return None;
    }
    let p = crate::sky::radec_to_galactic(r.ra, r.dec).map(|v| v * dist);
    let abs = g - 5.0 * (dist / 10.0).log10();
    let cell = Cell::at(tier_of(abs), p, grid);
    let (o, l) = (cell.origin(grid), grid.size(cell.tier()));
    let mut pos = 0u64;
    for axis in 0..3 {
        let q = ((p[axis] - o[axis]) / l * (1u64 << POS_BITS) as f64) as i64;
        pos |= (q.clamp(0, (1 << POS_BITS) - 1) as u64) << (POS_BITS * axis as u32);
    }
    let mag = ((abs + 20.0) * 1000.0).round().clamp(0.0, 65535.0) as u16;
    // 0 means unknown.
    let colour = if r.bp_rp.is_nan() {
        0
    } else {
        ((r.bp_rp + 1.0) * 36.0).clamp(1.0, 255.0) as u8
    };
    let snr = if r.parallax_over_error > 0.0 {
        (r.parallax_over_error * 2.0).min(63.0) as u8
    } else {
        0
    };
    let mut render = [0; RENDER_BYTES];
    render[..8].copy_from_slice(&pos.to_le_bytes());
    render[8..10].copy_from_slice(&mag.to_le_bytes());
    render[10] = colour;
    render[11] = (kind as u8) << 6 | snr;
    render[12] = EBPMINRP.encode(r.ebpminrp);
    render[13] = AG.encode(r.ag);
    let mut detail = [0; DETAIL_BYTES];
    detail[..8].copy_from_slice(&r.source_id.to_le_bytes());
    let err = if r.parallax_error.is_nan() {
        65535.0
    } else {
        r.parallax_error * 10_000.0
    };
    detail[8..10].copy_from_slice(&(err.min(65535.0) as u16).to_le_bytes());
    detail[10..12].copy_from_slice(&((r.g * 1000.0).round() as u16).to_le_bytes());
    Some(Placement {
        star: Placed {
            cell,
            mag,
            source_id: r.source_id,
            render,
            detail,
        },
        position: p,
        dist,
        g,
    })
}

/// Inverse of [`place`]: galactic position in pc.
pub fn position(cell: Cell, render: &[u8], grid: &Grid) -> [f64; 3] {
    let pos = u64::from_le_bytes(render[..8].try_into().unwrap());
    let (o, l) = (cell.origin(grid), grid.size(cell.tier()));
    std::array::from_fn(|axis| {
        let q = pos >> (POS_BITS * axis as u32) & ((1 << POS_BITS) - 1);
        o[axis] + (q as f64 + 0.5) / (1u64 << POS_BITS) as f64 * l
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: Grid = Grid {
        base_pc: 640.0,
        min_pc: 20.0,
    };

    fn row() -> Row {
        Row {
            source_id: 4035653770788905600,
            ra: 268.46,
            dec: -34.79,
            parallax: 3.5,
            parallax_error: 0.02,
            parallax_over_error: 175.0,
            g: 11.0,
            bp_rp: 0.7,
            distance_gspphot: f32::NAN,
            parallax_bias: -0.03,
            ebpminrp: 0.5,
            ag: 1.0,
            unreliable: false,
            r_med_geo: f32::NAN,
            r_med_kinegeo: f32::NAN,
            distvel_flag: 0,
        }
    }

    #[test]
    fn cell_round_trips() {
        for (t, i) in [(0, [0, 0, 0]), (10, [-5000, 4999, -1]), (3, [1, -2, 3])] {
            let c = Cell::new(t, i);
            assert_eq!((c.tier(), c.index()), (t, i));
        }
    }

    #[test]
    fn position_survives_packing() {
        let r = row();
        let s = place(&r, &GRID).unwrap();
        let d = 1000.0 / 3.53;
        assert!((s.dist - d).abs() < 1e-9);
        let want = crate::sky::radec_to_galactic(r.ra, r.dec).map(|v| v * d);
        for (a, b) in position(s.star.cell, &s.star.render, &GRID)
            .into_iter()
            .zip(want)
        {
            assert!((a - b).abs() <= GRID.size(s.star.cell.tier()) / 2f64.powi(21));
        }
        let (near, far) = s.star.cell.sun_distances(&GRID);
        assert!(near <= d && d <= far);
        let (lo, hi) = s.star.cell.g_range(&GRID);
        assert!(lo <= 11.0 && 11.0 < hi);
    }

    #[test]
    fn dust_codes_cover_the_catalogue_and_keep_missing_apart_from_zero() {
        for (code, lo, hi) in [
            (EBPMINRP, -0.271_739, 4.268_9),
            (AG, -0.486_069, 14.470_529),
        ] {
            assert_eq!(code.decode(code.encode(0.0)), Some(0.0));
            assert_eq!(code.decode(code.encode(f32::NAN)), None);
            for v in [lo, 0.01, 0.5, 1.7, hi] {
                let got = code.decode(code.encode(v)).unwrap();
                assert!((got - v).abs() <= code.step * 0.501, "{v} became {got}");
            }
        }
        // Dust must not move a star to another cell or change its raw values.
        let (a, b) = (
            row(),
            Row {
                ebpminrp: f32::NAN,
                ag: f32::NAN,
                ..row()
            },
        );
        let (a, b) = (
            place(&a, &GRID).unwrap().star,
            place(&b, &GRID).unwrap().star,
        );
        assert_eq!(
            (a.cell, &a.render[..12], a.detail),
            (b.cell, &b.render[..12], b.detail)
        );
        assert_eq!(b.render[12..], [NO_DUST, NO_DUST]);
    }

    #[test]
    fn flagged_parallaxes_are_only_guesses() {
        let flagged = Row {
            unreliable: true,
            ..row()
        };
        assert_eq!(row().distance().unwrap().1, DistKind::Parallax);
        let (d, kind) = flagged.distance().unwrap();
        assert_eq!(kind, DistKind::Weak);
        assert!((d - 1000.0 / 3.53).abs() < 0.1);
        let spectrum = Row {
            distance_gspphot: 900.0,
            ..flagged
        };
        assert_eq!(spectrum.distance(), Some((900.0, DistKind::Gspphot)));
    }

    #[test]
    fn weak_distances_are_positive_and_monotonic() {
        let mut last = 0.0;
        for w in [5.0, 1.0, 0.1, 0.0, -0.1, -1.0, -5.0] {
            let r = Row {
                parallax: w,
                parallax_error: 0.5,
                parallax_over_error: 1.0,
                ..row()
            };
            let (d, kind) = r.distance().unwrap();
            assert_eq!(kind, DistKind::Weak);
            assert!(d > last && d.is_finite());
            last = d;
        }
        let none = Row {
            parallax: f64::NAN,
            parallax_over_error: f32::NAN,
            ..row()
        };
        assert_eq!(none.distance(), None);
    }

    #[test]
    fn distvel_modes_respect_hierarchy() {
        let weak = Row {
            parallax: 0.05,
            parallax_error: 0.2,
            parallax_over_error: 0.25,
            r_med_geo: 4200.0,
            r_med_kinegeo: 3800.0,
            distvel_flag: 13030,
            ..row()
        };
        assert_eq!(weak.distance_with(DistVelMode::ReplaceWeak), Some((3800.0, DistKind::Weak)));
        assert_eq!(weak.distance_with(DistVelMode::GeoOnly), Some((4200.0, DistKind::Weak)));
        assert_eq!(weak.distance_with(DistVelMode::PreferKinegeo), Some((3800.0, DistKind::Gspphot)));

        let with_spec = Row {
            distance_gspphot: 2500.0,
            ..weak
        };
        assert_eq!(with_spec.distance_with(DistVelMode::ReplaceWeak), Some((2500.0, DistKind::Gspphot)));
        assert_eq!(with_spec.distance_with(DistVelMode::PreferKinegeo), Some((3800.0, DistKind::Gspphot)));

        let geo_only = Row {
            r_med_kinegeo: f32::NAN,
            ..weak
        };
        assert_eq!(geo_only.distance_with(DistVelMode::ReplaceWeak), Some((4200.0, DistKind::Weak)));

        // PreferKinegeo 2-tier checks:
        // 1. High-SNR reliable parallax also uses r_med_kinegeo (no SNR=5 discontinuity).
        let high_snr = Row {
            r_med_geo: 290.0,
            r_med_kinegeo: 285.0,
            ..row()
        };
        assert_eq!(
            high_snr.distance_with(DistVelMode::PreferKinegeo),
            Some((285.0, DistKind::Parallax))
        );
        // 2. Unreliable astrometry goes strictly to Weak, preferring gspphot over poisoned kinegeo.
        let unrel_with_gsp = Row {
            unreliable: true,
            distance_gspphot: 2100.0,
            r_med_kinegeo: 22.0,
            ..weak
        };
        assert_eq!(
            unrel_with_gsp.distance_with(DistVelMode::PreferKinegeo),
            Some((2100.0, DistKind::Weak))
        );
        let unrel_no_gsp = Row {
            unreliable: true,
            distance_gspphot: f32::NAN,
            r_med_kinegeo: 7000.0,
            ..weak
        };
        assert_eq!(
            unrel_no_gsp.distance_with(DistVelMode::PreferKinegeo),
            Some((7000.0, DistKind::Weak))
        );
        // 3. 2-parameter star (no parallax, no distvel, no gspphot) lands on the 110 kpc shell in Weak.
        let no_dist = Row {
            parallax: f64::NAN,
            parallax_error: f32::NAN,
            parallax_over_error: f32::NAN,
            distance_gspphot: f32::NAN,
            r_med_geo: f32::NAN,
            r_med_kinegeo: f32::NAN,
            ..row()
        };
        assert_eq!(
            no_dist.distance_with(DistVelMode::PreferKinegeo),
            Some((NO_DISTANCE_SHELL_PC, DistKind::Weak))
        );
    }
}
