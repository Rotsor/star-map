//! Compares ways to cut the stars into chunks, by what typical views have to load. Uses a sample of the
//! packed files: with 1 star in 16, a chunk of 256 stars stands for one of 4,096.

use crate::model::{position, Cell, Grid, AG, RENDER_BYTES};
use anyhow::{Context, Result};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

pub const SAMPLE: u64 = 16;
const GRID: Grid = Grid { base_pc: 2560.0, min_pc: 80.0 };

#[derive(Debug, Clone, Copy)]
pub struct S {
    pub p: [f32; 3],
    pub mag: f32,
    /// Without the dimming by dust, where Gaia has an estimate.
    pub free: f32,
    pub kind: u8,
}

const REC: usize = 21;

fn parallel_for(n: usize, work: impl Fn(usize) -> Result<()> + Sync) -> Result<()> {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        let t: Vec<_> = (0..10)
            .map(|_| {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Relaxed);
                    if i >= n {
                        return Ok(());
                    }
                    work(i)?;
                })
            })
            .collect();
        t.into_iter().map(|t| t.join().unwrap()).fold(Ok(()), |a, r: Result<()>| a.and(r))
    })
}

struct Block {
    first_cell: u64,
    offset: u64,
    bytes: u32,
    stars: u32,
    brightest: u32,
}

fn blocks(dir: &Path) -> Result<Vec<Block>> {
    let index = std::fs::read(dir.join("index.bin"))?;
    let u64_at = |e: &[u8], i: usize| u64::from_le_bytes(e[i..i + 8].try_into().unwrap());
    let u32_at = |e: &[u8], i: usize| u32::from_le_bytes(e[i..i + 4].try_into().unwrap());
    Ok(index
        .chunks_exact(40)
        .map(|e| Block {
            first_cell: u64_at(e, 0),
            offset: u64_at(e, 8),
            bytes: u32_at(e, 24),
            stars: u32_at(e, 32),
            brightest: u32_at(e, 36),
        })
        .collect())
}

/// Writes the sample, without guessed distances.
pub fn sample(packed: &Path, out: &Path) -> Result<()> {
    use std::os::windows::fs::FileExt;
    let blocks = blocks(packed)?;
    let render = std::fs::File::open(packed.join("render.bin"))?;
    let file = Mutex::new(std::io::BufWriter::new(std::fs::File::create(out)?));
    const RUN: usize = 64;
    parallel_for(blocks.len().div_ceil(RUN), |i| {
        let run = &blocks[i * RUN..((i + 1) * RUN).min(blocks.len())];
        let bytes: usize = run.iter().map(|b| b.bytes as usize).sum();
        let mut data = vec![0; bytes];
        let mut at = 0;
        while at < bytes {
            at += render.seek_read(&mut data[at..], run[0].offset + at as u64)?;
        }
        let (mut rest, mut found) = (&data[..], Vec::new());
        for b in run {
            let (one, after) = rest.split_at(b.bytes as usize);
            rest = after;
            let r = zstd::bulk::decompress(one, 1 << 24)?;
            let runs = u32::from_le_bytes(r[..4].try_into()?) as usize;
            let cols = &r[4 + runs * 12..];
            let n = b.stars as usize;
            let mut k = 0;
            for h in r[4..4 + runs * 12].chunks_exact(12) {
                let cell = Cell(u64::from_le_bytes(h[..8].try_into()?));
                let mut mag = 0u16;
                for _ in 0..u32::from_le_bytes(h[8..].try_into()?) {
                    mag += u16::from_le_bytes([cols[8 * n + k], cols[9 * n + k]]);
                    let kind = cols[11 * n + k] >> 6;
                    let rec: [u8; RENDER_BYTES] = std::array::from_fn(|c| cols[c * n + k]);
                    k += 1;
                    let h = u64::from_le_bytes(rec[..8].try_into()?).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                    if kind < 3 && (h >> 40) % SAMPLE == 0 {
                        for v in position(cell, &rec, &GRID) {
                            found.extend((v as f32).to_le_bytes());
                        }
                        let mag = mag as f32 / 1000.0 - 20.0;
                        found.extend(mag.to_le_bytes());
                        let ag = AG.decode(rec[13]).unwrap_or(0.0);
                        found.extend((mag - ag).to_le_bytes());
                        found.push(kind);
                    }
                }
            }
        }
        file.lock().unwrap().write_all(&found)?;
        Ok(())
    })?;
    file.into_inner().unwrap().flush()?;
    Ok(())
}

