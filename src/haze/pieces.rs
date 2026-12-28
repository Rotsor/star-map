//! Which pieces of the haze are in video memory, and where.
//!
//! A piece is the next three levels below one blob, up to seven pairs of halves. A page of the files has about 70 of
//! them, but a view needs only some of those. So each piece has a place of its own, and the only blob that leads to
//! it points there. Pages with blobs of whole chunks are few, so they stay as they are, in front of all places.
//!
//! The graphics card tells which places a frame used, and which pieces it missed. This says what to load and what to
//! replace, and [`Pieces::begin_frame`] what the graphics card has to change. Nothing here needs one, for the tests.

use crate::haze_tree::{DIRECT, PAGE_PAIRS, PIECE_BYTES, PIECE_PAIRS};
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

/// For numbers of pieces and blobs. The usual one of maps is made for untrusted keys, and took more time than the rest.
#[derive(Default)]
struct Mix(u64);

impl Hasher for Mix {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&b| self.write_u32(b as u32));
    }

    fn write_u32(&mut self, n: u32) {
        let mixed = (self.0 ^ n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        // Maps use the highest and the lowest bits.
        self.0 = mixed ^ (mixed >> 32);
    }
}

type Map<V> = HashMap<u32, V, BuildHasherDefault<Mix>>;

/// No blob or place.
pub const NONE: u32 = u32::MAX;

/// A piece that a frame missed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Missed {
    /// Its first pair, counted through all pages. For a page above chunks, the first pair of that.
    pub key: u32,
    /// The blob that leads to it, or [`NONE`] for a page above chunks.
    pub parent: u32,
    pub matters: f32,
}

/// A piece that is being loaded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Request {
    pub key: u32,
    parent: u32,
    /// Of the place that `parent` is in. If that has another piece by now, nothing leads here any more.
    parent_born: u64,
}

/// What the graphics card has to change before a frame, in this order.
#[derive(Debug, Default)]
pub struct Changes {
    /// Blobs, and where they lead from now on.
    pub links: Vec<[u32; 2]>,
    /// The first pair of each new piece in video memory.
    pub places: Vec<u32>,
    /// Their blobs, [`PIECE_BYTES`] for each. Links with [`DIRECT`] count from the first pair of the piece.
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
struct Place {
    /// [`NONE`] if it is free.
    key: u32,
    parent: u32,
    /// The first frame that had it.
    born: u64,
    /// How many of its blobs lead to other places. Those have to go first.
    children: u8,
}

const FREE: Place = Place { key: NONE, parent: NONE, born: 0, children: 0 };

#[derive(Debug, Clone, Copy, PartialEq)]
enum Handled {
    Loading,
    /// Frames before this one may still miss it.
    Until(u64),
}

pub struct Pieces {
    /// Pages above chunks. All pairs from there on are in places.
    above: usize,
    is_loaded: Vec<bool>,
    places: Vec<Place>,
    /// Places that were used once and are free again, and the first one that never was.
    free: Vec<u32>,
    unused: usize,
    /// Bits of places that the last known frame used, and that were used since `hand` came by.
    in_use: Vec<u32>,
    was_used: Vec<u32>,
    num_in_use: usize,
    hand: usize,
    handled: Map<Handled>,
    num_loading: usize,
    /// By page, and pages in the order in which they matter, the most important one last.
    missing: BTreeMap<u32, Vec<Request>>,
    order: Vec<u32>,
    links: Map<u32>,
    changes: Changes,
    frame: u64,
}

fn bit(at: usize) -> (usize, u32) {
    (at / 32, 1 << (at % 32))
}

impl Pieces {
    pub fn new(above: usize) -> Self {
        Self {
            above,
            is_loaded: vec![false; above],
            places: Vec::new(),
            free: Vec::new(),
            unused: 0,
            in_use: Vec::new(),
            was_used: Vec::new(),
            num_in_use: 0,
            hand: 0,
            handled: Map::default(),
            num_loading: 0,
            missing: BTreeMap::new(),
            order: Vec::new(),
            links: Map::default(),
            changes: Changes::default(),
            frame: 0,
        }
    }

