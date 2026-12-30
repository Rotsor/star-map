//! Makes `globular_clusters.csv` from the list of clusters of Hunt et al. 2026 (`clusters.parquet`) and the page with the
//! parameters of globular clusters by Baumgardt et al. (`parameter.html`). Both are downloaded by hand.

use super::gaia;
use anyhow::{ensure, Context, Result};
use std::path::Path;

/// A cluster is the same in both if the centres are this close. The farthest match is 0.06 degrees away, and the closest other
/// one 0.39.
const SAME_DEG: f64 = 0.1;

fn separation_deg(a: [f64; 2], b: [f64; 2]) -> f64 {
    let ([a0, a1], [b0, b1]) = (a.map(f64::to_radians), b.map(f64::to_radians));
    let h = ((a1 - b1) / 2.0).sin().powi(2) + a1.cos() * b1.cos() * ((a0 - b0) / 2.0).sin().powi(2);
    2.0 * h.sqrt().asin().to_degrees()
}

/// Right ascension, declination, distance in kpc, and projected half-light radius in pc of each cluster of the page.
fn parameters(page: &str) -> Vec<[f64; 4]> {
    let number = |cell: &str| -> Option<f64> {
        let (_, text) = cell.split_once('>')?;
        // Without tags, and without the error after the number.
        let text: String = text.split('<').map(|t| t.split_once('>').map_or(t, |t| t.1)).collect();
        let text = text.trim_start();
        let end = text.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(text.len());
        text[..end].parse().ok()
    };
    let page = page.replace("<TD", "<td").replace("<TR", "<tr");
    let row = |row: &str| {
        let cells: Vec<&str> = row.split("<td").skip(1).collect();
        let at = |i: usize| number(cells.get(i)?);
        Some([at(1)?, at(2)?, at(3)?, at(11)?])
    };
    page.split("<tr").filter_map(row).collect()
}

/// The text of `globular_clusters.csv`.
pub fn table(clusters: &Path, page: &Path) -> Result<String> {
    let known = parameters(&String::from_utf8_lossy(&std::fs::read(page)?));
    ensure!(known.len() > 150, "{page:?} has only {} clusters", known.len());
    let mut lines = Vec::new();
    for c in gaia::read_clusters(clusters)?.iter().filter(|c| c.kind == "g" && !c.is_in_clouds) {
        let away = |k: &&[f64; 4]| separation_deg([c.ra, c.dec], [k[0], k[1]]);
        let nearest = known.iter().min_by(|a, b| away(a).total_cmp(&away(b))).context("no clusters")?;
        if away(&nearest) < SAME_DEG {
            let [ra, dec, kpc, radius] = nearest;
            lines.push((c.id, format!("{},{},{ra:?},{dec:?},{:.0},{radius:?}\n", c.id, c.name, kpc * 1000.0)));
        }
    }
    lines.sort_by_key(|l| l.0);
    Ok("id,name,ra,dec,pc,half_light_pc\n".to_string() + &lines.into_iter().map(|l| l.1).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_found_in_the_page() {
        let cells = "<td>1</td>".repeat(7);
        let page = format!("<tr><th>Cluster</th></tr><TR><TD><a href=x>NGC 104</a></td><td align=right>6.02379</td><td>-72.08131</td><td> 4.52 &plusmn; 0.03</td>{cells}<td><b>4.03</b></td></tr>");
        assert_eq!(parameters(&page), [[6.02379, -72.08131, 4.52, 4.03]]);
        assert!((separation_deg([10.0, 60.0], [12.0, 60.0]) - 1.0).abs() < 1e-3);
    }
}
