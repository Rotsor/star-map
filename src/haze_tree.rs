//! Pages of the haze files: the light of all stars as trees of soft blobs. See `docs/dr4/haze.md`.
//!
//! `prototypes/dr4-store` writes them and includes this file. The web version reads them.
//!
//! The two halves of a blob are always stored together, relative to the whole: how the light is divided,
//! where one of them is, and how the size is divided. The rest follows, because together they have the light,
//! the center and the size of the whole. That takes about 10 bytes for both.
//!
//! That is too coarse from whole chunks up, where one half can be a thousand times as bright as the other and
//! far away from it. Those few blobs are stored one by one.
//!
//! A page has many *units*: the next few levels below one blob, as pairs, level by level. What is below the
//! last level of a unit is a unit of the next layer, in another page. So pages for the upper levels can be
//! loaded without those further down.

use anyhow::{ensure, Context, Result};

// The tests of the desktop app include this file, but nothing that reads the header.
#[cfg_attr(test, allow(dead_code))]
pub const FORMAT: &str = "dr4-haze-5";
/// Pairs of blobs in a page, and bytes of a blob for the graphics card.
pub const PAGE_PAIRS: usize = 1 << PAIR_BITS;
const PAIR_BITS: u32 = 9;
pub const NODE: usize = 32;
pub const PAGE_BYTES: usize = 2 * PAGE_PAIRS * NODE;
/// Most pages that fit in [`Node::children`].
pub const MAX_PAGES: usize = 1 << (29 - PAIR_BITS);

/// Bits of the last word of a node for the graphics card. Below them is the pair of its halves, counted
/// through all pages.
pub const HAS_CHILDREN: u32 = 1 << 31;
/// A blob of one or more whole chunks, with the brightest star and the reach of all of them.
pub const ABOVE_CHUNKS: u32 = 1 << 30;
/// A blob of one whole chunk, with its number.
pub const IS_CHUNK: u32 = 1 << 29;

/// Light with a center and a standard deviation along each axis.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Blob {
    /// From a distance of 1 pc.
    pub light: f32,
    /// Red and blue, relative to the luminance.
    pub color: [f32; 2],
    pub center: [f32; 3],
    pub size: [f32; 3],
}

/// What else is known of blobs from whole chunks up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// The distance that its chunks reach from its center, and the brightest star in thousandths of a
    /// magnitude above -20.
    Above { reach: f32, brightest: u16 },
    Chunk(u32),
    Below,
}

pub const PAIR: usize = 9;
const COLOR_STEPS: f32 = 40.0;
/// Offsets are stored as the arcsine of their share of the size, because its cosine is what remains for the
/// sizes of the halves.
const ANGLE_STEP: f32 = std::f32::consts::FRAC_PI_2 / 127.0;
/// For the angle whose sine and cosine divide that rest between both halves.
const HALF_ANGLE_STEP: f32 = std::f32::consts::FRAC_PI_2 / 255.0;

/// Store two halves relative to the whole. Returns them as they will be read.
pub fn split(whole: &Blob, first: &Blob, second: &Blob) -> ([u8; PAIR], [Blob; 2]) {
    let share = first.light / (first.light + second.light);
    let mut code = [0; PAIR];
    code[0] = (share * 256.0).round().clamp(1.0, 255.0) as u8;
    let k = code[0] as f32 / 256.0;
    let (to_first, to_second) = ((k / (1.0 - k)).sqrt(), ((1.0 - k) / k).sqrt());
    for i in 0..3 {
        // Where most of the light is decides, if they do not fit exactly.
        let apart = if k <= 0.5 {
            (first.center[i] - whole.center[i]) * to_first
        } else {
            (whole.center[i] - second.center[i]) * to_second
        };
        // Not from the size of the whole, because rounding could leave nothing for the sizes of the halves.
        let (a, b) = (share.sqrt() * first.size[i], (1.0 - share).sqrt() * second.size[i]);
        code[1 + i] = (apart.atan2(a.hypot(b)) / ANGLE_STEP).round() as i8 as u8;
        code[4 + i] = (a.atan2(b) / HALF_ANGLE_STEP).round() as u8;
    }
    for i in 0..2 {
        let e = (first.color[i] - whole.color[i]) * to_first;
        code[7 + i] = (e * COLOR_STEPS).round().clamp(-127.0, 127.0) as i8 as u8;
    }
    (code, halves(whole, &code))
}