    /// Have this many places, which must not be less than before.
    pub fn grow(&mut self, places: usize) {
        self.places.resize(places.max(self.places.len()), FREE);
        let words = self.places.len().div_ceil(32);
        self.in_use.resize(words, 0);
        self.was_used.resize(words, 0);
    }

    pub fn num_places(&self) -> usize {
        self.places.len()
    }

    /// Pieces in video memory, whether or not they are needed.
    pub fn num_loaded(&self) -> usize {
        self.unused - self.free.len()
    }

    /// Pieces that are needed and not loaded yet, and those that are on their way.
    pub fn num_unloaded(&self) -> (usize, usize) {
        (self.missing.values().map(Vec::len).sum(), self.num_loading)
    }

    pub fn is_loaded(&self, page: u32) -> bool {
        self.is_loaded.get(page as usize) == Some(&true)
    }

    pub fn is_above(&self, page: u32) -> bool {
        (page as usize) < self.above
    }

    /// The number of the last frame.
    pub fn frame(&self) -> u64 {
        self.frame
    }

    fn first_pair(&self, place: usize) -> u32 {
        (self.above * PAGE_PAIRS + place * PIECE_PAIRS) as u32
    }

    /// Which place a blob is in, unless it is in a page above chunks.
    fn place_of(&self, node: u32) -> Option<usize> {
        let pair = node as usize / 2;
        pair.checked_sub(self.above * PAGE_PAIRS).map(|p| p / PIECE_PAIRS)
    }

    /// Ask for whole pages, before there is a frame.
    pub fn want_pages(&mut self, pages: std::ops::Range<u32>) {
        let request = |page: u32| Request { key: page * PAGE_PAIRS as u32, parent: NONE, parent_born: 0 };
        self.missing = pages.clone().map(|p| (p, vec![request(p)])).collect();
        self.order = pages.rev().collect();
    }

    /// What `frame` used, as bits of all places that it knew, and what it missed.
    pub fn take_wanted(&mut self, frame: u64, in_use: &[u32], missed: &[Missed]) {
        self.num_in_use = 0;
        for (i, (now, before)) in self.in_use.iter_mut().zip(&mut self.was_used).enumerate() {
            *now = in_use.get(i).copied().unwrap_or(0);
            *before |= *now;
            self.num_in_use += now.count_ones() as usize;
        }
        self.handled.retain(|_, h| !matches!(h, Handled::Until(first) if *first <= frame));
        self.missing.clear();
        let mut matters: Map<f32> = Map::default();
        for m in missed {
            let page = m.key / PAGE_PAIRS as u32;
            if self.handled.contains_key(&m.key) || self.is_loaded(page) {
                continue;
            }
            let parent_born = match self.place_of(m.parent).filter(|_| m.parent != NONE) {
                None => 0,
                Some(at) => match self.places.get(at) {
                    Some(p) if p.key != NONE && p.born <= frame => p.born,
                    _ => continue,
                },
            };
            self.missing.entry(page).or_default().push(Request { key: m.key, parent: m.parent, parent_born });
            let most = matters.entry(page).or_insert(0.0);
            *most = most.max(m.matters);
        }
        let mut order: Vec<(u32, f32)> = matters.into_iter().collect();
        order.sort_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
        self.order = order.into_iter().map(|o| o.0).collect();
    }

    pub fn forget_missing(&mut self) {
        self.missing.clear();
        self.order.clear();
    }

    /// How many more pieces can be loaded without replacing any that are needed.
    fn room(&self) -> usize {
        self.places.len().saturating_sub(self.num_in_use + self.num_loading)
    }

