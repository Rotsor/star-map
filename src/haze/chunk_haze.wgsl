// The haze of chunks with dots: a tree of blobs like in the haze files, but only of the stars that are no dots. All
// stars of such a chunk are in video memory anyway. So the light of a star is either in its dot or in these blobs,
// exactly, and the blobs are where the other stars are. `stars.wgsl` comes before this.
//
// One workgroup makes the tree of one chunk: each invocation adds up four of the smallest parts,
// then they join their sums.

// As in `haze.wgsl`.
struct Node {
    center: vec3f, light: f32,
    size: u32, size_reach: u32,
    color: u32,
    children: u32,
}
const HAS_CHILDREN = 0x80000000u;

// For each brick, the numbers of its stars from one part of its space to the next, see `space_order`.
@group(0) @binding(4) var<storage, read> order: array<u32>;
// 512 for each chunk: the whole is number 1, and the halves of number `n` are `2 n` and `2 n + 1`.
@group(0) @binding(5) var<storage, read_write> nodes: array<Node>;

const LEVELS = 8u;
const PARTS = 256u;
// Invocations in a workgroup.
const GROUP = 64u;

struct Sum {
    // The middle counts from the corner of the brick.
    middle: vec3f, light: f32,
    variance: vec3f, red: f32,
    blue: f32,
}
var<workgroup> sums: array<Sum, 128>;

fn join(a: Sum, b: Sum) -> Sum {
    let light = a.light + b.light;
    if (light <= 0.0) { return Sum(); }
    let k = a.light / light;
    let apart = a.middle - b.middle;
    return Sum(
        mix(b.middle, a.middle, k), light,
        mix(b.variance, a.variance, k) + k * (1.0 - k) * apart * apart, mix(b.red, a.red, k),
        mix(b.blue, a.blue, k),
    );
}

// The stars of one of the smallest parts, as `space_order` divides them.
fn part_of(num_stars: u32, part: u32) -> vec2u {
    var start = 0u;
    var count = num_stars;
    for (var level = LEVELS; level > 0u; level--) {
        let half = count / 2u;
        if (((part >> (level - 1u)) & 1u) == 0u) {
            count = half;
        } else {
            start += half;
            count -= half;
        }
    }
    return vec2u(start, count);
}

fn add_up(brick: Brick, part: u32) -> Sum {
    let range = part_of(brick.num_stars, part);
    var sum: Sum;
    for (var k = 0u; k < range.y; k++) {
        let star = stars[brick.first_star + order[brick.first_star + range.x + k]];
        // The opposite of the fade in `exposed_flux`.
        let t = clamp((frame.faintest_mag - read_star(star, brick).app_mag) * frame.fade_steepness, 0.0, 1.0);
        let rest = 1.0 - t * t * (3.0 - 2.0 * t);
        if (rest <= 0.0) { continue; }
        // From a distance of 1 pc.
        let abs_mag = f32(star.w & 0xffffu) / 1000.0 - 20.0;
        let light = rest * exp2(-0.4 * 3.32192809489 * (abs_mag - 5.0 - frame.flux_one_mag));
        let rgb = linear_from_srgb(star_color(star));
        let red_blue = rgb.rb / max(dot(rgb, vec3f(0.2126, 0.7152, 0.0722)), 1e-5);
        let middle = vec3f(star.xyz & vec3u(0xffffffu)) * brick.step;
        sum = join(sum, Sum(middle, light, vec3f(0.0), red_blue.x, red_blue.y));
    }
    return sum;
}

fn write(brick: Brick, n: u32, s: Sum) {
    let size = sqrt(max(s.variance, vec3f(0.0)));
    let color = vec2u(min(vec2f(s.red, s.blue) * 80.0 + 0.5, vec2f(255.0)));
    // The place of this chunk among those with dots.
    let place = brick.first_chunk;
    nodes[2u * PARTS * place + n] = Node(
        brick.from_sun + s.middle, s.light,
        pack2x16float(size.xy), pack2x16float(vec2f(size.z, 0.0)),
        color.x | (color.y << 8u),
        select(0u, HAS_CHILDREN | (PARTS * place + n), n < PARTS),
    );
}

@compute @workgroup_size(64)
fn grow(@builtin(workgroup_id) id: vec3u, @builtin(local_invocation_index) i: u32) {
    let brick = bricks[id.x];
    // The two lowest levels, which would not fit in the memory of a workgroup.
    var halves: array<Sum, 2>;
    for (var h = 0u; h < 2u; h++) {
        let n = 2u * (2u * (GROUP + i) + h);
        let a = add_up(brick, n - PARTS);
        let b = add_up(brick, n - PARTS + 1u);
        write(brick, n, a);
        write(brick, n + 1u, b);
        halves[h] = join(a, b);
        write(brick, n / 2u, halves[h]);
    }
    sums[GROUP + i] = join(halves[0], halves[1]);
    workgroupBarrier();
    for (var count = GROUP / 2u; count > 0u; count /= 2u) {
        if (i < count) { sums[count + i] = join(sums[2u * (count + i)], sums[2u * (count + i) + 1u]); }
        workgroupBarrier();
    }
    write(brick, GROUP + i, sums[GROUP + i]);
    // Nothing is number 0.
    if (i > 0u) { write(brick, i, sums[i]); }
}
