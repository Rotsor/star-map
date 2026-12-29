// Runs in the star-map page before startup. Renders 4K film frames with optimized PSF (`blur`),
// analytic motion blur (`mblur` via `starMapPrevView`), and scene-matched `nlim`, then streams
// raw RGBA frames to the Node host for near-lossless FFmpeg encoding.
{
  const ask = requestAnimationFrame.bind(window), after = new Set();
  // A WebGPU canvas can only be read right after it was drawn, in the same animation frame.
  window.requestAnimationFrame = f => ask(t => { f(t); for (const look of [...after]) look(); });
  let views = 0;
  const film = window.film = {
    slow: 0,
    shoot(view, prevView, draw, seconds = 90) {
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
          if (late) film.slow++;
          try { done({ late, stats: s, result: draw(document.getElementById("map")) }); } catch (e) { failed(e); }
        };
        after.add(look);
      });
    },
  };
}

// Hard scene cuts in scenes.mjs (t=151 has in:0 continuous camera, so it is NOT a hard cut).
const HARD_CUTS = [0, 15, 41, 68, 88, 108, 134];
const crossesHardCut = (tPrev, t) => t <= 0 || HARD_CUTS.some(cut => tPrev < cut && cut <= t);

window.film.renderPart = async (partId, from, to, { width, height, fps, blur, mblur, nlimMode }) => {
  const m = { ...await import("/film/sky.mjs"), ...await import("/film/scenes.mjs") };
  const canvas = new OffscreenCanvas(width, height);
  const g = canvas.getContext("2d", { alpha: false, willReadFrequently: true });
  const brighter = 2 * Math.log2(height / 1080);
  const more = `blur=${blur} mblur=${mblur}`;
  const nlimFor = c => nlimMode === "scene-auto" ? (6.5 + c.ev * 0.752575).toFixed(3) : nlimMode;

  // The haze without dust never loads if the page starts right away without dust.
  if (!film.isWarm) {
    const c0 = m.at(0);
    await film.shoot(m.viewText({ ...c0, ev: c0.ev + brighter, nlim: nlimFor(c0), nodust: 0, more: `blur=${blur} mblur=0` }), null, () => {});
    film.isWarm = true;
  }

  const AT_ONCE = 8;
  let late = 0;
  let pendingPost = Promise.resolve();

  for (let first = from; first < to; first += AT_ONCE) {
    const count = Math.min(AT_ONCE, to - first);
    const items = Array.from({ length: count }, (_, k) => {
      const i = first + k, t = i / fps, tPrev = (i - 1) / fps;
      return { i, t, tPrev, c: m.at(t), cPrev: crossesHardCut(tPrev, t) ? null : m.at(tPrev) };
    });

    // Render all `nodust=0` layers first, then `nodust=1`, so haze only switches once per batch.
    for (const nodust of [0, 1]) {
      for (const item of items) {
        const swept = item.c.nodust ?? 0;
        if (nodust ? swept <= 0 : swept >= 1) continue;
        const view = m.viewText({ ...item.c, ev: item.c.ev + brighter, nlim: nlimFor(item.c), nodust, more });
        const prevView = (mblur > 0 && item.cPrev)
          ? m.viewText({ ...item.cPrev, ev: item.cPrev.ev + brighter, nlim: nlimFor(item.cPrev), nodust, more })
          : null;
        const shot = await film.shoot(view, prevView, map => createImageBitmap(map));
        item[nodust ? "without" : "with"] = await shot.result;
        if (shot.late) late++;
      }
    }

    for (const item of items) {
      const x = Math.round((item.c.nodust ?? 0) * width);
      if (item.with) { g.drawImage(item.with, x, 0, width - x, height, x, 0, width - x, height); item.with.close(); }
      if (item.without && x > 0) { g.drawImage(item.without, 0, 0, x, height, 0, 0, x, height); }
      item.without?.close();
      g.setTransform(height / 1080, 0, 0, height / 1080, 0, 0);
      m.write(g, item.t);
      g.setTransform(1, 0, 0, 1, 0, 0);

      const rgba = g.getImageData(0, 0, width, height).data.buffer;
      await pendingPost;
      pendingPost = fetch(`/put/${partId}?f=${item.i}`, { method: "POST", body: rgba }).then(r => {
        if (!r.ok) throw new Error(`POST /put/${partId}?f=${item.i} failed: ${r.status}`);
      });
    }
  }
  await pendingPost;
  return { frames: to - from, late };
};