type V = [f64; 3];
fn dot(a: V, b: V) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
fn cross(a: V, b: V) -> V { [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]] }
fn unit(a: V) -> V { let n = dot(a, a).sqrt(); a.map(|v| v / n) }

#[derive(Clone, Copy, Debug)]
pub struct Bx { pub lo: V, pub hi: V }

pub struct View { name: String, eye: V, planes: Vec<(V, f64)>, limit: f64, focus: Option<(V, f64)> }

impl View {
    /// Camera like `Camera3D`, 1440 x 900 with 28 points around it, vertical field of view of 50 degrees.
    fn new(name: &str, target: V, distance: f64, yaw: f64, pitch: f64, limit: f64) -> Self {
        let back = unit([-pitch.cos() * yaw.cos(), -pitch.cos() * yaw.sin(), pitch.sin()]);
        let eye: V = std::array::from_fn(|i| target[i] + back[i] * distance);
        let f = back.map(|v| -v);
        let r = unit(cross(f, [0.0, 0.0, 1.0]));
        let u = unit(cross(r, f));
        let focal = 450.0 / (25f64.to_radians()).tan();
        let (sx, sy) = ((720.0 + 28.0) / focal, (450.0 + 28.0) / focal);
        let mut planes = vec![(f, dot(f, eye) + 0.05)];
        for (axis, s) in [(r, sx), (r, -sx), (u, sy), (u, -sy)] {
            let n: V = std::array::from_fn(|i| f[i] * s.abs() - axis[i] * s.signum());
            planes.push((n, dot(n, eye)));
        }
        View { name: name.into(), eye, planes, limit, focus: None }
    }
    fn sees(&self, b: &Bx, brightest: f64) -> bool {
        let d2: f64 = (0..3).map(|i| (b.lo[i] - self.eye[i]).max(self.eye[i] - b.hi[i]).max(0.0).powi(2)).sum();
        if brightest + 5.0 * d2.sqrt().max(0.05).log10() - 5.0 >= self.limit { return false; }
        if let Some((c, r)) = self.focus {
            let d2: f64 = (0..3).map(|i| (b.lo[i] - c[i]).max(c[i] - b.hi[i]).max(0.0).powi(2)).sum();
            if d2.sqrt() > r { return false; }
        }
        self.planes.iter().all(|(n, o)| {
            (0..3).map(|i| n[i] * if n[i] >= 0.0 { b.hi[i] } else { b.lo[i] }).sum::<f64>() >= *o
        })
    }
}

fn views() -> Vec<View> {
    let sun = [0.0; 3];
    // M7: galactic l = 355.86, b = -4.50 at 276.2 pc.
    let (l, b) = (355.86f64.to_radians(), -4.50f64.to_radians());
    let m7 = [276.2 * b.cos() * l.cos(), 276.2 * b.cos() * l.sin(), 276.2 * b.sin()];
    let night = |ev: f64| 7.0 + ev * 0.752575;
    let mut out: Vec<View> = [2.0, 3.0, 6.0, 8.0]
        .into_iter()
        .map(|ev| View::new(&format!("Earth +{ev} EV"), sun, 0.02, -0.07, 0.08, night(ev)))
        .collect();
    out.push(View::new("Solar neighborhood", sun, 240.0, -0.78, 0.42, 12.3));
    out.push(View::new("M7 close-up, no focus", m7, 65.0, m7[1].atan2(m7[0]) - 0.85, 0.28, 12.3));
    out.push(View::new("From 2,000 pc", sun, 2000.0, -0.78, 0.42, 12.3));
    out.push(View::new("Overview from 3,000 pc", sun, 3000.0, 0.6, 1.2, 12.3));
    out.push(View::new("Neighborhood to 13.5", sun, 240.0, -0.78, 0.42, 14.8));
    // Places the split rules know nothing about: random eyes, directions and limits.
    let mut seed = 7u64;
    let mut random = || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) as f64 / (1u64 << 31) as f64 };
    for i in 0..24 {
        let far = 50.0 * 60f64.powf(random());
        let (a, z) = (random() * 6.283, random() * 2.0 - 1.0);
        let s = (1.0 - z * z).sqrt();
        let t = [far * s * a.cos(), far * s * a.sin(), far * z * 0.3];
        out.push(View::new(&format!("random {i}"), t, 0.02, random() * 6.283, random() * 2.0 - 1.0, 7.0 + random() * 6.0));
    }
    out
}