/// The opposite of [`split`].
pub fn halves(whole: &Blob, code: &[u8; PAIR]) -> [Blob; 2] {
    let k = [code[0] as f32 / 256.0, 1.0 - code[0] as f32 / 256.0];
    let away = [(k[1] / k[0]).sqrt(), -(k[0] / k[1]).sqrt()];
    let signed = |i: usize| code[i] as i8 as f32;
    std::array::from_fn(|n| {
        let angle = |i: usize| signed(1 + i) * ANGLE_STEP;
        Blob {
            light: whole.light * k[n],
            color: std::array::from_fn(|i| (whole.color[i] + signed(7 + i) / COLOR_STEPS * away[n]).max(0.0)),
            center: std::array::from_fn(|i| whole.center[i] + angle(i).sin() * whole.size[i] * away[n]),
            size: std::array::from_fn(|i| {
                let (first, second) = (code[4 + i] as f32 * HALF_ANGLE_STEP).sin_cos();
                let part = [first, second][n].max(0.0);
                whole.size[i] * angle(i).cos().max(0.0) * part / k[n].sqrt()
            }),
        }
    })
}

/// The next levels below one blob.
#[derive(Debug, Clone, Default)]
pub struct Unit {
    pub whole: Blob,
    pub pairs: Vec<Pair>,
}

#[derive(Debug, Clone, Copy)]
pub struct Pair {
    /// Only for halves below chunks.
    pub code: [u8; PAIR],
    pub nodes: [Half; 2],
}

#[derive(Debug, Clone, Copy)]
pub struct Half {
    pub kind: Kind,
    /// Only from whole chunks up.
    pub blob: Blob,
    /// Whether there is a pair below it.
    pub has_children: bool,
}

/// Bytes of a blob that is stored by itself: the top of each unit, or all from whole chunks up, which have
/// more.
const BLOB: usize = 21;
const EXTRA: usize = 4;
const HEADER: usize = 4 + 4 + 1 + 24;

fn log_code(v: f32, steps: f32) -> u16 {
    if v > 0.0 { ((v.log2() + 16.0) * steps).round().clamp(1.0, 65535.0) as u16 } else { 0 }
}

fn from_log(code: u16, steps: f32) -> f32 {
    if code == 0 { 0.0 } else { (code as f32 / steps - 16.0).exp2() }
}
const LIGHT_STEPS: f32 = 256.0;
const SIZE_STEPS: f32 = 64.0;
const BLOB_COLOR_STEPS: f32 = 64.0;

fn is_followed(half: &Half, level: usize, levels: usize) -> Option<bool> {
    // `Some(true)`: its pair is in the same unit. `Some(false)`: it is a unit of another layer.
    half.has_children.then(|| level < levels && !matches!(half.kind, Kind::Chunk(_)))
}

