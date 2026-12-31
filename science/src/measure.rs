//! How complete the downloads are, and how good the distances. The numbers in `DISTANCES.md` come from here.

use anyhow::{ensure, Result};
use science::files::gaia::{self, SkyFile};
use science::files::{files_at, gdr4distvel, parallel, Inputs, ALL_IDS};
use science::star::{lb_to_galactic, radec_to_galactic};
use science::star::Origin;
use science::{Kind, Mode, RawStar};
use std::path::Path;
use std::sync::Mutex;

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted.get(((sorted.len().max(1) - 1) as f64 * p).round() as usize).copied().unwrap_or(f64::NAN)
}

fn percent(n: u64, of: u64) -> f64 {
    100.0 * n as f64 / of.max(1) as f64
}

/// Whether `gdr4distvel` files of the whole sky are undamaged, and have the same stars with a parallax as ESA's.
pub fn check(cache: &Path, dir: &Path, jobs: usize) -> Result<()> {
    let client = gaia::client()?;
    let all = gaia::catalog(&client, cache)?;
    let regions = gdr4distvel::unique_regions(&all);
    // Rows here, rows there, in both, with a parallax, those of them that are missing here, no distance here, a
    // range that does not contain the distance, and stars in both without a parallax, and without a brightness.
    let sums = Mutex::new([0u64; 9]);
    let examples = Mutex::new(Vec::new());
    parallel(regions.len(), jobs, |i| {
        let (order, ipix) = regions[i];
        ensure!(gdr4distvel::is_complete(dir, order, ipix), "order {order} pixel {ipix} is not complete");
        let table = gdr4distvel::load_region(dir, order, ipix)?;
        ensure!(table.ids.is_sorted_by(|a, b| a < b), "order {order} pixel {ipix} is not sorted");
        let mut n = [0u64; 9];
        n[0] = table.ids.len() as u64;
        for v in &table.vals {
            n[5] += !(v.r_med_kinegeo > 0.0) as u64;
            n[6] += (v.r_med_kinegeo > 0.0 && !(v.r_lo_kinegeo <= v.r_med_kinegeo && v.r_med_kinegeo <= v.r_hi_kinegeo)) as u64;
        }
        let mut found = Vec::new();
        for f in all.iter().filter(|f| (f.order, f.ipix) == (order, ipix)) {
            gaia::read_file(&client, Some(cache), f, &[ALL_IDS], |part| {
                n[1] += part.len() as u64;
                for r in &part {
                    let (has, is_here) = (r.parallax.is_finite(), table.ids.binary_search(&r.source_id).is_ok());
                    n[2] += is_here as u64;
                    n[3] += has as u64;
                    n[4] += (has && !is_here) as u64;
                    n[7] += (is_here && !has) as u64;
                    n[8] += (is_here && r.g.is_nan()) as u64;
                    if has != is_here {
                        found.push(r.source_id);
                    }
                }
                Ok(())
            })?;
        }
        let mut sums = sums.lock().unwrap();
        sums.iter_mut().zip(n).for_each(|(sum, n)| *sum += n);
        examples.lock().unwrap().extend(found.into_iter().take(1));
        Ok(())
    })?;
    let [here, there, both, parallax, missing, none, odd, without, dark] = sums.into_inner().unwrap();
    println!("{} regions are undamaged: {here} stars, {none} without a distance, {odd} with a range that does not contain it", regions.len());
    println!("ESA has {there} stars, {parallax} with a parallax, of which {missing} are missing here");
    println!("{} stars here are not in ESA's files, {without} have no parallax there, and {dark} no brightness", here - both);
    let mut examples = examples.into_inner().unwrap();
    examples.sort_unstable();
    println!("some that differ: {:?}", &examples[..examples.len().min(5)]);
    Ok(())
}

/// Galactic longitude and latitude, radius in degrees, and distance in pc of objects that fill their middle on the sky,
/// so that most stars there belong to them. Globular clusters: Baumgardt et al. Large Cloud: Pietrzynski et al. 2019. Small
/// Cloud: Graczyk et al. 2020. M67: Hunt et al. 2026.
const KNOWN: [(&str, f64, f64, f64, f64); 12] = [
    ("M67", 215.70, 31.90, 0.2, 839.0),
    ("NGC 6397", 338.17, -11.96, 0.08, 2_480.0),
    ("47 Tucanae", 305.89, -44.89, 0.15, 4_520.0),
    ("Omega Centauri", 309.10, 14.97, 0.15, 5_430.0),
    ("M13", 59.01, 40.91, 0.08, 7_420.0),
    ("M5", 3.86, 46.80, 0.08, 7_480.0),
    ("M92", 68.34, 34.86, 0.06, 8_500.0),
    ("M3", 42.22, 78.71, 0.08, 10_180.0),
    ("M15", 65.01, -27.31, 0.06, 10_710.0),
    ("M2", 53.37, -35.77, 0.06, 11_690.0),
    ("LMC", 280.47, -32.89, 0.7, 49_600.0),
    ("SMC", 302.81, -44.33, 0.5, 62_400.0),
];