/// A chunk of a layout: its stars are `order[at..at + n]`.
pub struct Chunk { b: Bx, brightest: f32, brightest_free: f32, n: u32, group: i32, path: u64 }

fn bounds(s: &[S]) -> (Bx, f32, f32) {
    let (mut b, mut m0, mut m1) = (Bx { lo: [f64::MAX; 3], hi: [f64::MIN; 3] }, f32::MAX, f32::MIN);
    for x in s {
        for i in 0..3 { b.lo[i] = b.lo[i].min(x.p[i] as f64); b.hi[i] = b.hi[i].max(x.p[i] as f64); }
        m0 = m0.min(x.mag); m1 = m1.max(x.mag);
    }
    (b, m0, m1)
}

/// How far away a star of this absolute magnitude is still visible.
fn reach(limit: f64, mag: f32) -> f64 { 10f64.powf((limit - mag as f64 + 5.0) / 5.0) }

/// Expected share of views that load a chunk: half of them from the Sun, half from anywhere within 1 kpc,
/// with limits from the naked eye to long exposures, and a field of view of about 80 x 50 degrees.
fn chance(b: &Bx, brightest: f32) -> f64 {
    let side: V = std::array::from_fn(|i| b.hi[i] - b.lo[i]);
    let radius = 0.5 * dot(side, side).sqrt();
    let near = (0..3).map(|i| b.lo[i].max(-b.hi[i]).max(0.0).powi(2)).sum::<f64>().sqrt();
    let turned = |d: f64| (1.0 - (0.7 + (radius / d.max(1e-3)).atan()).min(3.1416).cos()) * 0.5;
    let area = side[0] * side[1] + side[1] * side[2] + side[2] * side[0];
    let mut sum = 0.0;
    for m in [7.0, 8.5, 10.0, 11.5, 13.0, 14.5] {
        let r = reach(m, brightest);
        if r > near { sum += turned(near + radius); }
        let v = side[0] * side[1] * side[2] + 2.0 * r * area + std::f64::consts::PI * r * r * (side[0] + side[1] + side[2]) + 4.189 * r * r * r;
        sum += (v / 4.19e9).min(1.0) * turned(0.75 * r + radius);
    }
    sum / 12.0
}

#[derive(Clone, Copy, Debug)]
pub enum Rule {
    /// The longest side of the stars' box, never brightness.
    Place,
    /// Brightness as well, wherever it saves the most.
    Both,
    /// Brightness, never place.
    Brightness,
}

fn key(s: &S, axis: usize) -> f32 { if axis == 3 { s.mag } else { s.p[axis] } }

fn cut(stars: &mut [S], size: usize, rule: Rule, group: i32, path: u64, depth: u32, out: &Mutex<Vec<Chunk>>) {
    let (b, m0, _) = bounds(stars);
    if stars.len() <= size {
        let brightest_free = stars.iter().fold(f32::MAX, |m, s| m.min(s.free));
        out.lock().unwrap().push(Chunk { b, brightest: m0, brightest_free, n: stars.len() as u32, group, path: path << (40 - depth) });
        return;
    }
    // Whole chunks on the left, so that nearly all chunks are full.
    let mid = (stars.len().div_ceil(size) / 2) * size;
    let split = |stars: &mut [S], axis: usize| {
        stars.select_nth_unstable_by(mid, |a, b| key(a, axis).total_cmp(&key(b, axis)));
    };
    let longest = (0..3).max_by(|&i, &j| (b.hi[i] - b.lo[i]).total_cmp(&(b.hi[j] - b.lo[j]))).unwrap();
    let axis = match rule {
        Rule::Place => longest,
        Rule::Brightness => 3,
        Rule::Both => {
            // Judged by a few thousand stars, which is enough to find the best way.
            let step = (stars.len() / 8192).max(1);
            let mut few: Vec<S> = stars.iter().step_by(step).copied().collect();
            let half = few.len() * mid / stars.len();
            let mut cost = |axis: usize| {
                few.select_nth_unstable_by(half, |a, b| key(a, axis).total_cmp(&key(b, axis)));
                let (l, r) = few.split_at(half);
                let (lb, lm, _) = bounds(l);
                let (rb, rm, _) = bounds(r);
                chance(&lb, lm) * l.len() as f64 + chance(&rb, rm) * r.len() as f64
            };
            let costs = [0, 1, 2, 3].map(&mut cost);
            let best = (0..4).min_by(|&a, &b| costs[a].total_cmp(&costs[b])).unwrap();
            if costs[best] > 0.0 { best } else { longest }
        }
    };
    split(stars, axis);
    let (l, r) = stars.split_at_mut(mid);
    if depth < 5 {
        std::thread::scope(|s| {
            s.spawn(|| cut(l, size, rule, group, path << 1, depth + 1, out));
            cut(r, size, rule, group, path << 1 | 1, depth + 1, out);
        });
    } else {
        cut(l, size, rule, group, path << 1, depth + 1, out);
        cut(r, size, rule, group, path << 1 | 1, depth + 1, out);
    }
}

