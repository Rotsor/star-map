// Puts pieces of the haze that have arrived where they belong, see `src/haze/pieces.rs`. First, `change_links`
// tells the blobs that lead to them, and those that led to what was there before.

const DIRECT = 0x10000000u;
const PAIR_MASK = 0x0fffffffu;
// Of a piece. The last word of each is where it leads.
const NODES = 14u;
const NODE_WORDS = 8u;

@group(0) @binding(0) var<storage, read_write> nodes: array<array<u32, NODE_WORDS>>;
// How many there are. Then nodes, and where they lead from now on.
@group(0) @binding(1) var<storage, read> links: array<vec2u>;
// Where the first pair of each piece goes.
@group(0) @binding(2) var<storage, read> places: array<u32>;
@group(0) @binding(3) var<storage, read> pieces: array<array<u32, NODE_WORDS>>;

@compute @workgroup_size(64)
fn change_links(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) k: u32) {
    let i = 64u * group.x + k;
    if (i >= links[0].x) { return; }
    let link = links[i + 1u];
    let word = nodes[link.x][NODE_WORDS - 1u];
    nodes[link.x][NODE_WORDS - 1u] = (word & ~(DIRECT | PAIR_MASK)) | link.y;
}

@compute @workgroup_size(14)
fn place(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) k: u32) {
    var node = pieces[NODES * group.x + k];
    let first = places[group.x];
    let last = node[NODE_WORDS - 1u];
    // Within a piece, pairs count from its first one.
    if ((last & DIRECT) != 0u) { node[NODE_WORDS - 1u] = last + first; }
    nodes[2u * first + k] = node;
}
