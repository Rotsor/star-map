// Compares the web version or the desktop app with perfect frames, which have the light of every single star. See docs/dr4/perfect-frames.md.
//
// node tools/compare-frames.mjs APP STARS FRAMES [--views name,name] [--set "nlim=9&haze=4"] [--out FOLDER] [--data FOLDER]
//
// APP is the finished page (target/web) or the program of the desktop app, STARS the folder with `dust` and `nodust`, and FRAMES what
// `dr4-store perfect-frames` wrote. With --set cat=NAME, the page uses STARS/releases/NAME. It needs Node 24 or newer, and Chrome for the page. With --out, it writes pictures of the
// haze: that of the app, the perfect one, and four times the difference. --data is the data folder of the desktop app.
import { execFile, spawn } from "node:child_process";
import { createReadStream, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { promisify } from "node:util";
import { extname, join, normalize } from "node:path";
import { deflateSync, zstdDecompressSync, crc32 } from "node:zlib";

const [app, stars, frames, ...rest] = process.argv.slice(2);
if (!frames) { console.error(readFileSync(new URL(import.meta.url), "utf8").split("\n").slice(0, 9).join("\n")); process.exit(2); }
const option = (name, without) => rest.includes(name) ? rest[rest.indexOf(name) + 1] : without;
const wanted = option("--views")?.split(","), extra = option("--set", ""), out = option("--out"), data = option("--data", "data");
const isDesktop = statSync(app).isFile();
const BROWSERS = 3, WAIT_S = 60;
// Differences are taken after a blur by each of these sizes in points, and count in proportion to the size. The grain of
// single stars shrinks about as fast as the blur grows, so it counts the same everywhere, but wrong light does not shrink.
const SIZES = [8, 32, 128], weight = size => size / SIZES[0];
// Largest differences that are allowed: of all sizes together, of a spot in levels of 0 to 255 for a blur by 32 points
// (less for 128), and of the total light.
const MOST = { score: 6, spot: 12, light: 0.03 };
// Points at the edges where spots are left out, because half of what they are blurred with is not in the picture.
const BORDER = 32;
const list = JSON.parse(readFileSync(new URL("../prototypes/dr4-store/perfect-frames.json", import.meta.url), "utf8"));
const views = list.filter(v => !wanted || wanted.includes(v.name));
const settings = Object.fromEntries(new URLSearchParams(`nlim=8&haze=4&${extra}`));
const release = (settings.cat ?? "current") === "current" ? "" : `releases/${settings.cat}`;

// ------------------------------------------------------------------ The page

const types = { ".html": "text/html", ".js": "text/javascript", ".json": "application/json", ".wasm": "application/wasm" };
const server = createServer((q, r) => {
  const path = normalize(decodeURIComponent(new URL(q.url, "http://x").pathname)).replaceAll("\\", "/");
  const file = path.startsWith("/gaia-dr4/") ? join(stars, path.slice(10)) : join(app, path === "/" ? "index.html" : path);
  let size; try { const s = statSync(file); if (!s.isFile() || path.includes("..")) throw 0; size = s.size; } catch { return r.writeHead(404).end(); }
  const m = /^bytes=(\d+)-(\d*)$/.exec(q.headers.range ?? "");
  const start = m ? +m[1] : 0, end = m?.[2] ? Math.min(+m[2], size - 1) : size - 1;
  r.writeHead(m ? 206 : 200, { "Content-Type": types[extname(file)] ?? "application/octet-stream", "Accept-Ranges": "bytes", "Content-Length": end - start + 1, ...(m && { "Content-Range": `bytes ${start}-${end}/${size}` }) });
  createReadStream(file, { start, end }).pipe(r);
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
const port = server.address().port;

// Runs in the page. Returns the light in cells of 4 points, without the exposure, once all is loaded.
async function readLight(ev, seconds) {
  const wait = ms => new Promise(r => setTimeout(r, ms)), stats = () => JSON.parse(window.starMapStats ?? "{}");
  const poke = () => document.querySelector("canvas")?.dispatchEvent(new MouseEvent("mousemove", { clientX: 1430 + Math.random() * 5, clientY: 5, bubbles: true }));
  const until = performance.now() + seconds * 1000;
  let calm = 0;
  while (calm < 10 && performance.now() < until) {
    poke(); await wait(60);
    const s = stats(), left = s.haze_unloaded ?? [1, 0];
    calm = s.open && !s.queue && !s.missing && !s.jobs && s.haze_pieces > 0 && left[0] + left[1] === 0 ? calm + 1 : 0;
  }
  const s = stats(), half = new Float32Array(65536).map((_, h) => { const e = h >> 10 & 31, m = h & 1023; return (h >> 15 ? -1 : 1) * (e ? 2 ** (e - 15) * (1 + m / 1024) : 2 ** -24 * m); });
  const image = async (ask, answer) => {
    window[answer] = null; window[ask] = true;
    for (let i = 0; i < 60 && !window[answer]; i++) { poke(); await wait(50); }
    if (!window[answer]) return null;
    const [width, row, data] = window[answer];
    return { width, height: data.length / row, step: row / 2, data: new Uint16Array(data.buffer, data.byteOffset, data.length / 2) };
  };
  const W = 360, H = 225, cells = (i, cell, margin, scale) => {
    const to = new Float32Array(W * H * 3);
    for (let y = 0; y < H * 4 / Math.min(cell, 4); y++) for (let x = 0; x < W * 4 / Math.min(cell, 4); x++) {
      // Cells of the haze can be larger than these.
      const n = Math.max(cell / 4, 1), at = (Math.floor(y / n) + margin) * i.step + (Math.floor(x / n) + margin) * 4, k = Math.min(cell, 4) / 4;
      const a = (Math.floor(y * k) * W + Math.floor(x * k)) * 3;
      for (let c = 0; c < 3; c++) to[a + c] += half[i.data[at + c]] * scale / (n * n);
    }
    let text = ""; const bytes = new Uint8Array(to.buffer); for (let k = 0; k < bytes.length; k += 32768) text += String.fromCharCode(...bytes.subarray(k, k + 32768));
    return btoa(text);
  };
  const dots = await image("starMapReadDots", "starMapDots"), haze = await image("starMapReadHaze", "starMapHaze");
  const cell = s.haze_quality < 1.5 ? 8 : s.haze_quality < 3.5 ? 4 : 2;
  if (!haze || haze.width !== 1440 / cell + 4) return JSON.stringify({ problem: `the view has the wrong size: ${haze?.width} cells of ${cell}` });
  return JSON.stringify({ complete: calm >= 10, loaded: s.loaded, drawn: s.drawn, mb: s.downloaded / 1e6, fits: s.haze_fits, dots: dots && cells(dots, 1, 0, 2 ** -ev), haze: cells(haze, cell, 2, cell * cell / 512) });
}

const chrome = ["C:/Program Files/Google/Chrome/Application/chrome.exe", "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/usr/bin/google-chrome"].find(existsSync);
async function browse(url, work) {
  const profile = mkdtempSync(join(tmpdir(), "frames-")), sleep = ms => new Promise(r => setTimeout(r, ms));
  const child = spawn(chrome, ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run", "--disable-extensions", "--window-size=1440,926", "about:blank"], { stdio: "ignore" });
  try {
    let page; const file = join(profile, "DevToolsActivePort");
    for (let i = 0; i < 100 && !page; i++) { await sleep(100); try { page = (await (await fetch(`http://127.0.0.1:${readFileSync(file, "utf8").split("\n")[0]}/json`)).json()).find(p => p.type === "page"); } catch {} }
    const socket = new WebSocket(page.webSocketDebuggerUrl), waiting = new Map(); let n = 0;
    await new Promise(r => socket.onopen = r);
    socket.onmessage = m => { const d = JSON.parse(m.data); waiting.get(d.id)?.(d); };
    const send = (method, params = {}) => new Promise((done, failed) => { waiting.set(++n, d => d.error ? failed(new Error(d.error.message)) : done(d.result)); socket.send(JSON.stringify({ id: n, method, params })); });
    await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 926, deviceScaleFactor: 1, mobile: false });
    await send("Page.navigate", { url }); await sleep(4000);
    // Close the panel, so that the view has 1440 x 900 points.
    for (const type of ["mouseMoved", "mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, x: 35, y: 912, button: type === "mouseMoved" ? "none" : "left", clickCount: 1 });
    const r = await send("Runtime.evaluate", { expression: work, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    await Promise.race([send("Browser.close").catch(() => {}), sleep(2000)]);
    return JSON.parse(r.result.value);
  } finally { child.kill(); await sleep(300); try { rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }); } catch {} }
}

// ------------------------------------------------------------------ The desktop app

// The same as `readLight`, for each of these. One app goes to all views, so this also tests the way from one to the next.
async function askDesktop(links) {
  const folder = mkdtempSync(join(tmpdir(), "frames-")), files = links.map((_, i) => join(folder, `${i}`));
  try {
    const texts = links.map(link => [...link].map(([key, value]) => `${key}=${value}`).join(" "));
    await promisify(execFile)(app, ["--haze-light", ...texts.flatMap((text, i) => [text, files[i]]), "--dr4-source", stars, "--data", data]);
    return files.map(file => {
      const all = readFileSync(file), end = all.indexOf(10), half = (all.length - end - 1) / 2;
      const [dots, haze] = [0, 1].map(i => all.subarray(end + 1 + i * half, end + 1 + (i + 1) * half).toString("base64"));
      return { ...JSON.parse(all.subarray(0, end)), dots, haze };
    });
  } catch (e) { throw new Error(e.stderr?.trim() || e.message); } finally { rmSync(folder, { recursive: true, force: true }); }
}

// ------------------------------------------------------------------ Comparing

const floats = bytes => new Float32Array(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.length));
function perfect(name, view, limit) {
  const head = JSON.parse(readFileSync(join(frames, `${name}.json`), "utf8")), [W, H] = head.cells, n = head.steps;
  if (head.view !== view) throw new Error("this view has changed, run dr4-store perfect-frames again");
  const { checksum } = JSON.parse(readFileSync(join(stars, release, name.endsWith("-nodust") ? "nodust" : "dust", "manifest.json"), "utf8"));
  if (head.stars !== checksum) throw new Error("these frames are of other star files, run dr4-store perfect-frames again");
  const light = floats(zstdDecompressSync(readFileSync(join(frames, `${name}.light.zst`))));
  const brighter = limit < head.first_limit ? 0 : (limit - head.first_limit) * 2 + 1;
  if (!Number.isInteger(brighter)) throw new Error("nlim has to be a multiple of 0.5");
  const dots = new Float32Array(W * H * 3), haze = new Float32Array(W * H * 3);
  for (let i = 0; i < W * H; i++) for (let s = 0; s < n; s++) for (let c = 0; c < 3; c++) (s < brighter ? dots : haze)[3 * i + c] += light[(i * n + s) * 3 + c];
  return { W, H, dots, haze };
}
function blur(a, W, H, sigma) {
  const reach = Math.ceil(3 * sigma), weights = Array.from({ length: 2 * reach + 1 }, (_, i) => Math.exp(-((i - reach) ** 2) / (2 * sigma * sigma)));
  const along = (from, n, m, step, other) => {
    const to = new Float32Array(from.length);
    for (let j = 0; j < m; j++) for (let i = 0; i < n; i++) { let sum = 0; const s = [0, 0, 0]; for (let k = Math.max(-reach, -i); k <= Math.min(reach, n - 1 - i); k++) { const w = weights[k + reach], at = (j * other + (i + k) * step) * 3; sum += w; s[0] += w * from[at]; s[1] += w * from[at + 1]; s[2] += w * from[at + 2]; } const at = (j * other + i * step) * 3; for (let c = 0; c < 3; c++) to[at + c] = s[c] / sum; }
    return to;
  };
  return along(along(a, W, H, 1, W), H, W, W, 1);
}
// About how it looks on screen, from 0 to 255. Not the tone curve of the app, so that changes of that do not matter.
const shown = (light, ev) => light.map(v => { const x = 1 - Math.exp(-Math.max(v, 0) / 16 * 2 ** ev); return 255 * (x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055); });
function differ(a, b, W, H, ev, points) {
  const [p, q] = [a, b].map(v => shown(blur(v, W, H, points / 4), ev)); let sum = 0, worst = 0, at = 0;
  const isInside = i => { const x = i % W, y = Math.floor(i / W); return Math.min(x, y, W - 1 - x, H - 1 - y) >= BORDER / 4; };
  p.forEach((v, i) => { const d = Math.abs(v - q[i]); sum += d * d; if (d > worst && isInside(Math.floor(i / 3))) { worst = d; at = Math.floor(i / 3); } });
  const color = v => [0, 1, 2].map(c => Math.round(v[3 * at + c])).join(",");
  return { mean: Math.sqrt(sum / p.length), worst, place: `${at % W * 4},${Math.floor(at / W) * 4}`, page: color(p), perfect: color(q) };
}
const total = a => { let s = 0; for (let i = 0; i < a.length; i += 3) s += 0.2126 * a[i] + 0.7152 * a[i + 1] + 0.0722 * a[i + 2]; return s; };
function picture(file, W, H, images) {
  const wide = W * images.length, raw = Buffer.alloc((wide * 3 + 1) * H);
  images.forEach((image, n) => { for (let y = 0; y < H; y++) for (let x = 0; x < W * 3; x++) raw[y * (wide * 3 + 1) + 1 + n * W * 3 + x] = Math.max(0, Math.min(255, image[y * W * 3 + x])); });
  const part = (name, data) => { const body = Buffer.concat([Buffer.from(name), data]), b = Buffer.alloc(body.length + 8); b.writeUInt32BE(data.length); body.copy(b, 4); b.writeUInt32BE(crc32(body), body.length + 4); return b; };
  const head = Buffer.alloc(13); head.writeUInt32BE(wide); head.writeUInt32BE(H, 4); head[8] = 8; head[9] = 2;
  writeFileSync(file, Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), part("IHDR", head), part("IDAT", deflateSync(raw)), part("IEND", Buffer.alloc(0))]));
}