    /// The pieces to load now of up to this many pages, in the order of the file. Only pages for which `is_near`
    /// returns how far away others may be that are loaded along with them, if they are needed too.
    pub fn next(&mut self, pages: usize, near: impl Fn(u32) -> Option<u32>) -> Vec<(u32, Vec<Request>)> {
        let mut room = self.room();
        let mut found: Vec<(u32, Vec<Request>)> = Vec::new();
        let mut later = Vec::new();
        while found.len() < pages {
            let Some(first) = self.order.pop() else { break };
            if !self.missing.contains_key(&first) {
                continue;
            }
            let Some(reach) = near(first) else {
                later.push(first);
                continue;
            };
            let (mut low, mut high) = (first, first);
            let mut next = Some(first);
            while let Some(page) = next {
                let pieces = self.missing.remove(&page).unwrap();
                if !self.is_above(page) {
                    if pieces.len() > room {
                        self.missing.insert(page, pieces);
                        // The rest matters even less.
                        self.order.clear();
                        break;
                    }
                    room -= pieces.len();
                }
                (low, high) = (low.min(page), high.max(page));
                found.push((page, pieces));
                if found.len() >= 2 * pages {
                    break;
                }
                let after = self.missing.range(high..=high.saturating_add(reach)).next();
                let before = || self.missing.range(low.saturating_sub(reach)..=low).next_back();
                next = after.or_else(before).map(|p| *p.0).filter(|&p| near(p) == Some(reach));
            }
        }
        self.order.extend(later.into_iter().rev());
        for request in found.iter().flat_map(|f| &f.1) {
            self.handled.insert(request.key, Handled::Loading);
            self.num_loading += 1;
        }
        found.sort_unstable_by_key(|f| f.0);
        // As the pieces are in the page.
        found.iter_mut().for_each(|f| f.1.sort_unstable_by_key(|r| r.key));
        found
    }

    /// A job is over, whether it worked or not.
    pub fn is_back(&mut self, requests: &[Request]) {
        for request in requests {
            if self.handled.get(&request.key) == Some(&Handled::Loading) {
                self.handled.remove(&request.key);
                self.num_loading -= 1;
            }
        }
    }

    /// A page above chunks is there.
    pub fn insert_page(&mut self, page: u32) {
        self.is_loaded[page as usize] = true;
    }

    /// Put a piece in place, if something still leads to it.
    pub fn insert(&mut self, request: &Request, data: &[u8]) {
        if self.handled.contains_key(&request.key) {
            return;
        }
        let parent = self.place_of(request.parent);
        if let Some(at) = parent {
            let Some(place) = self.places.get_mut(at) else { return };
            if place.key == NONE || place.born != request.parent_born {
                return;
            }
            // So that it is not replaced now.
            place.children += 1;
        }
        let Some(at) = self.take_place() else {
            parent.into_iter().for_each(|p| self.places[p].children -= 1);
            return;
        };
        let born = self.frame + 1;
        self.places[at] = Place { key: request.key, parent: request.parent, born, children: 0 };
        let (word, mask) = bit(at);
        self.was_used[word] |= mask;
        self.handled.insert(request.key, Handled::Until(born));
        let first = self.first_pair(at);
        self.links.insert(request.parent, DIRECT | first);
        self.changes.places.push(first);
        self.changes.data.extend_from_slice(&data[..PIECE_BYTES]);
    }

    /// A free place, or that of a piece that was not used for a long time.
    fn take_place(&mut self) -> Option<usize> {
        if let Some(at) = self.free.pop() {
            return Some(at as usize);
        }
        if self.unused < self.places.len() {
            self.unused += 1;
            return Some(self.unused - 1);
        }
        // The first time around, pieces that were used lately only lose that mark.
        for _ in 0..2 * self.places.len() {
            let at = self.hand;
            self.hand = (at + 1) % self.places.len();
            let (word, mask) = bit(at);
            let place = self.places[at];
            // New ones were not in any frame yet.
            if self.in_use[word] & mask != 0 || place.children > 0 || place.born > self.frame {
                continue;
            }
            if self.was_used[word] & mask != 0 {
                self.was_used[word] &= !mask;
                continue;
            }
            // Its parent has to ask for it again.
            self.links.insert(place.parent, place.key);
            if let Some(parent) = self.place_of(place.parent) {
                self.places[parent].children -= 1;
            }
            self.places[at] = FREE;
            return Some(at);
        }
        None
    }

