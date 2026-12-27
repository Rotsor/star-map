//! The few hundred bright stars that Gaia lacks, for `web/hipparcos.json`. The desktop app finds them by
//! comparing Gaia with the Hipparcos catalog, and `--export-hipparcos` writes them down for the page. That is
//! only needed again if Gaia's stars change, not if their files are arranged in another way.

use serde::{Deserialize, Serialize};

desktop! {
use crate::dr4_source::Dr4Source;
use crate::gaia3d::{Gaia3DState, Star3D};
use anyhow::{bail, Result};
use std::path::Path;
use std::time::{Duration, Instant};
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HipparcosStar {
    pub hip: u64,
    pub position: [f32; 3],
    pub plx_err_mas: f32,
    pub g_mag: f32,
    pub bp_rp: f32,
}

desktop! {
/// Write the stars that the desktop app adds to those of these DR4 files.
pub fn export(data_root: &Path, dir: &Path, out: &Path) -> Result<()> {
    let mut state = Gaia3DState::new(data_root, None);
    state.set_dr4_source(Dr4Source::Folder(dir.to_path_buf()));
    state.ensure_default_loaded();
    state.wait_for_dr4();
    if let Some(e) = &state.dr4.error {
        bail!("{e}");
    }
    let start = Instant::now();
    while !state.datasets.contains_key("hipparcos") {
        if let Some(e) = state.failed_messages.values().next() {
            bail!("{e}");
        }
        if start.elapsed() > Duration::from_secs(120) {
            bail!("the Hipparcos catalog did not load");
        }
        std::thread::sleep(Duration::from_millis(20));
        state.poll_background(0.0);
    }
    let star = |s: &Star3D| HipparcosStar {
        hip: s.catalog_id,
        position: [s.x, s.y, s.z],
        plx_err_mas: s.plx_err_mas,
        g_mag: s.g_mag,
        bp_rp: s.bp_rp,
    };
    let mut stars: Vec<HipparcosStar> = state.stars.stars.iter().map(star).collect();
    stars.sort_by_key(|s| s.hip);
    let lines: Vec<String> = stars.iter().map(serde_json::to_string).collect::<serde_json::Result<_>>()?;
    std::fs::write(out, format!("[\n{}\n]\n", lines.join(",\n")))?;
    println!("{} bright stars are only in the Hipparcos catalog, see {}", stars.len(), out.display());
    Ok(())
}
}
