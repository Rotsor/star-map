// Injected into the web star map page for deterministic frame capture (including analytic motion blur).
{
  const ask = requestAnimationFrame.bind(window), after = new Set();
  // A WebGPU canvas can only be read right after it was drawn, in the same animation frame.
  window.requestAnimationFrame = f => ask(t => { f(t); for (const look of [...after]) look(); });
  let views = 0;
  window.bench = {
    slow: 0,
    shoot(view, prevView, draw, seconds = 60) {
      const dustFree = view.includes("nodust=1");
      window.starMapPrevView = prevView ?? null;
      window.starMapView = view;
      const wanted = ++views, until = performance.now() + seconds * 1000;
      let calm = 0;
      return new Promise((done, failed) => {
        const look = () => {
          const s = JSON.parse(window.starMapStats ?? "{}");
          if (s.film_views !== wanted) return;
          const left = s.haze_unloaded ?? [0, 0];
          calm = s.open && s.shows_dust_free === dustFree && !s.queue && !s.missing && !s.jobs
            && s.haze_need > 0 && left[0] + left[1] === 0 && !s.problem ? calm + 1 : 0;
          const late = performance.now() > until;
          if (calm < 3 && !late) return;
          after.delete(look);
          if (late) window.bench.slow++;
          try { done({ late, stats: s, result: draw(document.getElementById("map")) }); } catch (e) { failed(e); }
        };
        after.add(look);
      });
    },
  };
}

// Camera math & M7 scene from the original film (tools/film/scenes.mjs & sky.mjs).
const DEG = Math.PI / 180;
const sub = (a, b) => a.map((v, i) => v - b[i]);
const scale = (a, s) => a.map(v => v * s);
const norm = a => Math.hypot(...a);
const unit = a => scale(a, 1 / norm(a));
const dot = (a, b) => a.reduce((s, v, i) => s + v * b[i], 0);
const fromGalactic = (l, b, d) => [
  d * Math.cos(b * DEG) * Math.cos(l * DEG),
  d * Math.cos(b * DEG) * Math.sin(l * DEG),
  d * Math.sin(b * DEG),
];
function fromSky(ra, dec, d) {
  const v = [Math.cos(dec * DEG) * Math.cos(ra * DEG), Math.cos(dec * DEG) * Math.sin(ra * DEG), Math.sin(dec * DEG)];
  const M = [
    [-0.0548755604, -0.8734370902, -0.4838350155],
    [0.4941094279, -0.4448296300, 0.7469822445],
    [-0.8676661490, -0.1980763734, 0.4559837762],
  ];
  return M.map(row => d * dot(row, v));
}
function curve(keys, t) {
  const isNumber = !Array.isArray(keys[0][1]), v = keys.map(k => [k[1]].flat()), T = keys.map(k => k[0]), n = keys.length;
  t = Math.min(T[n - 1], Math.max(T[0], t));
  let i = 0; while (i < n - 2 && t > T[i + 1]) i++;
  const slope = (j, c) => j === 0 ? (v[1][c] - v[0][c]) / (T[1] - T[0])
    : j === n - 1 ? (v[j][c] - v[j - 1][c]) / (T[j] - T[j - 1])
    : (v[j + 1][c] - v[j - 1][c]) / (T[j + 1] - T[j - 1]);
  const h = T[i + 1] - T[i], x = (t - T[i]) / h, x2 = x * x, x3 = x2 * x;
  const r = v[i].map((p, c) => (2 * x3 - 3 * x2 + 1) * p + (x3 - 2 * x2 + x) * h * slope(i, c)
    + (3 * x2 - 2 * x3) * v[i + 1][c] + (x3 - x2) * h * slope(i + 1, c));
  return isNumber ? r[0] : r;
}
function around(place, keys, t) {
  const [d, side, up] = curve(keys.map(([time, dist, s, u]) => [time, [Math.log(dist), s, u]]), t);
  const u = unit(place);
  const l = Math.atan2(u[1], u[0]) / DEG + side;
  const b = Math.asin(u[2]) / DEG + up;
  return { eye: sub(place, fromGalactic(l, b, Math.exp(d))), look: place };
}

const M7 = fromSky(268.45, -34.8, 276.2);

// Exact M7 flyby scene from the original film (t in [68, 88]).
function m7Camera(t) {
  return {
    ...around(M7, [[68, 90, -6, 4], [78, 24, 6, -4], [88, 13, 42, -16]], t),
    fov: 52,
    ev: 5.3,
    nodust: 0,
  };
}

function viewText({ eye, look, fov = 52, ev = 5.3, nlim = "auto", nodust = 0, blur = 0, mblur = 0, glare = 0.6, haze = 3.5, extra = "" }) {
  const back = sub(eye, look), d = norm(back), pitch = Math.asin(back[2] / d), yaw = Math.atan2(-back[1], -back[0]);
  const f = v => v.toFixed(7);
  return `mode=3d tx=${f(look[0])} ty=${f(look[1])} tz=${f(look[2])} dist=${f(d)} yaw=${yaw.toFixed(9)} pitch=${pitch.toFixed(9)} fov=${fov} ev=${f(ev)} nlim=${nlim} nodust=${nodust} lines=0 viz=hdr fade=0 glow=round glare=${glare} blur=${blur} mblur=${mblur} res=1 menus=0 miss=off end=0 haze=${haze} slice=0 focus=0 dr4d=1 ${extra}`;
}

window.bench.renderSequence = async ({ width, height, from, to, fps, blur = 0, mblur = 0, nlim = "auto", glare = 0.6, evOffset = 0, evScaleHeight = true, extra = "" }) => {
  const canvas = new OffscreenCanvas(width, height);
  const ctx = canvas.getContext("2d", { willReadFrequently: true, alpha: false });
  const brighter = evScaleHeight ? 2 * Math.log2(height / 1080) : 0;
  const nFrames = Math.round((to - from) * fps);
  let late = 0, sumDrawn = 0;

  // Warm up dust haze first (same as tools/film/page-4k.js).
  const c0 = m7Camera(from);
  await window.bench.shoot(viewText({ ...c0, ev: c0.ev + brighter + evOffset, nlim, blur, mblur: 0, glare, extra }), null, () => {});

  for (let i = 0; i < nFrames; i++) {
    const t = from + i / fps;
    const tPrev = t - 1 / fps;
    const c = m7Camera(t);
    const cPrev = m7Camera(tPrev);
    const view = viewText({ ...c, ev: c.ev + brighter + evOffset, nlim, blur, mblur, glare, extra });
    const prevView = mblur > 0 ? viewText({ ...cPrev, ev: cPrev.ev + brighter + evOffset, nlim, blur, mblur, glare, extra }) : null;

    const shot = await window.bench.shoot(view, prevView, map => {
      ctx.drawImage(map, 0, 0, width, height);
      return ctx.getImageData(0, 0, width, height);
    });
    if (shot.late) late++;
    sumDrawn += shot.stats.drawn ?? 0;

    // Stream raw RGBA frame to Node -> lossless FFmpeg pipe.
    const res = await fetch(`/frame/${i}`, {
      method: "POST",
      body: shot.result.data.buffer,
    });
    if (!res.ok) throw new Error(`POST /frame/${i} failed: ${res.status}`);
  }
  return { nFrames, late, avgDrawn: Math.round(sumDrawn / Math.max(1, nFrames)), evUsed: +(5.3 + brighter + evOffset).toFixed(3) };
};