/// Compares the distances of the stars in these files, and where each version puts stars of [`KNOWN`] objects.
pub fn measure(inputs: &Inputs, all: &[SkyFile], files: &[SkyFile], jobs: usize) -> Result<()> {
    inputs.check(files, Mode::WithMembers)?;
    #[derive(Default)]
    struct Found {
        /// New distances divided by those from a parallax that is at least 10 times its error.
        ratios: Vec<f64>,
        /// Stars whose current distance is from the spectrum: that, and the new one.
        spectrum: [Vec<f64>; 2],
        /// Plausible stars by the parallax divided by its error: below 1, 2, 5, and above.
        plausible: [u64; 4],
        /// With a parallax: all, marked, and marked with a distance from the spectrum.
        stars: [u64; 3],
        /// Marked stars within 100 pc by the guess, and by the catalogue. Of those with a spectrum, by both.
        close: [u64; 4],
        marked: [Vec<f64>; 2],
        /// For each of [`Origin::ALL`]: all stars, plausible ones, and those of them within 100 pc by both distances.
        origins: [[u64; 4]; 4],
    }
    let found = Mutex::new(Found::default());
    parallel(files.len(), jobs, |i| {
        let mut n = Found::default();
        inputs.read(&files[i], ALL_IDS, Mode::MilkyWay, |part| {
            for s in part.iter().filter(|s| s.r_med_kinegeo > 0.0) {
                let (new, spectrum) = (s.r_med_kinegeo as f64, s.distance_gspphot as f64);
                let is_close = |pc: f64| (pc < 100.0) as u64;
                n.stars[0] += 1;
                let now = Mode::GaiaOnly.distance(s);
                let is_plausible = Mode::MilkyWay.distance(s).is_some_and(|d| d.1 != Kind::Unreliable);
                let origin = &mut n.origins[s.origin as usize];
                origin[0] += 1;
                if is_plausible {
                    origin[1] += 1;
                    origin[2] += is_close(new);
                    n.plausible[[1.0, 2.0, 5.0].iter().filter(|&&limit| s.parallax_over_error >= limit).count()] += 1;
                }
                origin[3] += now.map_or(0, |(pc, kind)| if kind == Kind::Unreliable { 0 } else { is_close(pc) });
                match now {
                    Some((pc, Kind::Parallax)) if s.parallax_over_error >= 10.0 => n.ratios.push(new / pc),
                    Some((pc, Kind::Estimate)) => {
                        n.spectrum[0].push(pc);
                        n.spectrum[1].push(new);
                    }
                    _ => {}
                }
                if s.unreliable {
                    n.stars[1] += 1;
                    n.close[0] += now.map_or(0, |(pc, kind)| if kind == Kind::Unreliable { is_close(pc) } else { 0 });
                    n.close[1] += is_close(new);
                    n.marked[1].push(new);
                    if spectrum > 0.0 {
                        n.stars[2] += 1;
                        n.close[2] += is_close(spectrum);
                        n.close[3] += is_close(new);
                        n.marked[0].push(spectrum);
                    }
                }
            }
            Ok(())
        })?;
        let mut f = found.lock().unwrap();
        f.ratios.append(&mut n.ratios);
        for i in 0..2 {
            f.spectrum[i].append(&mut n.spectrum[i]);
            f.marked[i].append(&mut n.marked[i]);
        }
        f.plausible.iter_mut().zip(n.plausible).for_each(|(a, b)| *a += b);
        f.origins.iter_mut().flatten().zip(n.origins.into_iter().flatten()).for_each(|(a, b)| *a += b);
        f.stars.iter_mut().zip(n.stars).for_each(|(a, b)| *a += b);
        f.close.iter_mut().zip(n.close).for_each(|(a, b)| *a += b);
        Ok(())
    })?;
    let mut f = found.into_inner().unwrap();
    let [spectrum, marked] = [&mut f.spectrum, &mut f.marked];
    [&mut f.ratios].into_iter().chain(spectrum).chain(marked).for_each(|v| v.sort_unstable_by(f64::total_cmp));
    println!("{} files, {} stars in gdr4distvel", files.len(), f.stars[0]);
    println!(
        "Parallax at least 10 times its error: 98% of the {} new distances are {:.2} to {:.2} times the inverse parallax",
        f.ratios.len(), percentile(&f.ratios, 0.01), percentile(&f.ratios, 0.99),
    );
    println!(
        "Current distance from the spectrum: {} stars, median {:.0} pc, and {:.0} pc in gdr4distvel",
        f.spectrum[0].len(), percentile(&f.spectrum[0], 0.5), percentile(&f.spectrum[1], 0.5),
    );
    let plausible: u64 = f.plausible.iter().sum();
    println!(
        "Plausible new distances: {plausible}. The parallax is less than 1, 2 and 5 times its error for {:.0}%, {:.0}% and {:.0}%",
        percent(f.plausible[0], plausible), percent(f.plausible[..2].iter().sum(), plausible), percent(f.plausible[..3].iter().sum(), plausible),
    );
    println!(
        "Marked by ESA: {} ({:.0}%), median {:.0} pc in gdr4distvel, and closer than 100 pc: {} there, {} guesses now",
        f.stars[1], percent(f.stars[1], f.stars[0]), percentile(&f.marked[1], 0.5), f.close[1], f.close[0],
    );
    println!(
        "  of these with a spectrum: {}, median {:.0} pc by that, and closer than 100 pc: {} by that, {} in gdr4distvel",
        f.stars[2], percentile(&f.marked[0], 0.5), f.close[2], f.close[3],
    );
    for (origin, [all, plausible, new, now]) in Origin::ALL.iter().zip(f.origins) {
        println!("{origin:?}: {all} stars, {plausible} plausible, of which {new} are closer than 100 pc in gdr4distvel, and {now} now");
    }
    println!("Known objects: stars, median distance in pc, and share within 20% of the true one");
    parallel(KNOWN.len(), jobs, |k| known(inputs, all, k))
}

