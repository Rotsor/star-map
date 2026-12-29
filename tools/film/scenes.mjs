// The film: where the camera is at each moment, and what is written on the screen.
import { add, cross, dot, fromSky, fromGalactic, mix, norm, scale, sub, unit, DEG } from "./sky.mjs";

export const LENGTH = 180;
const LY = 3.26156;
const O = [0, 0, 0], CENTER = fromGalactic(0, 0, 8122);
const HYADES = fromSky(66.79, 16.78, 46.4), PLEIADES = fromSky(56.75, 24.12, 135.3), NEBULA = fromSky(83.822, -5.391, 390);
const M7 = fromSky(268.45, -34.8, 276.2), DOUBLE = fromSky(35.13, 57.14, 2258), OMEGA = fromSky(201.697, -47.48, 5430);
// Where the map draws them, which is where Gaia DR4 and Hipparcos put them.
const ORION = {
  Betelgeuse: [-121.819, -43.827, -20.409], Bellatrix: [-68.542, -20.861, -20.481], Meissa: [-337.151, -90.667, -74.178],
  Mintaka: [-166.719, -73.726, -58.317], Alnilam: [-355.589, -167.419, -121.977], Alnitak: [-215.052, -106.997, -71.539],
  Saiph: [-208.367, -143.284, -84.594], Rigel: [-187.022, -104.699, -101.065],
};
const ORION_LINES = ["Betelgeuse Meissa", "Meissa Bellatrix", "Betelgeuse Alnitak", "Bellatrix Mintaka", "Mintaka Alnilam", "Alnilam Alnitak", "Mintaka Rigel", "Alnitak Saiph", "Rigel Saiph"];

const smooth = (a, b, t) => { const x = Math.min(1, Math.max(0, (t - a) / (b - a))); return x * x * (3 - 2 * x); };
/// Visible from `a` to `b`, with soft ends.
const during = (a, b, t, soft = 0.8) => smooth(a, a + soft, t) * (1 - smooth(b - soft, b, t));

/// A smooth curve through [time, value] pairs. Values are numbers or arrays.
function curve(keys, t) {
  const isNumber = !Array.isArray(keys[0][1]), v = keys.map(k => [k[1]].flat()), T = keys.map(k => k[0]), n = keys.length;
  t = Math.min(T[n - 1], Math.max(T[0], t));
  let i = 0; while (i < n - 2 && t > T[i + 1]) i++;
  const slope = (j, c) => j === 0 ? (v[1][c] - v[0][c]) / (T[1] - T[0]) : j === n - 1 ? (v[j][c] - v[j - 1][c]) / (T[j] - T[j - 1]) : (v[j + 1][c] - v[j - 1][c]) / (T[j + 1] - T[j - 1]);
  const h = T[i + 1] - T[i], x = (t - T[i]) / h, x2 = x * x, x3 = x2 * x;
  const r = v[i].map((p, c) => (2 * x3 - 3 * x2 + 1) * p + (x3 - 2 * x2 + x) * h * slope(i, c) + (3 * x2 - 2 * x3) * v[i + 1][c] + (x3 - x2) * h * slope(i + 1, c));
  return isNumber ? r[0] : r;
}
/// Around a place, as [time, distance, degrees to the side, degrees up]. At 0 degrees, the camera is towards the Sun.
function around(place, keys, t) {
  const [d, side, up] = curve(keys.map(([time, d, s, u]) => [time, [Math.log(d), s, u]]), t), u = unit(place);
  const l = Math.atan2(u[1], u[0]) / DEG + side, b = Math.asin(u[2]) / DEG + up;
  return { eye: sub(place, fromGalactic(l, b, Math.exp(d))), look: place };
}

/// The distance and the degrees for `around` of a camera that is already somewhere.
function seenFrom(place, eye) {
  const u = unit(place), v = sub(place, eye), d = norm(v);
  return [d, (Math.atan2(v[1], v[0]) - Math.atan2(u[1], u[0])) / DEG, (Math.asin(v[2] / d) - Math.asin(u[2])) / DEG];
}

