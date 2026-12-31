//! Reads an append-only versioned DR4 catalog (`catalog.json`) produced by `dr4-store`.
//!
//! When `--dr4-source` (or the `From:` field) points to a folder or HTTP URL containing
//! `catalog.json`, the app lists every release in the DR4 panel so the user can switch live
//! between "before" and "after" builds from the same root without restarting.

#[cfg(not(target_arch = "wasm32"))]
use crate::dr4_source::Dr4Source;
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

pub const CATALOG_FORMAT: &str = "dr4-catalog-1";
/// The version that is in the main folder of the server, and not in `releases`. Older apps show only this one.
pub const MAIN: &str = "current";
/// The version that the page shows if its address names none. It starts with that before it has the list of versions, which
/// has to say the same. `web/index.html` has it too.
#[cfg(any(test, target_arch = "wasm32"))]
pub const DEFAULT: &str = "with-members";

/// The folder of a version on the server, with a slash at the end. `None` if this cannot be the name of one.
#[cfg(any(test, target_arch = "wasm32"))]
pub fn release_folder(id: &str) -> Option<String> {
    let is_name = !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    is_name.then(|| if id == MAIN { String::new() } else { format!("releases/{id}/") })
}

/// How the panel calls the versions that we have published, in English.
pub fn known_label(id: &str) -> Option<&'static str> {
    Some(match id {
        MAIN => "Gaia DR4",
        "before-corrections" => "Gaia DR4, uncorrected",
        "milky-way-model" => "gdr4distvel",
        "with-members" => "gdr4distvel + clusters",
        _ => return None,
    })
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Dr4Catalog {
    pub format: String,
    pub default: String,
    pub releases: Vec<ReleaseEntry>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ReleaseEntry {
    pub id: String,
    pub label: String,
    pub path: String,
    pub created: String,
    pub stars: u64,
    pub recipe: ReleaseRecipe,
    pub coverage: ReleaseCoverage,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ReleaseRecipe {
    pub distvel_mode: String,
    pub bands: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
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

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct CoveredRegion {
    pub order: u8,
    pub ipix: u64,
    pub l_deg: f64,
    pub b_deg: f64,
    pub radius_deg: f64,
}

impl ReleaseCoverage {
    /// Regions that define either a partial release's footprint or the patched subset of a full-sky release.
    pub fn highlighted_regions(&self) -> &[CoveredRegion] {
        match self {
            Self::All => &[],
            Self::Regions { regions } => regions,
            Self::AllWithPatchedRegions { patched_regions } => patched_regions,
        }
    }

    pub fn is_partial(&self) -> bool {
        matches!(self, Self::Regions { .. })
    }

    pub fn summary(&self) -> Option<String> {
        match self {
            Self::All => None,
            Self::Regions { regions } => Some(format_region_summary("Partial", regions)),
            Self::AllWithPatchedRegions { patched_regions } => {
                Some(format_region_summary("Patched", patched_regions))
            }
        }
    }

    /// Mean Galactic direction `(l_deg, b_deg, max_radius_deg)` of the highlighted regions.
    pub fn target_direction(&self) -> Option<(f64, f64, f64)> {
        let regs = self.highlighted_regions();
        if regs.is_empty() {
            return None;
        }
        let (mut sx, mut sy, mut sz) = (0.0, 0.0, 0.0);
        let mut max_r = 0.0f64;
        for r in regs {
            let (sl, cl) = r.l_deg.to_radians().sin_cos();
            let (sb, cb) = r.b_deg.to_radians().sin_cos();
            sx += cb * cl;
            sy += cb * sl;
            sz += sb;
            max_r = max_r.max(r.radius_deg);
        }
        let norm = (sx * sx + sy * sy + sz * sz).sqrt();
        if norm < 1e-9 {
            return Some((regs[0].l_deg, regs[0].b_deg, regs[0].radius_deg));
        }
        let l = sy.atan2(sx).to_degrees().rem_euclid(360.0);
        let b = (sz / norm).clamp(-1.0, 1.0).asin().to_degrees();
        Some((l, b, max_r))
    }
}

fn format_region_summary(prefix: &str, regions: &[CoveredRegion]) -> String {
    match regions {
        [] => format!("{prefix}: 0 regions"),
        [r] => format!(
            "{prefix}: 1 region (l={:.1}°, b={:+.1}°, ~{:.1}°)",
            r.l_deg,
            r.b_deg,
            r.radius_deg * 2.0
        ),
        many => format!(
            "{prefix}: {} regions (l={:.1}°, b={:+.1}°)",
            many.len(),
            many[0].l_deg,
            many[0].b_deg
        ),
    }
}

fn is_safe_rel_path(path: &str) -> bool {
    // The folder of the catalog itself.
    if path == "." {
        return true;
    }
    let clean = path.replace('\\', "/");
    let clean = clean.trim_end_matches('/');
    !clean.is_empty()
        && !clean.starts_with('/')
        && !clean.contains(':')
        && !clean.split('/').any(|s| s.is_empty() || s == "." || s == "..")
}

impl Dr4Catalog {
    #[cfg(not(target_arch = "wasm32"))]
    /// Load `catalog.json` from a local folder or HTTP server if present. Returns `Ok(None)` when
    /// `root` is a plain single-release source without `catalog.json`. That of a server is kept in `cache_dir`, because
    /// the app has to know without a connection which version its downloaded stars are of.
    pub fn load(root: &Dr4Source, online: bool, cache_dir: &std::path::Path) -> Result<Option<Self>> {
        let bytes = match root {
            Dr4Source::Folder(dir) => {
                let path = dir.join("catalog.json");
                if !path.is_file() {
                    return Ok(None);
                }
                std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?
            }
            Dr4Source::Server(url) => {
                let hash = url.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
                let kept = cache_dir.join(format!("dr4-catalog-{hash:016x}.json"));
                let last = || std::fs::read(&kept).ok().and_then(|bytes| Self::read(&bytes).ok());
                if !online {
                    return Ok(last());
                }
                let url = format!("{}/catalog.json", url.trim_end_matches('/'));
                let client = reqwest::blocking::Client::builder()
                    .connect_timeout(Duration::from_secs(5))
                    .timeout(Duration::from_secs(10))
                    .build()?;
                let resp = match client.get(&url).send() {
                    Ok(r) => r,
                    Err(_) => return Ok(last()),
                };
                if resp.status().as_u16() == 404 {
                    let _ = std::fs::remove_file(&kept);
                    return Ok(None);
                }
                // Some servers send a page instead of saying that there is no such file.
                let sent = resp.error_for_status().and_then(|r| r.bytes()).ok();
                let Some((bytes, catalog)) = sent.and_then(|b| Some((Self::read(&b).ok()?, b))).map(|(c, b)| (b, c)) else {
                    return Ok(last());
                };
                let part = kept.with_extension("part");
                let _ = std::fs::create_dir_all(cache_dir);
                let _ = std::fs::write(&part, &bytes).and_then(|()| std::fs::rename(&part, &kept));
                return Ok(Some(catalog));
            }
            Dr4Source::Sqlite(_) => return Ok(None),
        };
        Self::read(&bytes).map(Some)
    }

    pub fn read(json: &[u8]) -> Result<Self> {
        let cat: Self = serde_json::from_slice(json).context("parsing catalog.json")?;
        ensure!(
            cat.format == CATALOG_FORMAT,
            "unsupported catalog.json format {:?}",
            cat.format
        );
        ensure!(!cat.releases.is_empty(), "catalog.json has no releases");
        for r in &cat.releases {
            ensure!(
                is_safe_rel_path(&r.path),
                "release {:?} has invalid path {:?}",
                r.id,
                r.path
            );
        }
        Ok(cat)
    }

    pub fn release(&self, id: &str) -> Option<&ReleaseEntry> {
        self.releases.iter().find(|r| r.id == id)
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Pick the requested release if present, else `default`, else the last release.
    pub fn pick_release_id(&self, preferred: Option<&str>) -> &str {
        if let Some(id) = preferred {
            if self.release(id).is_some() {
                return self.release(id).unwrap().id.as_str();
            }
        }
        if let Some(r) = self.release(&self.default) {
            return r.id.as_str();
        }
        self.releases.last().unwrap().id.as_str()
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Resolve a release ID to its concrete [`Dr4Source`] under `root`.
    pub fn resolve(&self, root: &Dr4Source, id: &str) -> Option<Dr4Source> {
        let rel = self.release(id)?;
        if !is_safe_rel_path(&rel.path) {
            return None;
        }
        if rel.path == "." {
            return Some(root.clone());
        }
        let clean = rel.path.replace('\\', "/");
        let clean = clean.trim_matches('/');
        match root {
            Dr4Source::Folder(dir) => {
                let mut out = dir.clone();
                for seg in clean.split('/') {
                    out.push(seg);
                }
                Some(Dr4Source::Folder(out))
            }
            Dr4Source::Server(url) => Some(Dr4Source::Server(format!(
                "{}/{}",
                url.trim_end_matches('/'),
                clean
            ))),
            Dr4Source::Sqlite(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_and_resolves_local_catalog() {
        let dir = std::env::temp_dir().join("star_map_dr4_catalog_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let json = r#"{
          "format": "dr4-catalog-1",
          "default": "v1-base",
          "releases": [
            {
              "id": "v1-base",
              "label": "DR4 baseline",
              "path": "releases/v1-base",
              "created": "2026-12-27T00:00:00Z",
              "stars": 1856279490,
              "recipe": { "distvel_mode": "none", "bands": ["dust", "nodust"] },
              "coverage": { "kind": "all" }
            },
            {
              "id": "v2-m7",
              "label": "M7 gdr4distvel",
              "path": "releases/v2-m7",
              "created": "2026-12-29T13:00:00Z",
              "stars": 1181408,
              "recipe": { "distvel_mode": "replace-weak", "bands": ["seen"] },
              "coverage": {
                "kind": "regions",
                "regions": [{ "order": 6, "ipix": 28711, "l_deg": 356.1, "b_deg": -4.5, "radius_deg": 0.65 }]
              }
            }
          ]
        }"#;
        std::fs::write(dir.join("catalog.json"), json).unwrap();
        let root = Dr4Source::Folder(dir.clone());
        let cat = Dr4Catalog::load(&root, false, &dir).unwrap().unwrap();
        assert_eq!(cat.pick_release_id(None), "v1-base");
        assert_eq!(cat.pick_release_id(Some("v2-m7")), "v2-m7");
        assert_eq!(cat.pick_release_id(Some("missing")), "v1-base");
        assert_eq!(
            cat.resolve(&root, "v2-m7"),
            Some(Dr4Source::Folder(dir.join("releases").join("v2-m7")))
        );
        let r2 = cat.release("v2-m7").unwrap();
        assert!(r2.coverage.is_partial());
        assert!(r2.coverage.summary().unwrap().contains("356.1"));
        let (l, b, rad) = r2.coverage.target_direction().unwrap();
        assert!((l - 356.1).abs() < 0.01 && (b - (-4.5)).abs() < 0.01 && (rad - 0.65).abs() < 0.01);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_path_traversal() {
        assert!(!is_safe_rel_path("../escape"));
        assert!(!is_safe_rel_path("/abs/path"));
        assert!(!is_safe_rel_path("C:/abs"));
        assert!(is_safe_rel_path("releases/2026-12-29-m7"));
        assert!(!is_safe_rel_path("releases/./x") && !is_safe_rel_path(".."));
    }

    #[test]
    fn the_server_has_all_versions_where_the_page_looks_for_them() {
        let cat = Dr4Catalog::read(include_bytes!("../web/catalog.json")).unwrap();
        assert!(cat.release(&cat.default).is_some() && cat.default == DEFAULT);
        assert!(cat.releases[0].id == DEFAULT && cat.release(MAIN).unwrap().path == ".");
        assert!(include_str!("../web/index.html").contains(&format!("exec(location.hash)?.[1] ?? \"{DEFAULT}\";")));
        let root = Dr4Source::Server("https://x/gaia-dr4".to_string());
        for r in &cat.releases {
            let folder = release_folder(&r.id).unwrap();
            let url = format!("https://x/gaia-dr4/{folder}");
            assert_eq!(cat.resolve(&root, &r.id), Some(Dr4Source::Server(url.trim_end_matches('/').to_string())));
            assert!(known_label(&r.id).is_some(), "{}", r.id);
        }
        assert_eq!(release_folder("../x"), None);
        assert_eq!(release_folder(""), None);
    }
}