if (out) mkdirSync(out, { recursive: true });
const limit = +settings.nlim, results = new Map(), next = views[Symbol.iterator]();
console.log(`${Object.entries(settings).map(s => s.join("=")).join(" ")}. Differences in levels of 0 to 255: on average, and of the worst spot, blurred by ${SIZES.join(", ")} points. The score counts coarse ones more.`);
const linkTo = view => new URLSearchParams({ mode: "3d", ...Object.fromEntries(new URLSearchParams(view)), viz: "hdr", fade: 0, glow: "round", glare: 0, blur: 0, tone: "1.00:0.00:0.00:1.00:1.00:1.00:0.55:0:1.00", dr4d: 1, slice: 0, focus: 0, ...settings });
const ofDesktop = isDesktop ? new Map((await askDesktop(views.map(v => linkTo(v.view)))).map((got, i) => [views[i].name, got])) : null;
await Promise.all(Array.from({ length: BROWSERS }, async () => {
  for (const { name, view } of next) {
    const ev = +new URLSearchParams(view).get("ev"), link = linkTo(view);
    let line;
    try {
      const got = ofDesktop?.get(name) ?? await browse(`http://localhost:${port}/?stats#${decodeURIComponent(link)}`, `(${readLight})(${ev}, ${WAIT_S})`);
      if (got.problem) throw new Error(got.problem);
      const best = perfect(name, view, limit), { W, H } = best, decode = text => floats(Buffer.from(text, "base64")), haze = decode(got.haze);
      if (+settings.fade) {
        // Stars are partly in both, so only the sum is known.
        const dots = decode(got.dots);
        haze.forEach((_, i) => { haze[i] += dots[i]; best.haze[i] += best.dots[i]; });
        got.dots = null;
      }
      const share = total(haze) / total(best.haze), parts = SIZES.map(size => differ(haze, best.haze, W, H, ev, size));
      const score = Math.hypot(...parts.map((p, i) => weight(SIZES[i]) * p.mean)), isOff = parts.some((p, i) => SIZES[i] >= 32 && p.worst > MOST.spot * 32 / SIZES[i]), wide = parts[1];
      const dots = got.dots && limit >= 2 ? total(decode(got.dots)) / total(best.dots) : NaN;
      const bad = !got.complete || score > MOST.score || isOff || Math.abs(share - 1) > MOST.light || Math.abs(dots - 1) > MOST.light;
      line = `${bad ? "BAD " : "ok  "} ${name.padEnd(19)} haze ${(100 * share).toFixed(1)}%, dots ${(100 * dots).toFixed(1)}% of the light | score ${score.toFixed(1)} | mean ${parts.map(p => p.mean.toFixed(2)).join(" ")} | worst ${parts.map(p => p.worst.toFixed(1)).join(" ")}, at 32 ${wide.place}: ${wide.page} instead of ${wide.perfect} | ${(got.loaded / 1e6).toFixed(2)} M stars, ${got.mb.toFixed(0)} MB${got.fits ? `, quality ${got.fits.toFixed(1)} fits` : ""}${got.complete ? "" : ", NOT COMPLETE"}`;
      if (out) { const [p, q] = [haze, best.haze].map(v => shown(blur(v, W, H, 2), ev)); picture(join(out, `${name}.png`), W, H, [p, q, p.map((v, i) => 128 + 4 * (v - q[i]))]); }
    } catch (e) { line = `BAD  ${name.padEnd(19)} ${e.message}`; }
    results.set(name, line); console.log(line);
  }
}));
const failed = [...results.values()].filter(l => l.startsWith("BAD")).length;
console.log(`${results.size - failed} of ${results.size} views are fine`);
server.close(); process.exit(failed ? 1 : 0);