// Each scene is dark at its ends for a moment, unless `cut` says that it goes on where the last one ended.
const SCENES = [
  { from: 0, to: 15, in: 2.5, camera: t => ({ eye: O, look: fromGalactic(curve([[0, 32], [15, -4]], t), curve([[0, 9], [15, 3]], t), 100), fov: curve([[0, 72], [15, 62]], t), ev: curve([[0, 4], [6, 5], [15, 5.4]], t) }) },
  { from: 15, to: 41, camera: t => ({
    eye: scale(curve([[18, O], [28, [-85, 95, 40]], [34, [-215, 20, -20]], [41, add(NEBULA, scale(unit(sub([-215, 20, -20], NEBULA)), 24))]], t), smooth(18, 22, t)),
    look: mix([-200, -88, -66], NEBULA, smooth(25, 36, t)), fov: curve([[15, 40], [21, 38], [28, 52], [41, 46]], t), ev: curve([[15, 4.6], [28, 4.8], [41, 5]], t) }) },
  { from: 41, to: 68, camera: t => {
    const u = unit(HYADES), side = unit(cross(u, [0, 0, 1]));
    const start = seenFrom(PLEIADES, sub(HYADES, scale(u, 34))), pass = seenFrom(PLEIADES, add(sub(HYADES, scale(u, 5)), scale(side, 3)));
    const { eye } = around(PLEIADES, [[41, ...start], [50, ...pass], [58, 27, 4, 2], [63, 13, 16, 7], [68, 9, 36, 14]], t);
    return { eye, look: mix(add(HYADES, scale(unit(sub(PLEIADES, HYADES)), 12)), PLEIADES, smooth(44, 54, t)), fov: 50, ev: curve([[41, 5], [51, 5.2], [68, 5.2]], t) };
  } },
  { from: 68, to: 88, camera: t => ({ ...around(M7, [[68, 90, -6, 4], [78, 24, 6, -4], [88, 13, 42, -16]], t), fov: 52, ev: curve([[68, 5.3], [88, 5.3]], t) }) },
  { from: 88, to: 108, camera: t => ({ ...around(DOUBLE, [[88, 1500, 1, 0], [98, 420, 0, 0], [108, 120, -5, 3]], t), fov: 42, ev: curve([[88, 7.4], [98, 7], [108, 6]], t) }) },
  { from: 108, to: 134, camera: t => ({ ...around(OMEGA, [[108, 4300, 0, 0], [120, 1100, 0, 0], [134, 230, 0, 0]], t), fov: 40, ev: curve([[108, 8], [120, 8], [134, 7]], t) }) },
  { from: 134, to: 151, out: 0, camera: t => ({ eye: O, look: fromGalactic(7 * (1 - smooth(127, 151, t)), 2 * (1 - smooth(127, 151, t)), 100), fov: curve([[134, 72], [151, 60]], t), ev: 4.8, nodust: t < 141 ? 0 : t > 146 ? 1 : smooth(141, 146, t) }) },
  { from: 151, to: LENGTH, in: 0, out: 2, camera: t => {
    const x = smooth(151, 170, t) * 0.97 + 0.03 * smooth(164, 184, t), h = Math.exp(mix(Math.log(4), Math.log(14000), x)) - 4;
    const eye = add(scale(unit(mix([-0.55, 0.1, 0.8], [0.2, 0, 1], smooth(157, 172, t))), h), O);
    return { eye, look: mix(fromGalactic(0, 0, 8122), [3100, 0, 0], smooth(158.5, 172, t)), fov: 60, ev: curve([[151, 4.8], [159, 5], [166, 6.4], [170, 6.8], [180, 6.8]], t), nodust: 1 };
  } },
];

/// When the scenes begin.
export const STARTS = SCENES.map(s => s.from);

/// Everything about the moment `t`: the camera, and how dark the picture is.
export function at(t) {
  const s = SCENES.find(s => t < s.to) ?? SCENES.at(-1), dark = (soft, x) => soft === 0 ? 1 : smooth(0, soft, x);
  return { ...s.camera(t), light: dark(s.in ?? 0.7, t - s.from) * dark(s.out ?? 0.7, s.to - t) };
}

