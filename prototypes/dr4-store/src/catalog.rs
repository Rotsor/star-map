//! Append-only versioned catalog (`catalog.json` + per-release `meta.json`) for `dr4-cache`.
//!
//! Layout of a versioned root directory:
//! ```text
//! <root>/
//!   catalog.json
//!   inputs/
//!     gaia-columns/
//!     gdr4distvel/
//!   releases/
//!     <id>/
//!       meta.json
//!       dust/    (or manifest.json directly for single-band builds)
//!       nodust/
//! ```

use crate::sky;
use crate::source_cdn::SkyFile;
use crate::source_distvel;
use anyhow::{anyhow, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CATALOG_FORMAT: &str = "dr4-catalog-1";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Catalog {
    pub format: String,
    pub default: String,
    pub releases: Vec<ReleaseEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReleaseEntry {
    pub id: String,
    pub label: String,
    /// Relative path from the catalog root using forward slashes (e.g. `releases/2026-12-29-m7`).
    pub path: String,
    pub created: String,
    pub stars: u64,
    pub recipe: ReleaseRecipe,
    pub coverage: ReleaseCoverage,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReleaseRecipe {
    pub distvel_mode: String,
    pub bands: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReleaseCoverage {
    All,
    Regions {
        regions: Vec<CoveredRegion>,
    },
    AllWithPatchedRegions {
        patched_regions: Vec<CoveredRegion>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CoveredRegion {
    pub order: u8,
    pub ipix: u64,
    pub l_deg: f64,
    pub b_deg: f64,
    pub radius_deg: f64,
}

pub fn validate_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 96
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            && !id.starts_with('.')
            && !id.contains(".."),
        "release id {id:?} must use only [A-Za-z0-9._-] and no '..'"
    );
    Ok(())
}

pub fn normalize_rel_path(path: &str) -> Result<String> {
    let clean = path.replace('\\', "/");
    let clean = clean.trim_end_matches('/').to_string();
    ensure!(
        !clean.is_empty()
            && !clean.starts_with('/')
            && !clean.contains(':')
            && !clean.split('/').any(|seg| seg.is_empty() || seg == "." || seg == ".."),
        "release path {path:?} must be a clean relative path under the catalog root"
    );
    Ok(clean)
}

/// Compute sky coverage descriptors for a set of unique HEALPix regions.
pub fn describe_regions(regions: &[(u8, u64)]) -> Vec<CoveredRegion> {
    regions
        .iter()
        .map(|&(order, ipix)| {
            let (lon_rad, lat_rad) = cdshealpix::nested::center(order, ipix);
            let radius_rad =
                cdshealpix::largest_center_to_vertex_distance(order, lon_rad, lat_rad);
            let g = sky::radec_to_galactic(lon_rad.to_degrees(), lat_rad.to_degrees());
            let l_deg = g[1].atan2(g[0]).to_degrees().rem_euclid(360.0);
            let b_deg = g[2].clamp(-1.0, 1.0).asin().to_degrees();
            CoveredRegion {
                order,
                ipix,
                l_deg: (l_deg * 1000.0).round() / 1000.0,
                b_deg: (b_deg * 1000.0).round() / 1000.0,
                radius_deg: (radius_rad.to_degrees() * 1000.0).round() / 1000.0,
            }
        })
        .collect()
}

pub fn coverage_for(files: &[SkyFile], whole_sky: bool, patched: Option<&[(u8, u64)]>) -> ReleaseCoverage {
    if whole_sky {
        match patched {
            Some(p) if !p.is_empty() => ReleaseCoverage::AllWithPatchedRegions {
                patched_regions: describe_regions(p),
            },
            _ => ReleaseCoverage::All,
        }
    } else {
        ReleaseCoverage::Regions {
            regions: describe_regions(&source_distvel::unique_regions(files)),
        }
    }
}

/// Inspect a finished release directory (`dust/`, `nodust/`, or root `manifest.json`) and return
/// `(stars, band_names)`.
pub fn inspect_release_dir(dir: &Path) -> Result<(u64, Vec<String>)> {
    let mut bands = Vec::new();
    let mut stars = None;
    for sub in ["dust", "nodust"] {
        let m = dir.join(sub).join("manifest.json");
        if m.is_file() {
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&m)?)
                .with_context(|| format!("reading {}", m.display()))?;
            let n = v["stars"]
                .as_u64()
                .ok_or_else(|| anyhow!("{} has no `stars` count", m.display()))?;
            if let Some(prev) = stars {
                ensure!(
                    prev == n,
                    "{} has {n} stars, expected {prev} to match earlier band",
                    m.display()
                );
            }
            stars = Some(n);
            bands.push(sub.to_string());
        }
    }
    if bands.is_empty() {
        let m = dir.join("manifest.json");
        ensure!(
            m.is_file(),
            "{} has neither dust/manifest.json nor manifest.json",
            dir.display()
        );
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&m)?)
            .with_context(|| format!("reading {}", m.display()))?;
        let n = v["stars"]
            .as_u64()
            .ok_or_else(|| anyhow!("{} has no `stars` count", m.display()))?;
        let band = v["bands"].as_str().unwrap_or("seen").to_string();
        stars = Some(n);
        bands.push(band);
    }
    Ok((stars.unwrap(), bands))
}