/// Bands of absolute magnitude from -0.5 to 13, and one more at each end.
fn tier(m: f32, band: f64) -> i32 { (((m as f64 + 0.5) / band).floor() + 1.0).clamp(0.0, (13.5 / band).floor() + 1.0) as i32 }

/// Today's files: which bytes of `render.bin` the app reads, with and without skipping faint blocks.
fn today(dir: &Path, v: &View) -> Result<[(u64, u64, u64); 2]> {
    let blocks = blocks(dir)?;
    let o = std::fs::read(dir.join("octree.bin"))?;
    let o = &o[b"DR4PACKED1".len()..];
    let (roots, num) = (u64::from_le_bytes(o[32..40].try_into()?), u64::from_le_bytes(o[40..48].try_into()?) as usize);
    let node = |i: usize| -> &[u8] { &o[48 + i * 32..80 + i * 32] };
    anyhow::ensure!(num > 0);
    let boxed = |first: u64, level: u8| {
        let c = Cell(first);
        let l = GRID.size(c.tier());
        let lo = c.origin(&GRID);
        Bx { lo, hi: lo.map(|a| a + l * (1u64 << level) as f64) }
    };
    let mut needed = [vec![false; blocks.len()], vec![false; blocks.len()]];
    let mut stack: Vec<usize> = (0..roots as usize).collect();
    while let Some(i) = stack.pop() {
        let n = node(i);
        let u32_at = |i: usize| u32::from_le_bytes(n[i..i + 4].try_into().unwrap());
        let (first, level) = (u64::from_le_bytes(n[..8].try_into()?), n[8]);
        // "+ Spectrum" is the second kind.
        let (shown, all) = (u32_at(18), u32_at(22));
        let mag = |raw: u32| raw as f64 / 1000.0 - 20.0;
        let b = boxed(first, level);
        if shown == 0 || !v.sees(&b, mag(u16::from_le_bytes([n[28], n[29]]) as u32)) { continue; }
        if n[9] > 0 && !(shown <= 16_000 && all <= 128_000) {
            stack.extend(u32_at(10) as usize..u32_at(10) as usize + n[9] as usize);
            continue;
        }
        let last = first + ((1u64 << (3 * level)) - 1);
        let end = blocks.partition_point(|b| b.first_cell <= last);
        let start = blocks.partition_point(|b| b.first_cell < first).saturating_sub(1);
        for k in start..end {
            needed[0][k] = true;
            // A block in the middle of one cell. Others are tested with the whole cube.
            let alone = blocks.get(k + 1).is_some_and(|n| n.first_cell == blocks[k].first_cell);
            let near = if alone { boxed(blocks[k].first_cell, 0) } else { b };
            if v.sees(&near, mag(blocks[k].brightest)) { needed[1][k] = true; }
        }
    }
    Ok(needed.map(|n| {
        n.iter().zip(&blocks).filter(|(n, _)| **n).fold((0, 0, 0), |s, (_, b)| (s.0 + 1, s.1 + b.stars as u64, s.2 + b.bytes as u64))
    }))
}