    /// The next frame begins. Everything that arrived since the last one has to be in it.
    pub fn begin_frame(&mut self) -> Changes {
        self.frame += 1;
        let mut changes = std::mem::take(&mut self.changes);
        changes.links = self.links.drain().map(|(node, to)| [node, to]).collect();
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::haze_tree::NODE;
    use std::collections::{HashSet, VecDeque};

    const ABOVE: usize = 2;

    /// Pieces of a tree, by number: the first eight below blobs of the pages above chunks, and up to eight below each
    /// of the others. They are in pages of 60 each.
    fn key_of(piece: u32) -> u32 {
        (ABOVE as u32 + piece / 60) * PAGE_PAIRS as u32 + piece % 60 * PIECE_PAIRS as u32
    }
    const TOPS: u32 = 40;
    const PIECES: u32 = 6000;

    /// What `haze.wgsl` and `place.wgsl` do.
    struct Card {
        /// Which piece each blob belongs to, and where it leads.
        nodes: Vec<[u32; 2]>,
    }

    fn data_of(piece: u32) -> Vec<u8> {
        let mut out = vec![0; PIECE_BYTES];
        for (i, node) in out.chunks_exact_mut(NODE).enumerate() {
            let child = TOPS + piece * 8 + i as u32 - 6;
            let to = if i >= 6 && child < PIECES { key_of(child) } else { NONE };
            node[..4].copy_from_slice(&piece.to_le_bytes());
            node[28..].copy_from_slice(&to.to_le_bytes());
        }
        out
    }

    impl Card {
        fn change(&mut self, changes: Changes) {
            for [node, to] in changes.links {
                self.nodes[node as usize][1] = to;
            }
            for (&first, data) in changes.places.iter().zip(changes.data.chunks_exact(PIECE_BYTES)) {
                for (i, node) in data.chunks_exact(NODE).enumerate() {
                    let word = |i: usize| u32::from_le_bytes(node[i..i + 4].try_into().unwrap());
                    self.nodes[2 * first as usize + i] = [word(0), word(28)];
                }
            }
        }

        /// Go down to all pieces that `needs`. Returns which places were used and what was missed.
        fn frame(&self, places: usize, needs: &HashSet<u32>) -> (Vec<u32>, Vec<Missed>) {
            let (mut in_use, mut missed) = (vec![0; places.div_ceil(32)], Vec::new());
            let mut queue: VecDeque<(u32, u32)> = (0..TOPS).map(|p| (p, p)).collect();
            while let Some((node, piece)) = queue.pop_front() {
                if !needs.contains(&piece) {
                    continue;
                }
                let to = self.nodes[node as usize][1];
                if to & DIRECT == 0 {
                    assert_eq!(to, key_of(piece));
                    missed.push(Missed { key: to, parent: node, matters: 1.0 / (1 + piece) as f32 });
                    continue;
                }
                let first = to & !DIRECT;
                let at = (first as usize - ABOVE * PAGE_PAIRS) / PIECE_PAIRS;
                let (word, mask) = bit(at);
                assert_eq!(in_use[word] & mask, 0, "two blobs lead to the same piece");
                in_use[word] |= mask;
                for i in 6..14 {
                    let node = 2 * first + i;
                    assert_eq!(self.nodes[node as usize][0], piece, "a blob leads to another piece");
                    let child = TOPS + piece * 8 + i - 6;
                    if child < PIECES {
                        queue.push_back((node, child));
                    }
                }
            }
            (in_use, missed)
        }
    }

    /// Fly around, with answers that come some frames late. Returns how many pieces were missed in the last frame.
    fn fly(places: usize, width: u32, seed: u32) -> usize {
        let mut seed = seed;
        let mut random = move |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % n
        };
        let mut pieces = Pieces::new(ABOVE);
        pieces.grow(places / 2);
        let mut card = Card { nodes: vec![[NONE, NONE]; 2 * (ABOVE * PAGE_PAIRS + places * PIECE_PAIRS)] };
        (0..TOPS).for_each(|p| card.nodes[p as usize] = [NONE, key_of(p)]);
        let mut jobs: Vec<Vec<(u32, Vec<Request>)>> = Vec::new();
        let mut answers = VecDeque::new();
        let mut at = 0;
        let mut left = 0;
        for step in 0..400 {
            if step == 50 {
                pieces.grow(places);
            }
            if step < 330 {
                at = (at + random(30)) % PIECES;
            }
            let mut needs = HashSet::new();
            for i in 0..width {
                let mut piece = (at + i * 7) % PIECES;
                while needs.insert(piece) && piece >= TOPS {
                    piece = (piece - TOPS) / 8;
                }
            }
            // Jobs return in any order, and some fail.
            while !jobs.is_empty() && random(3) > 0 {
                let job = jobs.swap_remove(random(jobs.len() as u32) as usize);
                let fails = random(10) == 0;
                for (page, requests) in job {
                    pieces.is_back(&requests);
                    for request in requests.iter().filter(|_| !fails) {
                        let piece = (page - ABOVE as u32) * 60 + request.key % PAGE_PAIRS as u32 / PIECE_PAIRS as u32;
                        pieces.insert(request, &data_of(piece));
                    }
                }
            }
            card.change(pieces.begin_frame());
            let (in_use, missed) = card.frame(pieces.num_places(), &needs);
            left = missed.len();
            answers.push_back((pieces.frame(), in_use, missed));
            if answers.len() > random(4) as usize {
                let (frame, in_use, missed) = answers.pop_front().unwrap();
                pieces.take_wanted(frame, &in_use, &missed);
            }
            while jobs.len() < 4 {
                let next = pieces.next(3, |_| Some(2));
                if next.is_empty() {
                    break;
                }
                jobs.push(next);
            }
        }
        left
    }