pub fn load(root: &Path) -> Result<Option<Catalog>> {
    let path = root.join("catalog.json");
    if !path.is_file() {
        return Ok(None);
    }
    let cat: Catalog = serde_json::from_slice(&std::fs::read(&path)?)
        .with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        cat.format == CATALOG_FORMAT,
        "unsupported catalog format {:?}",
        cat.format
    );
    Ok(Some(cat))
}

pub fn ensure_id_unused(root: &Path, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    if let Some(cat) = load(root)? {
        ensure!(
            !cat.releases.iter().any(|r| r.id == id),
            "release {id:?} already exists in {}/catalog.json (append-only: choose a new --id)",
            root.display()
        );
    }
    let dir = root.join("releases").join(id);
    ensure!(
        !dir.exists(),
        "release directory {} already exists (append-only: choose a new --id)",
        dir.display()
    );
    Ok(dir)
}

/// Write `meta.json` inside the release folder (if not already present) and atomically append the
/// release entry to `<root>/catalog.json`.
pub fn append_release(root: &Path, entry: ReleaseEntry, set_default: bool) -> Result<Catalog> {
    validate_id(&entry.id)?;
    let _ = normalize_rel_path(&entry.path)?;
    std::fs::create_dir_all(root)?;

    let mut cat = load(root)?.unwrap_or_else(|| Catalog {
        format: CATALOG_FORMAT.to_string(),
        default: entry.id.clone(),
        releases: Vec::new(),
    });
    ensure!(
        !cat.releases.iter().any(|r| r.id == entry.id),
        "release {:?} already exists in {}/catalog.json",
        entry.id,
        root.display()
    );

    let rel_dir = root.join(&entry.path);
    let meta_path = rel_dir.join("meta.json");
    if !meta_path.exists() {
        atomic_write_json(&meta_path, &entry)?;
    }

    if set_default || cat.releases.is_empty() {
        cat.default = entry.id.clone();
    }
    cat.releases.push(entry);
    atomic_write_json(&root.join("catalog.json"), &cat)?;
    Ok(cat)
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`) without extra dependencies.
pub fn utc_now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Howard Hinnant civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if mo <= 2 { 1 } else { 0 };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_only_catalog_round_trips_and_rejects_duplicates() {
        let root = std::env::temp_dir().join("dr4_store_catalog_test");
        let _ = std::fs::remove_dir_all(&root);
        let r1_dir = ensure_id_unused(&root, "v1-base").unwrap();
        std::fs::create_dir_all(r1_dir.join("dust")).unwrap();
        std::fs::write(
            r1_dir.join("dust/manifest.json"),
            r#"{"stars": 1000, "bands": "seen"}"#,
        )
        .unwrap();
        let (stars, bands) = inspect_release_dir(&r1_dir).unwrap();
        assert_eq!((stars, bands.as_slice()), (1000, &["dust".to_string()][..]));

        let e1 = ReleaseEntry {
            id: "v1-base".into(),
            label: "Baseline".into(),
            path: "releases/v1-base".into(),
            created: utc_now_iso(),
            stars,
            recipe: ReleaseRecipe {
                distvel_mode: "none".into(),
                bands,
            },
            coverage: ReleaseCoverage::All,
        };
        let cat = append_release(&root, e1.clone(), false).unwrap();
        assert_eq!(cat.default, "v1-base");
        assert_eq!(cat.releases.len(), 1);
        assert!(r1_dir.join("meta.json").is_file());

        // Duplicate id must be rejected.
        assert!(ensure_id_unused(&root, "v1-base").is_err());
        assert!(append_release(&root, e1, false).is_err());

        // Appending a second partial release preserves default unless set_default=true.
        let r2_dir = ensure_id_unused(&root, "v2-m7").unwrap();
        std::fs::create_dir_all(&r2_dir).unwrap();
        let e2 = ReleaseEntry {
            id: "v2-m7".into(),
            label: "M7 distvel".into(),
            path: "releases/v2-m7".into(),
            created: utc_now_iso(),
            stars: 500,
            recipe: ReleaseRecipe {
                distvel_mode: "replace-weak".into(),
                bands: vec!["seen".into()],
            },
            coverage: ReleaseCoverage::Regions {
                regions: describe_regions(&[(6, 28711)]),
            },
        };
        let cat = append_release(&root, e2, false).unwrap();
        assert_eq!(cat.default, "v1-base");
        assert_eq!(cat.releases.len(), 2);
        let reloaded = load(&root).unwrap().unwrap();
        assert_eq!(reloaded, cat);
        let _ = std::fs::remove_dir_all(&root);
    }
}
