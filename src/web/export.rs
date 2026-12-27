//! `--export-web`: makes the [`super::start_files`] from the packed files of Gaia DR4.

use super::start_files::{
    checksum_text, shell_of, write_cubes, write_details, write_shell, HipparcosStar, ShellHeader,
    NEAREST_PC, NUM_SHELLS, SHELL_G,
};
use crate::dr4_packed::{
    detail_block, encode_render_block, for_each_mag, Folder, Packed, Part, ReadBlocks, RenderBlock,
    RENDER,
};
use crate::dr4_source::{Dr4Reader, Dr4Source, OpenDr4};
use crate::dr4_store::{distance_range, position, Dr4Cube, Dr4Distances};
use crate::gaia3d::{Gaia3DState, Star3D};
use crate::wcs::Vec3;
use anyhow::{anyhow, bail, Context, Result};
use rayon::prelude::*;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

/// Stars per block, as in `render.bin`.
const BLOCK_STARS: usize = 8_192;
const SUN: Vec3 = Vec3 { x: 0.0, y: 0.0, z: 0.0 };

/// Cell and record of a star, with its magnitude and, instead of dust, its parallax error.
type Record = (u64, [u8; RENDER]);

/// Contents of the start files with their names.
pub fn start_files(
    packed: &Packed,
    folder: &Folder,
    open: &OpenDr4,
    hipparcos: Vec<HipparcosStar>,
) -> Result<Vec<(String, Vec<u8>)>> {
    let contents = &packed.contents;
    let shells = bright_stars(packed, folder, open)?;
    let mut files = Vec::new();
    let mut hipparcos = Some(hipparcos);
    for (i, records) in shells.iter().enumerate() {
        let parts: Vec<&[Record]> = records.chunks(BLOCK_STARS).collect();
        let blocks: Vec<Vec<u8>> =
            parts.par_iter().map(|p| encode_render_block(p, 19)).collect::<Result<_>>()?;
        let list = parts.iter().zip(&blocks);
        let header = ShellHeader {
            checksum: checksum_text(contents.checksum),
            blocks: list.map(|(p, b)| (p[0].0, p.len() as u32, b.len() as u32)).collect(),
            hipparcos: hipparcos.take().unwrap_or_default(),
        };
        files.push((format!("stars{i}.bin"), write_shell(&header, &blocks)?));
    }
    let shell_bytes = std::array::from_fn(|i| files[i].1.len() as u64);
    files.push(("cubes.bin".to_string(), write_cubes(contents, &open.index, shell_bytes)?));
    files.push(("details.bin".to_string(), write_details(contents)?));
    Ok(files)
}

/// The stars for each file with bright stars in the order of the packed files.
fn bright_stars(packed: &Packed, folder: &Folder, open: &OpenDr4) -> Result<Vec<Vec<Record>>> {
    let contents = &packed.contents;
    let mut blocks = BTreeSet::new();
    let limit = SHELL_G[SHELL_G.len() - 1];
    open.index.each_cube(Dr4Distances::All, |cube, brightest| {
        // Rounding must not hide a star, and a few cubes too many do no harm.
        let nearest = distance_range(cube.aabb(), SUN).0;
        if nearest <= NEAREST_PC || brightest + 5.0 * nearest.log10() - 5.0 < limit + 0.01 {
            blocks.extend(contents.blocks_of(cube));
        }
    });
    let blocks: Vec<usize> = blocks.into_iter().collect();
    println!("Looking for bright stars in {} of {} blocks...", blocks.len(), contents.blocks.len());
    let found: Vec<Vec<Vec<Record>>> = blocks
        .par_iter()
        .map(|&at| -> Result<_> {
            let block = &contents.blocks[at];
            let render = folder.read(contents, Part::Render, at..at + 1)?;
            let render = RenderBlock::new(&render, block)?;
            let columns = render.columns();
            let mut shells = vec![Vec::new(); NUM_SHELLS as usize];
            let mut details = Vec::new();
            for (cell, run) in render.runs() {
                let (origin, size) = Dr4Cube { first: cell, level: 0 }.origin_and_size();
                for_each_mag(&columns, run, |i, mag| {
                    let mut record: [u8; RENDER] = std::array::from_fn(|b| columns[b][i]);
                    let p = position(&record, origin, size);
                    let shell = shell_of(mag, p);
                    if shell < NUM_SHELLS {
                        record[8..10].copy_from_slice(&mag.to_le_bytes());
                        shells[shell as usize].push((cell, record));
                        details.push((shell as usize, shells[shell as usize].len() - 1, i));
                    }
                });
            }
            if !details.is_empty() {
                let detail = detail_block(&folder.read(contents, Part::Detail, at..at + 1)?, block)?;
                for (shell, star, i) in details {
                    for b in 0..2 {
                        shells[shell][star].1[12 + b] = detail[(8 + b) * block.stars as usize + i];
                    }
                }
            }
            Ok(shells)
        })
        .collect::<Result<_>>()?;
    let mut shells = vec![Vec::new(); NUM_SHELLS as usize];
    for more in found {
        shells.iter_mut().zip(more).for_each(|(all, more)| all.extend(more));
    }
    // A cell can go on in the next block, and then has two runs that belong together.
    let key = |(cell, r): &Record| (*cell, u16::from_le_bytes([r[8], r[9]]));
    shells.iter_mut().for_each(|s| s.sort_by_key(key));
    Ok(shells)
}