    #[test]
    fn test_blobs_always_lead_to_the_right_pieces() {
        for seed in 0..20 {
            assert_eq!(fly(1000, 200, seed), 0, "everything is there in the end, seed {seed}");
        }
    }

    #[test]
    fn test_nothing_breaks_if_a_view_needs_more_than_fits() {
        for seed in 0..10 {
            assert!(fly(100, 400, seed) > 0);
        }
    }

    #[test]
    fn test_important_pages_come_first_with_their_neighbors() {
        let mut pieces = Pieces::new(ABOVE);
        pieces.grow(100);
        let missed = |page: u32, matters| Missed { key: page * PAGE_PAIRS as u32, parent: 3, matters };
        let all = [(10, 1.0), (20, 5.0), (22, 0.1), (30, 3.0), (31, 0.2)].map(|(page, matters)| missed(page, matters));
        pieces.take_wanted(0, &[], &all);
        let pages = |next: Vec<(u32, Vec<Request>)>| next.into_iter().map(|n| n.0).collect::<Vec<_>>();
        assert_eq!(pages(pieces.next(1, |_| Some(3))), [20, 22]);
        // Those that can be had at once.
        assert_eq!(pages(pieces.next(5, |page| (page == 10).then_some(0))), [10]);
        assert_eq!(pages(pieces.next(5, |_| Some(3))), [30, 31]);
        assert_eq!(pieces.num_unloaded(), (0, 5));
        assert!(pieces.next(5, |_| Some(3)).is_empty());
    }
}