const TEXTS = [
  { from: 8.6, to: 14.4, small: "THE NIGHT SKY FROM EARTH", text: ["Every star in this film is real. ESA’s Gaia satellite", "has mapped almost two billion of them."] },
  { from: 16, to: 24, small: "CONSTELLATION", title: "Orion", text: ["From Earth, its stars seem to hang side by side.", "Let’s step out of the Solar System…"] },
  { from: 24.4, to: 31.8, small: "CONSTELLATION", title: "Orion", text: ["…and the Hunter falls apart. His stars are hundreds of light-years", "behind one another. They only line up as seen from Earth."] },
  { from: 33, to: 40.4, small: "STELLAR NURSERY  ·  ABOUT 1,300 LIGHT-YEARS", title: "Orion Nebula Cluster", text: ["Its stars are only a few million years old. The map shows", "just the stars: the glowing gas around them is left out."] },
  { from: 42, to: 50.4, small: "STAR CLUSTER  ·  150 LIGHT-YEARS", title: "The Hyades", text: ["The nearest open cluster to the Sun: hundreds of stars", "born together, about 650 million years ago."] },
  { from: 53, to: 67.4, small: "STAR CLUSTER  ·  440 LIGHT-YEARS", title: "The Pleiades", text: ["The Seven Sisters are really more than a thousand.", "Hot blue stars that lit up when dinosaurs walked the Earth."] },
  { from: 69.2, to: 87.4, small: "STAR CLUSTER  ·  900 LIGHT-YEARS", title: "Ptolemy’s Cluster (M7)", text: ["Ptolemy described it almost 1,900 years ago. Behind it, thousands", "of light-years away, glows the center of the Milky Way."] },
  { from: 89.2, to: 107.4, small: "TWIN STAR CLUSTERS  ·  7,500 LIGHT-YEARS", title: "The Double Cluster", text: ["Two clusters side by side, only about 14 million years old.", "Many of their blue-white giants outshine the Sun thousands of times."] },
  { from: 109.4, to: 120.4, small: "GLOBULAR CLUSTER  ·  17,700 LIGHT-YEARS", title: "Omega Centauri", text: ["The most massive globular cluster of the Milky Way:", "about 10 million stars, most of them some 12 billion years old."] },
  { from: 121.2, to: 133.4, small: "GLOBULAR CLUSTER  ·  17,700 LIGHT-YEARS", title: "Omega Centauri", text: ["It may be the heart of a small galaxy", "that the Milky Way swallowed long ago."] },
  { from: 135.4, to: 141, small: "BACK HOME, LOOKING AT THE GALACTIC CENTER", title: "Behind the dust", text: ["Clouds of dust hide most of our galaxy from us.", "What if we could sweep them away?"] },
  { from: 142.6, to: 151.4, small: "THE SAME VIEW, WITHOUT DUST", title: "Behind the dust", text: ["Gaia estimated how much each star is dimmed. Undo that, and the", "galaxy’s bright heart appears. Dark patches: too dim even for Gaia."] },
  { from: 152.6, to: 160.6, small: "LEAVING HOME", title: "Out of the Milky Way", text: ["The Sun sits inside a thin disk of stars.", "Let’s rise above it, thousands of light-years up."] },
  { from: 161.4, to: 171.4, small: "THE BIG PICTURE", title: "Our map of the galaxy", text: ["The rays that point at the Sun are not real. The farther away a star is,", "the less sure we are of its distance, so the map smears outwards."] },
];

const FONT = `"Segoe UI", "Helvetica Neue", sans-serif`;
const thousands = n => Math.round(n).toString().replace(/\B(?=(\d{3})+$)/g, ",");

