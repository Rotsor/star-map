// Places in the map: Galactic coordinates in parsecs, with the Sun at 0 and the center of the Galaxy along x.
export const DEG = Math.PI / 180;
export const add = (a, b) => a.map((v, i) => v + b[i]), sub = (a, b) => a.map((v, i) => v - b[i]);
export const scale = (a, s) => a.map(v => v * s), norm = a => Math.hypot(...a), unit = a => scale(a, 1 / norm(a));
export const mix = (a, b, t) => Array.isArray(a) ? a.map((v, i) => v + (b[i] - v) * t) : a + (b - a) * t;
export const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
export const dot = (a, b) => a.reduce((s, v, i) => s + v * b[i], 0);
export const fromGalactic = (l, b, d) => [d * Math.cos(b * DEG) * Math.cos(l * DEG), d * Math.cos(b * DEG) * Math.sin(l * DEG), d * Math.sin(b * DEG)];
/// From right ascension and declination (J2000) in degrees.
export function fromSky(ra, dec, d) {
  const v = [Math.cos(dec * DEG) * Math.cos(ra * DEG), Math.cos(dec * DEG) * Math.sin(ra * DEG), Math.sin(dec * DEG)];
  const M = [[-0.0548755604, -0.8734370902, -0.4838350155], [0.4941094279, -0.4448296300, 0.7469822445], [-0.8676661490, -0.1980763734, 0.4559837762]];
  return M.map(row => d * dot(row, v));
}
// More haze than 3.5 does not fit on the graphics card in some views, nor together with that without dust.
export const LOOK = "viz=hdr fade=0 glow=round glare=0.6 blur=0 res=1 menus=0 miss=off end=0 haze=3.5 slice=0 focus=0 dr4d=1";
/// The view text of a camera at `eye` that looks at `look`.
export function viewText({ eye, look, fov = 50, ev = 3, nlim = "auto", nodust = 0, lines = 0, more = "" }) {
  const back = sub(eye, look), d = norm(back), pitch = Math.asin(back[2] / d), yaw = Math.atan2(-back[1], -back[0]);
  const f = v => v.toFixed(7);
  return `mode=3d tx=${f(look[0])} ty=${f(look[1])} tz=${f(look[2])} dist=${f(d)} yaw=${yaw.toFixed(9)} pitch=${pitch.toFixed(9)} fov=${fov} ev=${f(ev)} nlim=${nlim} nodust=${nodust} lines=${lines} ${LOOK} ${more}`;
}