/// Bytes before compression. `pointers` has the pair of the first halves of each unit of the next layers
/// below this page, in order.
pub fn write_page(units: &[&Unit], levels: usize, pointers: &[u32]) -> Vec<u8> {
    let pairs = || units.iter().flat_map(|u| &u.pairs);
    let has_extra = pairs().any(|p| p.nodes.iter().any(|n| n.kind != Kind::Below));
    let blobs: Vec<Blob> = if has_extra {
        pairs().flat_map(|p| p.nodes.map(|n| n.blob)).collect()
    } else {
        units.iter().map(|u| u.whole).collect()
    };
    let centers = || blobs.iter().map(|b| b.center);
    let lo: [f32; 3] = std::array::from_fn(|i| centers().map(|c| c[i]).fold(f32::MAX, f32::min));
    let hi: [f32; 3] = std::array::from_fn(|i| centers().map(|c| c[i]).fold(f32::MIN, f32::max));
    // No more exactly than the smallest blob needs, because the rest would not compress.
    let smallest = blobs.iter().flat_map(|b| b.size).filter(|&s| s > 0.0).fold(f32::MAX, f32::min);
    let step: [f32; 3] = std::array::from_fn(|i| {
        let least = ((hi[i] - lo[i]) / 16_000_000.0).max(1e-6);
        if smallest < f32::MAX { least.max(smallest / 64.0) } else { least }
    });
    let mut out = Vec::new();
    out.extend((units.len() as u32).to_le_bytes());
    out.extend((pairs().count() as u32).to_le_bytes());
    out.push(levels as u8 | (has_extra as u8) << 7);
    lo.iter().chain(&step).for_each(|v| out.extend(v.to_le_bytes()));

    let blobs: Vec<[u8; BLOB]> = blobs
        .iter()
        .map(|b| {
            let mut e = Vec::with_capacity(BLOB);
            for i in 0..3 {
                let at = ((b.center[i] as f64 - lo[i] as f64) / step[i] as f64).round() as u32;
                e.extend(&at.min(0xff_ffff).to_le_bytes()[..3]);
            }
            e.extend(log_code(b.light, LIGHT_STEPS).to_le_bytes());
            b.size.iter().for_each(|&s| e.extend(log_code(s, SIZE_STEPS).to_le_bytes()));
            b.color.iter().for_each(|&c| e.extend(((c * BLOB_COLOR_STEPS).round().min(65535.0) as u16).to_le_bytes()));
            e.try_into().unwrap()
        })
        .collect();
    columns(&blobs, &mut out);
    if !has_extra {
        columns(&pairs().map(|p| p.code).collect::<Vec<_>>(), &mut out);
    }
    out.extend(pairs().map(|p| {
        let bits = |n: &Half| n.has_children as u8 | (matches!(n.kind, Kind::Chunk(_)) as u8) << 1;
        bits(&p.nodes[0]) | bits(&p.nodes[1]) << 2
    }));
    if has_extra {
        let extra: Vec<[u8; EXTRA]> = pairs()
            .flat_map(|p| p.nodes)
            .map(|n| match n.kind {
                Kind::Chunk(number) => number.to_le_bytes(),
                Kind::Above { reach, brightest } => {
                    // Rounded up to five digits.
                    let reach = (half::f16::from_f32(reach).to_bits() | 31) + 1;
                    let [a, b] = reach.to_le_bytes();
                    let [c, d] = brightest.to_le_bytes();
                    [a, b, c, d]
                }
                Kind::Below => [0; EXTRA],
            })
            .collect();
        columns(&extra, &mut out);
    }
    let mut last = 0u32;
    let steps: Vec<[u8; 4]> = pointers
        .iter()
        .map(|&p| {
            let step = p.wrapping_sub(last);
            last = p;
            step.to_le_bytes()
        })
        .collect();
    columns(&steps, &mut out);
    out
}

fn columns<const N: usize>(records: &[[u8; N]], out: &mut Vec<u8>) {
    (0..N).for_each(|b| out.extend(records.iter().map(|r| r[b])));
}

fn records<'a, const N: usize>(data: &mut &'a [u8], n: usize) -> Result<impl Fn(usize) -> [u8; N] + 'a> {
    let (this, rest) = data.split_at_checked(n * N).context("a page of the haze is cut off")?;
    *data = rest;
    Ok(move |i: usize| std::array::from_fn(|b| this[b * n + i]))
}

/// The most that [`read_page`] accepts.
pub const MAX_PAGE_DATA: usize = HEADER + PAGE_PAIRS * (2 * BLOB + PAIR + 1 + 2 * EXTRA + 8);