/// The stars from Hipparcos that the desktop app adds to those of these files.
fn hipparcos_stars(data_root: &Path, dir: &Path) -> Result<Vec<HipparcosStar>> {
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
    Ok(state.stars.stars.iter().map(hipparcos_star).collect())
}

fn hipparcos_star(s: &Star3D) -> HipparcosStar {
    HipparcosStar {
        hip: s.catalog_id,
        position: [s.x, s.y, s.z],
        plx_err_mas: s.plx_err_mas,
        g_mag: s.g_mag,
        bp_rp: s.bp_rp,
    }
}

/// Make the start files for the packed files in `dir`.
pub fn run(data_root: &Path, dir: &Path, out: &Path) -> Result<()> {
    let start = Instant::now();
    let hipparcos = hipparcos_stars(data_root, dir)?;
    println!("{} bright stars are only in the Hipparcos catalog", hipparcos.len());
    let (folder, _) = Folder::open(dir)?;
    let open = OpenDr4::open(
        &Dr4Source::Folder(dir.to_path_buf()),
        &data_root.join("gaia3d"),
        &Default::default(),
        Default::default(),
        None,
    )?;
    let Dr4Reader::Packed(packed) = &open.reader else {
        return Err(anyhow!("only packed files can be exported"));
    };
    let files = start_files(packed, &folder, &open, hipparcos)?;
    std::fs::create_dir_all(out).with_context(|| format!("cannot make {}", out.display()))?;
    for (name, data) in files {
        println!("{name}: {:.2} MB", data.len() as f64 / 1e6);
        std::fs::write(out.join(name), data)?;
    }
    println!("Wrote {} in {:.0} s", out.display(), start.elapsed().as_secs_f64());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::decode::{identify, load_cubes, load_shell, BrickHeader, CubesJob, IdentifyJob};
    use super::super::start_files::{read_cubes, read_details};
    use super::*;
    use crate::dr4_packed::{open_folder, write_test_files};
    use crate::dr4_store::abs_mag;
    use std::sync::atomic::AtomicU64;

    /// A star on the graphics card, as `web/stars.wgsl` reads it.
    #[derive(Debug, Clone, Copy)]
    struct GpuStar {
        position: Vec3,
        mag: u16,
        color: u8,
        quality: u8,
        err: u16,
        shell: u8,
    }

    fn unpack(headers: &[BrickHeader], data: &[u8]) -> Vec<Vec<GpuStar>> {
        let mut words = data.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let bricks = headers.iter().map(|h| {
            let star = |_| {
                let w: [u32; 4] = std::array::from_fn(|_| words.next().unwrap());
                let at = |i: usize| h.corner[i] + (w[i] & 0xff_ffff) as f64 * h.step;
                GpuStar {
                    position: Vec3::new(at(0), at(1), at(2)),
                    mag: w[3] as u16,
                    color: (w[0] >> 24) as u8,
                    quality: (w[1] >> 24) as u8,
                    err: (w[3] >> 16) as u16,
                    shell: (w[2] >> 24) as u8,
                }
            };
            (0..h.stars).map(star).collect()
        });
        let bricks: Vec<Vec<GpuStar>> = bricks.collect();
        assert!(words.next().is_none());
        bricks
    }

    fn assert_same(mine: &GpuStar, s: &Star3D, step: f64) {
        let away = mine.position.sub(s.pos()).norm();
        assert!(away <= 2.0 * step + s.dist_pc as f64 * 1e-6, "{away} {step} {s:?}");
        assert!((abs_mag(mine.mag) as f32 - s.abs_mag).abs() < 1e-3);
        if s.plx_err_mas >= 0.0 {
            assert!((mine.err as f32 / 10_000.0 - s.plx_err_mas).abs() < 1e-6);
        }
    }

    #[test]
    fn test_start_files_and_blocks_give_the_same_stars_as_the_desktop() {
        let dir = std::env::temp_dir().join(format!("web_export_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = dir.join("packed");
        let all = write_test_files(&files);
        let (packed, index) = open_folder(&files, &dir, &AtomicU64::new(0)).unwrap();
        let (folder, _) = Folder::open(&files).unwrap();
        let open = OpenDr4 { index, reader: Dr4Reader::Packed(packed) };
        let Dr4Reader::Packed(packed) = &open.reader else { unreachable!() };
        let hip = HipparcosStar { hip: 7, position: [1.5, 2.0, -3.0], plx_err_mas: 0.4, g_mag: 1.0, bp_rp: 0.1 };
        let made = start_files(packed, &folder, &open, vec![hip]).unwrap();
        let file = |name: &str| &made.iter().find(|(n, _)| n == name).unwrap().1;

        // The compact indexes say the same as the large ones.
        let (header, mut contents, index) = read_cubes(file("cubes.bin")).unwrap();
        assert!(contents.blocks.iter().all(|b| b.bytes[1] == 0));
        read_details(file("details.bin"), &mut contents).unwrap();
        assert_eq!(contents, *packed.contents);
        assert_eq!((&index.nodes, index.roots), (&open.index.nodes, open.index.roots));
        assert_eq!(index.version, open.index.version);
        assert_eq!(header.shell_bytes[1], file("stars1.bin").len() as u64);

        // Every star is in the right file with bright stars, or in none of them.
        let mut bright = 0;
        for shell in 0..NUM_SHELLS {
            let (header, headers, data) = load_shell(shell, file(&format!("stars{shell}.bin"))).unwrap();
            assert_eq!(header.hipparcos, if shell == 0 { vec![hip] } else { vec![] });
            let stars: Vec<GpuStar> = unpack(&headers, &data).concat();
            assert!(stars.iter().all(|s| s.shell == shell));
            bright += stars.len();
        }
        assert!(bright > 1_000 && bright < all.len());
        let others = all.iter().filter(|s| {
            let (distance, faintest) = (s.pos().norm(), SHELL_G[SHELL_G.len() - 1]);
            distance >= NEAREST_PC && s.abs_mag as f64 + 5.0 * distance.log10() - 5.0 >= faintest
        });
        assert!((others.count() + bright).abs_diff(all.len()) <= 1);

        // Cubes have the same stars as on the desktop, sorted, and with an upper limit for their number.
        let cubes = open.index.random_cubes(40);
        for (n, distances) in (0..cubes.len()).zip(Dr4Distances::CHOICES.into_iter().cycle()) {
            let cube = cubes[n];
            let range = contents.blocks_of(cube);
            let job = CubesJob {
                blocks: contents.blocks[range.clone()].to_vec(),
                cubes: vec![(cube.first, cube.level)],
                distances: distances as usize,
            };
            let render = folder.read(&contents, Part::Render, range.clone()).unwrap();
            let detail = folder.read(&contents, Part::Detail, range).unwrap();
            let (headers, data) = load_cubes(&job, &render, Some(&detail)).unwrap();
            let mut mine = unpack(&headers, &data).remove(0);
            let mut wanted = packed.load(cube, distances).unwrap();
            assert_eq!(mine.len(), wanted.len());
            assert!(mine.windows(2).all(|w| w[0].mag <= w[1].mag));
            for limit in [-5.0, 0.0, 3.3, 8.0, 20.0] {
                let brighter = mine.iter().filter(|s| abs_mag(s.mag) < limit).count();
                let count = headers[0].count_brighter_than(limit);
                assert!((brighter..=(brighter + 64).min(mine.len())).contains(&count));
            }
            let ((x0, x1), ..) = headers[0].aabb();
            assert!(wanted.iter().all(|s| (x0..=x1).contains(&(s.x as f64))));
            let step = headers[0].step;
            // Both sorted by magnitude and place, which is unique in made-up stars.
            mine.sort_by(|a, b| (a.mag, a.position.x).partial_cmp(&(b.mag, b.position.x)).unwrap());
            let mag = |s: &Star3D| ((s.abs_mag as f64 + 20.0) * 1000.0).round() as u16;
            wanted.sort_by(|a, b| (mag(a), a.x).partial_cmp(&(mag(b), b.x)).unwrap());
            mine.iter().zip(&wanted).for_each(|(m, s)| assert_same(m, s, step));

            // A star can be looked up by what is on the graphics card.
            for (m, s) in mine.iter().zip(&wanted).step_by(97) {
                let near = contents.blocks_near(m.mag, m.position, step);
                assert!(!near.is_empty());
                let read = |part| -> Vec<u8> {
                    near.iter().flat_map(|&b| folder.read(&contents, part, b..b + 1).unwrap()).collect()
                };
                let job = IdentifyJob {
                    blocks: near.iter().map(|&b| contents.blocks[b]).collect(),
                    position: [m.position.x, m.position.y, m.position.z],
                    tolerance: step,
                    mag: m.mag,
                    color: m.color,
                    quality: m.quality,
                };
                let found = identify(&job, &read(Part::Render), &read(Part::Detail)).unwrap().unwrap();
                assert_eq!((found.source_id, found.g_mag), (s.catalog_id, s.g_mag));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