fn read_sample(sample: &Path) -> Result<Vec<S>> {
    let data = std::fs::read(sample).context("run `layout-sample` first")?;
    let star = |r: &[u8]| {
        let f = |i: usize| f32::from_le_bytes(r[i..i + 4].try_into().unwrap());
        S { p: [f(0), f(4), f(8)], mag: f(12), free: f(16), kind: r[20] }
    };
    Ok(data.chunks_exact(REC).map(star).collect())
}

/// How to find the stars that are bright enough once dust is taken away. Each layout is asked for the usual
/// view and for the one without dust. Its index has the brightest star of each chunk for both.
pub fn compare_dust(sample: &Path, size: usize) -> Result<()> {
    let stars = read_sample(sample)?;
    let known = stars.iter().filter(|s| s.free != s.mag).count();
    println!("{} stars in the sample, {:.1}% with an estimate of dust", stars.len(), known as f64 * 100.0 / stars.len() as f64);
    for m in [0.5, 1.0, 2.0, 3.0, 5.0] {
        let n = stars.iter().filter(|s| s.mag - s.free > m).count();
        println!("  {:.2}% dimmed by more than {m} mag", n as f64 * 100.0 / stars.len() as f64);
    }
    type Group = fn(&S) -> i32;
    let layouts: [(&str, Group); 8] = [
        ("A seen", |s| tier(s.mag, 1.0)),
        ("B free", |s| tier(s.free, 1.0)),
        ("mean", |s| tier((s.mag + s.free) / 2.0, 1.0)),
        ("1/3 free", |s| tier(s.mag + (s.free - s.mag) / 3.0, 1.0)),
        (">1 free", |s| if s.mag - s.free > 1.0 { 100 + tier(s.free, 1.0) } else { tier(s.mag, 1.0) }),
        (">2 free", |s| if s.mag - s.free > 2.0 { 100 + tier(s.free, 1.0) } else { tier(s.mag, 1.0) }),
        (">0.5 free", |s| if s.mag - s.free > 0.5 { 100 + tier(s.free, 1.0) } else { tier(s.mag, 1.0) }),
        (">.7 free, >2", |s| {
            let ag = s.mag - s.free;
            if ag > 0.7 { 100 + 100 * (ag > 2.0) as i32 + tier(s.free, 1.0) } else { tier(s.mag, 1.0) }
        }),
    ];
    let views = views();
    let mut columns = Vec::new();
    for (name, group) in layouts {
        let mut s = stars.clone();
        let group = |x: &S| x.kind as i32 * 1000 + group(x);
        s.sort_unstable_by_key(group);
        let out = Mutex::new(Vec::new());
        std::thread::scope(|t| {
            for p in s.chunk_by_mut(|a, b| group(a) == group(b)) {
                let (g, out) = (group(&p[0]), &out);
                t.spawn(move || cut(p, size / SAMPLE as usize, Rule::Place, g, 0, 0, out));
            }
        });
        let mut chunks = out.into_inner().unwrap();
        chunks.sort_unstable_by_key(|c| (c.group, c.path));
        for free in [false, true] {
            let got: Vec<(u64, u64)> = views.iter().map(|v| {
                let (mut runs, mut stars, mut last) = (0, 0, usize::MAX - 1);
                let seen = |c: &Chunk| v.sees(&c.b, if free { c.brightest_free } else { c.brightest } as f64);
                for (i, c) in chunks.iter().enumerate().filter(|(_, c)| seen(c)) {
                    runs += (i != last + 1) as u64;
                    last = i;
                    stars += c.n as u64 * SAMPLE;
                }
                (runs, stars * 10)
            }).collect();
            columns.push((format!("{name}{}", if free { " *" } else { "" }), got));
        }
    }
    println!("MB (requests). * without dust");
    print!("{:24} {:>9} {:>9}", "", "visible", "visible *");
    columns.iter().for_each(|(n, _)| print!(" {n:>20}"));
    println!();
    let count = |v: &View, free: bool| stars.iter().filter(|s| {
        let p = s.p.map(|v| v as f64);
        v.sees(&Bx { lo: p, hi: p }, if free { s.free } else { s.mag } as f64)
    }).count() as u64 * SAMPLE;
    for (i, v) in views.iter().enumerate().take(9) {
        print!("{:24} {:>9} {:>9}", v.name, count(v, false), count(v, true));
        columns.iter().for_each(|(_, c)| print!(" {:>11.1} ({:>6})", c[i].1 as f64 / 1e6, c[i].0));
        println!();
    }
    print!("{:44}", "random, sum");
    columns.iter().for_each(|(_, c)| {
        let sum = c[9..].iter().fold((0, 0), |s, x| (s.0 + x.0, s.1 + x.1));
        print!(" {:>11.1} ({:>6})", sum.1 as f64 / 1e6, sum.0)
    });
    println!();
    Ok(())
}