/// Unpack a page for the graphics card. The pairs of the layers below it count from `next`, or for halves
/// of a chunk from `below_chunks`. `out` has [`PAGE_BYTES`].
pub fn read_page(mut data: &[u8], page: u32, next: u32, below_chunks: u32, out: &mut [u8]) -> Result<()> {
    ensure!(out.len() == PAGE_BYTES, "wrong size for a page of the haze");
    let head = records::<HEADER>(&mut data, 1)?(0);
    let word = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap());
    let (num_units, num_pairs) = (word(0) as usize, word(4) as usize);
    let (levels, has_extra) = ((head[8] & 127) as usize, head[8] >> 7 == 1);
    ensure!(num_units <= num_pairs && num_pairs <= PAGE_PAIRS, "a page of the haze is damaged");
    let place = |i: usize| f32::from_bits(word(9 + 4 * i));
    let blobs = records::<BLOB>(&mut data, if has_extra { 2 * num_pairs } else { num_units })?;
    let codes = records::<PAIR>(&mut data, if has_extra { 0 } else { num_pairs })?;
    let flags = records::<1>(&mut data, num_pairs)?;
    let extra = records::<EXTRA>(&mut data, if has_extra { 2 * num_pairs } else { 0 })?;
    let num_pointers = data.len() / 4;
    let pointers = records::<4>(&mut data, num_pointers)?;
    let mut far = 0..num_pointers;
    let mut target = 0u32;

    let blob = |i: usize| {
        let b = blobs(i);
        let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        Blob {
            light: from_log(u16_at(9), LIGHT_STEPS),
            color: [17, 19].map(|i| u16_at(i) as f32 / BLOB_COLOR_STEPS),
            center: std::array::from_fn(|i| {
                let at = u32::from_le_bytes([b[3 * i], b[3 * i + 1], b[3 * i + 2], 0]);
                (place(i) as f64 + at as f64 * place(3 + i) as f64) as f32
            }),
            size: std::array::from_fn(|i| from_log(u16_at(11 + 2 * i), SIZE_STEPS)),
        }
    };

    let mut pair = 0;
    // Blobs whose halves come next, and how far below the top of the unit those are.
    let mut waiting = std::collections::VecDeque::new();
    for unit in 0..num_units {
        // Not needed if its halves are stored by themselves.
        let whole = if has_extra { Blob::default() } else { blob(unit) };
        waiting.push_back((whole, 1));
        // Pairs of this unit that are known so far.
        let mut end = pair + 1;
        while let Some((whole, level)) = waiting.pop_front() {
            ensure!(pair < num_pairs, "a page of the haze is damaged");
            let both = if has_extra { [blob(2 * pair), blob(2 * pair + 1)] } else { halves(&whole, &codes(pair)) };
            for (n, blob) in both.into_iter().enumerate() {
                let bits = flags(pair)[0] >> (2 * n);
                let (has_children, is_chunk) = (bits & 1 == 1, bits & 2 == 2);
                let mut last = match (has_extra, is_chunk) {
                    (_, true) => IS_CHUNK,
                    (true, false) => ABOVE_CHUNKS,
                    (false, false) => 0,
                };
                if has_children {
                    last |= HAS_CHILDREN;
                    if level < levels && !is_chunk {
                        last |= page << PAIR_BITS | end as u32;
                        end += 1;
                        waiting.push_back((blob, level + 1));
                    } else {
                        let i = far.next().context("a page of the haze is damaged")?;
                        target = target.wrapping_add(u32::from_le_bytes(pointers(i)));
                        let first = if is_chunk { below_chunks } else { next };
                        last |= (target + (first << PAIR_BITS)) & (IS_CHUNK - 1);
                    }
                }
                let extra = if has_extra { u32::from_le_bytes(extra(2 * pair + n)) } else { 0 };
                let at = (2 * pair + n) * NODE;
                node(&blob, extra, last, &mut out[at..at + NODE]);
            }
            pair += 1;
        }
    }
    ensure!(pair == num_pairs && far.is_empty(), "a page of the haze is damaged");
    out[2 * pair * NODE..].fill(0);
    Ok(())
}

/// `Node` in `src/web/haze.wgsl`.
fn node(blob: &Blob, extra: u32, last: u32, out: &mut [u8]) {
    let half = |v: f32| half::f16::from_f32(v).to_bits() as u32;
    let color = blob.color.map(|c| (c * 80.0).round().clamp(0.0, 255.0) as u32);
    let words = [
        blob.center[0].to_bits(),
        blob.center[1].to_bits(),
        blob.center[2].to_bits(),
        blob.light.to_bits(),
        half(blob.size[0]) | half(blob.size[1]) << 16,
        half(blob.size[2]) | extra << 16,
        color[0] | color[1] << 8 | extra >> 16 << 16,
        last,
    ];
    out.chunks_exact_mut(4).zip(words).for_each(|(o, w)| o.copy_from_slice(&w.to_le_bytes()));
}