fn known(inputs: &Inputs, all: &[SkyFile], k: usize) -> Result<()> {
    let (name, l, b, radius, truth) = KNOWN[k];
    let files = files_at(all, l, b);
    if inputs.check(&files, Mode::WithMembers).is_err() {
        println!("{name}: not downloaded");
        return Ok(());
    }
    let (middle, edge) = (lb_to_galactic(l, b, 1.0), radius.to_radians().cos());
    let mut stars: Vec<RawStar> = Vec::new();
    for f in &files {
        inputs.read(f, ALL_IDS, Mode::WithMembers, |mut part| {
            part.retain(|s| radec_to_galactic(s.ra, s.dec).iter().zip(middle).map(|(a, b)| a * b).sum::<f64>() > edge);
            stars.append(&mut part);
            Ok(())
        })?;
    }
    let mut text = format!("{name}, {truth} pc");
    let mut line = |label: &str, mut pc: Vec<f64>| {
        pc.sort_unstable_by(f64::total_cmp);
        let right = pc.iter().filter(|&&d| (d / truth - 1.0).abs() < 0.2).count();
        text += &format!("\n  {label:<38} {:>8} {:>7.0} {:>5.1}%", pc.len(), percentile(&pc, 0.5), percent(right as u64, pc.len() as u64));
    };
    for mode in Mode::ALL {
        for (group, most) in [("Plausible", Kind::Estimate), ("+ Unreliable", Kind::Unreliable)] {
            let found = stars.iter().filter_map(|s| mode.distance(s)).filter(|d| d.1 as u8 <= most as u8);
            line(&format!("{}, {group}", mode.name()), found.map(|d| d.0).collect());
        }
    }
    for (group, marked) in [("not marked", false), ("marked", true)] {
        let both = || stars.iter().filter(|s| s.unreliable == marked && s.distance_gspphot > 0.0 && s.r_med_kinegeo > 0.0);
        line(&format!("with a spectrum, {group}: by that"), both().map(|s| s.distance_gspphot as f64).collect());
        line(&format!("with a spectrum, {group}: gdr4distvel"), both().map(|s| s.r_med_kinegeo as f64).collect());
    }
    println!("{text}");
    Ok(())
}