pub fn compare(packed: &Path, sample: &Path, sizes: &[usize]) -> Result<()> {
    let start = std::time::Instant::now();
    let stars = read_sample(sample)?;
    println!("{} stars in the sample: {:.0} s", stars.len(), start.elapsed().as_secs_f64());
    let views = views();
    let visible: Vec<u64> = views
        .iter()
        .map(|v| {
            let parts: Vec<u64> = std::thread::scope(|s| {
                let t: Vec<_> = stars.chunks(stars.len().div_ceil(12)).map(|c| s.spawn(|| c.iter().filter(|s| {
                    let p = s.p.map(|v| v as f64);
                    v.sees(&Bx { lo: p, hi: p }, s.mag as f64)
                }).count() as u64)).collect();
                t.into_iter().map(|t| t.join().unwrap()).collect()
            });
            parts.iter().sum::<u64>() * SAMPLE
        })
        .collect();
    let mut columns: Vec<(String, Vec<(u64, u64, u64)>)> = Vec::new();
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for v in &views { let [x, y] = today(packed, v)?; a.push(x); b.push(y); }
    columns.push(("today".into(), a));
    columns.push(("today, skipping".into(), b));
    println!("today: {:.0} s", start.elapsed().as_secs_f64());
    for &size in sizes {
        let all = [("brightness", 0.0, Rule::Brightness), ("place", 0.0, Rule::Place), ("bands of 3 mag", 3.0, Rule::Place), ("1.5 mag", 1.5, Rule::Place), ("1 mag", 1.0, Rule::Place), ("0.75 mag", 0.75, Rule::Place), ("0.5 mag", 0.5, Rule::Place), ("any cut", 0.0, Rule::Both)];
        for (name, band, rule) in all {
            let mut s = stars.clone();
            let out = Mutex::new(Vec::new());
            let group = |x: &S| (x.kind as i32) * 100 + if band > 0.0 { tier(x.mag, band) } else { 0 };
            s.sort_unstable_by_key(group);
            let mut parts: Vec<&mut [S]> = s.chunk_by_mut(|a, b| group(a) == group(b)).collect();
            std::thread::scope(|t| {
                for p in &mut parts { let g = group(&p[0]); let out = &out; t.spawn(move || cut(p, size / SAMPLE as usize, rule, g, 0, 0, out)); }
            });
            let mut chunks = out.into_inner().unwrap();
            chunks.sort_unstable_by_key(|c| (c.group, c.path));
            let got = views.iter().map(|v| {
                let (mut runs, mut stars, mut last) = (0, 0, usize::MAX - 1);
                for (i, c) in chunks.iter().enumerate().filter(|(_, c)| v.sees(&c.b, c.brightest as f64)) {
                    runs += (i != last + 1) as u64;
                    last = i;
                    stars += c.n as u64 * SAMPLE;
                }
                (runs, stars, stars * 108 / 10)
            }).collect();
            println!("{name} {size}: {} chunks, {:.0} s", chunks.len(), start.elapsed().as_secs_f64());
            columns.push((format!("{name} {size}"), got));
        }
    }
    print!("{:24} {:>9}", "MB (requests)", "visible");
    columns.iter().for_each(|(n, _)| print!(" {n:>22}"));
    println!();
    for (i, v) in views.iter().enumerate() {
        print!("{:24} {:>9}", v.name, visible[i]);
        columns.iter().for_each(|(_, c)| print!(" {:>13.1} ({:>6})", c[i].2 as f64 / 1e6, c[i].0));
        println!();
    }
    let random = 9..views.len();
    print!("{:24} {:>9}", "random, sum", visible[random.clone()].iter().sum::<u64>());
    columns.iter().for_each(|(_, c)| {
        let c = &c[random.clone()];
        print!(" {:>13.1} ({:>6})", c.iter().map(|x| x.2).sum::<u64>() as f64 / 1e6, c.iter().map(|x| x.0).sum::<u64>())
    });
    println!();
    Ok(())
}