/// Writes on `g`, whose picture is 1920 x 1080 points large.
export function write(g, t) {
  const { eye, look, fov = 50, light } = at(t), forward = unit(sub(look, eye)), right = unit(cross(forward, [0, 0, 1])), up = cross(right, forward);
  const focal = 540 / Math.tan(fov * DEG / 2);
  const place = p => { const r = sub(p, eye), z = dot(r, forward); return z <= 0.02 ? null : [960 + dot(r, right) / z * focal, 540 - dot(r, up) / z * focal]; };
  const text = (words, x, y, size, { alpha = 1, weight = 400, color = "#e9eefa", align = "left", space = 0 } = {}) => {
    g.globalAlpha = alpha; g.font = `${weight} ${size}px ${FONT}`; g.fillStyle = color; g.textAlign = align; g.letterSpacing = `${space}px`;
    g.shadowColor = "rgba(0,0,0,0.9)"; g.shadowBlur = size * 0.45; g.fillText(words, x, y); g.shadowBlur = 0;
  };
  // Marks a place in space, with a thin line from it to its name.
  const mark = (p, name, alpha, detail, down = false) => {
    const q = alpha > 0 && place(p); if (!q || q[0] < 20 || q[0] > 1700 || q[1] < 60 || q[1] > 1000) return;
    const s = down ? 1 : -1;
    g.globalAlpha = alpha * 0.75; g.strokeStyle = "#a9c4f5"; g.lineWidth = 1.2; g.beginPath(); g.moveTo(q[0] + 8, q[1] + 8 * s); g.lineTo(q[0] + 30, q[1] + 30 * s); g.lineTo(q[0] + 44, q[1] + 30 * s); g.stroke();
    text(name, q[0] + 50, q[1] + 30 * s + 6, 20, { alpha, weight: 600 });
    if (detail) text(detail, q[0] + 50, q[1] + 30 * s + 29, 17, { alpha: alpha * 0.8 });
  };
  g.save();
  g.lineJoin = "round";

  const lines = during(16, 32, t, 1.5);
  if (lines > 0) {
    g.strokeStyle = "#8fb4ff"; g.lineWidth = 1.6; g.globalAlpha = 0.6 * lines;
    for (const line of ORION_LINES) { const [a, b] = line.split(" ").map(n => place(ORION[n])); if (a && b) { g.beginPath(); g.moveTo(...a); g.lineTo(...b); g.stroke(); } }
    const names = during(18, 31, t, 1);
    for (const [name, down] of [["Betelgeuse"], ["Bellatrix"], ["Alnilam"], ["Rigel", true]]) mark(ORION[name], name, names, `about ${thousands(Math.round(norm(ORION[name]) * LY / 10) * 10)} light-years`, down);
  }
  mark(PLEIADES, "Pleiades", during(44, 52, t, 1));
  mark(CENTER, "Center of the Milky Way", during(72, 83, t, 1), "27,000 light-years from us");
  mark(CENTER, "Center of the Milky Way", during(165, 171.6, t, 1));
  mark(O, "The Sun", during(163, 171.6, t, 1), "You are here");

  // The edge between the picture with and without dust.
  const swept = t > 141 && t < 146 ? smooth(141, 146, t) : 0;
  if (swept) { const x = swept * 1920, glow = g.createLinearGradient(x - 40, 0, x + 40, 0); glow.addColorStop(0, "rgba(190,215,255,0)"); glow.addColorStop(0.5, "rgba(190,215,255,0.35)"); glow.addColorStop(1, "rgba(190,215,255,0)"); g.globalAlpha = 1; g.fillStyle = glow; g.fillRect(x - 40, 0, 80, 1080); g.fillStyle = "rgba(220,232,255,0.7)"; g.fillRect(x - 1, 0, 2, 1080); }

  g.globalAlpha = 1 - light; g.fillStyle = "#000"; g.fillRect(0, 0, 1920, 1080);

  const title = during(2, 8, t, 1.2);
  if (title > 0) {
    text("A FLIGHT THROUGH", 960, 455, 30, { alpha: title, align: "center", space: 14, weight: 300, color: "#c9d8f5" });
    text("THE MILKY WAY", 960, 555, 104, { alpha: title, align: "center", space: 20, weight: 300, color: "#ffffff" });
    text("Real stars in 3D, from ESA’s Gaia DR4", 960, 620, 28, { alpha: title * 0.9, align: "center", weight: 400, color: "#ffd98a" });
  }
  for (const c of TEXTS) {
    const alpha = during(c.from, c.to, t); if (!alpha) continue;
    g.globalAlpha = alpha; const shade = g.createLinearGradient(0, 760, 0, 1080); shade.addColorStop(0, "rgba(0,0,0,0)"); shade.addColorStop(1, "rgba(0,0,0,0.6)"); g.fillStyle = shade; g.fillRect(0, 760, 1920, 320);
    text(c.small, 100, c.title ? 846 : 906, 20, { alpha, weight: 600, color: "#ffd98a", space: 3 });
    if (c.title) text(c.title, 97, 908, 60, { alpha, weight: 300, color: "#ffffff" });
    c.text.forEach((line, i) => text(line, 100, 956 + i * 38, 28, { alpha }));
  }
  const counter = during(15.6, 171.6, t, 1) * light;
  if (counter > 0) {
    const far = norm(eye) * LY, n = far < 0.1 ? "0" : far < 10 ? far.toFixed(1) : thousands(far);
    text("DISTANCE FROM THE SUN", 1820, 84, 15, { alpha: counter * 0.75, align: "right", weight: 600, space: 2, color: "#ffd98a" });
    text(`${n} light-years`, 1820, 120, 30, { alpha: counter * 0.95, align: "right", weight: 300 });
  }
  const site = during(9, 171.4, t, 1);
  if (site > 0) text("starmapexplorer.com", 1820, 994, 20, { alpha: site * 0.6, align: "right", weight: 600 });

  const end = smooth(171.8, 173, t) * (1 - smooth(178.6, 179.8, t));
  if (end > 0) {
    g.globalAlpha = 0.72 * end; g.fillStyle = "#03050b"; g.fillRect(0, 0, 1920, 1080);
    text("Now fly there yourself", 960, 400, 40, { alpha: end, align: "center", weight: 300, color: "#c9d8f5" });
    text("starmapexplorer.com", 960, 510, 100, { alpha: end, align: "center", weight: 600, color: "#ffd98a" });
    text("The whole map, live in your browser. All views in this film are from it.", 960, 580, 28, { alpha: end, align: "center" });
    text("Stars: ESA/Gaia/DPAC (Gaia DR4) and Hipparcos, CC BY-NC 3.0 IGO. Rearranged for this map, with some distances estimated.", 960, 900, 20, { alpha: end * 0.85, align: "center" });
    text("Music: “Infinite Perspective” by Kevin MacLeod (incompetech.com), CC BY 4.0, shortened and faded.", 960, 932, 20, { alpha: end * 0.85, align: "center" });
  }
  g.restore();
}