/// Units that each half of a unit continues in, in the order of `pointers` in [`write_page`].
pub fn far_halves(unit: &Unit, levels: usize) -> impl Iterator<Item = &Half> {
    let mut depth = std::collections::VecDeque::from([1]);
    unit.pairs.iter().flat_map(move |p| {
        let level = depth.pop_front().unwrap_or(levels);
        let mut far = [None; 2];
        for (n, half) in p.nodes.iter().enumerate() {
            match is_followed(half, level, levels) {
                Some(true) => depth.push_back(level + 1),
                Some(false) => far[n] = Some(half),
                None => {}
            }
        }
        far.into_iter().flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(i: u32) -> Blob {
        let f = |k: u32| (i.wrapping_mul(2654435761).rotate_left(k * 5) >> 20) as f32 / 4096.0;
        Blob {
            light: 0.5 + f(0),
            color: [0.8 + f(1), 0.4 + f(2)],
            center: std::array::from_fn(|k| 100.0 * f(3 + k as u32) - 40.0),
            size: std::array::from_fn(|k| 10.0 * f(1 + k as u32)),
        }
    }

    fn join(a: &Blob, b: &Blob) -> Blob {
        let light = a.light + b.light;
        let (ka, kb) = (a.light / light, b.light / light);
        let center: [f32; 3] = std::array::from_fn(|i| ka * a.center[i] + kb * b.center[i]);
        let part = |k: f32, v: &Blob, i: usize| k * (v.size[i].powi(2) + (v.center[i] - center[i]).powi(2));
        Blob {
            light,
            color: std::array::from_fn(|i| ka * a.color[i] + kb * b.color[i]),
            size: std::array::from_fn(|i| (part(ka, a, i) + part(kb, b, i)).sqrt()),
            center,
        }
    }

    #[test]
    fn test_halves_are_as_before_and_add_up_to_the_whole() {
        for i in 0..200 {
            let (a, b) = (blob(2 * i), blob(2 * i + 1));
            let whole = join(&a, &b);
            let (_, [x, y]) = split(&whole, &a, &b);
            assert!((x.light + y.light - whole.light).abs() < 1e-5 * whole.light);
            let again = join(&x, &y);
            let longest = whole.size.iter().copied().fold(0.0, f32::max);
            for k in 0..3 {
                assert!((again.center[k] - whole.center[k]).abs() < 1e-3 * longest);
                assert!((again.size[k] - whole.size[k]).abs() < 1e-2 * longest);
                for (old, new) in [(a, x), (b, y)] {
                    assert!((old.center[k] - new.center[k]).abs() < 0.03 * longest, "{old:?} {new:?}");
                    assert!((old.size[k] - new.size[k]).abs() < 0.07 * longest, "{old:?} {new:?}");
                }
            }
        }
    }

    #[test]
    fn test_pages_have_what_was_written() {
        let below = |has_children| Half { kind: Kind::Below, blob: Blob::default(), has_children };
        let kind = Kind::Above { reach: 5.0, brightest: 21000 };
        let above = Half { kind, blob: blob(8), has_children: true };
        let chunk = Half { kind: Kind::Chunk(70000), blob: blob(9), has_children: true };
        let unit = |i: u32, nodes: &[[Half; 2]]| {
            let (a, b) = (blob(i), blob(i + 1));
            let whole = join(&a, &b);
            let pair = |&nodes: &[Half; 2]| Pair { code: split(&whole, &a, &b).0, nodes };
            Unit { whole, pairs: nodes.iter().map(pair).collect() }
        };
        // Two levels: the second pair is below the first one, and what is below it is in other layers.
        let units = [unit(1, &[[above, chunk], [above, chunk]]), unit(5, &[[chunk, chunk]])];
        let far: usize = units.iter().map(|u| far_halves(u, 2).count()).sum();
        assert_eq!(far, 5);
        let data = write_page(&[&units[0], &units[1]], 2, &[0, 100, 7, 107, 114]);
        assert!(data.len() <= MAX_PAGE_DATA);
        let mut out = vec![1; PAGE_BYTES];
        read_page(&data, 3, 4, 9, &mut out).unwrap();
        let word = |node: usize, i: usize| {
            u32::from_le_bytes(out[node * NODE + 4 * i..][..4].try_into().unwrap())
        };
        let last = |node| word(node, 7);
        assert_eq!(last(0), HAS_CHILDREN | ABOVE_CHUNKS | 3 << 9 | 1);
        assert_eq!(last(1), HAS_CHILDREN | IS_CHUNK | 9 << 9);
        assert_eq!(last(2), HAS_CHILDREN | ABOVE_CHUNKS | 4 << 9 | 100);
        assert_eq!(last(3), HAS_CHILDREN | IS_CHUNK | 9 << 9 | 7);
        assert_eq!(last(5), HAS_CHILDREN | IS_CHUNK | 9 << 9 | 114);
        assert_eq!((word(1, 5) >> 16, word(1, 6) >> 16), (70000 & 0xffff, 70000 >> 16));
        assert_eq!(last(6), 0);
        for (node, blob) in [(0, blob(8)), (1, blob(9)), (4, blob(9))] {
            for i in 0..3 {
                assert!((f32::from_bits(word(node, i)) - blob.center[i]).abs() < 0.1);
            }
            assert!((f32::from_bits(word(node, 3)) / blob.light - 1.0).abs() < 2e-3);
        }
        // Damaged data is an error.
        assert!(read_page(&data[..data.len() - 5], 3, 4, 9, &mut out).is_err());

        let units = [unit(9, &[[below(true), below(false)], [below(true), below(false)]])];
        let data = write_page(&[&units[0]], 2, &[33]);
        read_page(&data, 0, 2, 0, &mut out).unwrap();
        assert_eq!(u32::from_le_bytes(out[2 * NODE + 28..][..4].try_into().unwrap()), HAS_CHILDREN | 2 << 9 | 33);
    }
}
