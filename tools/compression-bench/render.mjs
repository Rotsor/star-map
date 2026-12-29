// Renders a lossless reference clip of a short fragment of the Milky Way film (M7 + Galactic Center flyby)
// using headless Chrome WebGPU, piping raw RGBA frames straight to FFmpeg (lossless x264rgb).
//
// Usage:
//   node tools/compression-bench/render.mjs --web target/web --stars D:/dr4-cache/r2/gaia-dr4 \
//     --ffmpeg <path> --out <file.mkv> --height 1440 --fps 60 --from 78 --to 81 \
//     [--blur 0] [--mblur 0] [--nlim auto] [--glare 0.6] [--ev-offset 0] [--no-ev-scale] [--extra ""]
import { spawn } from "node:child_process";
import { createReadStream, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, extname, join, normalize } from "node:path";

const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const i = argv.indexOf(name);
  return i >= 0 ? argv[i + 1] : fallback;
};
const flag = name => argv.includes(name);

const web = arg("--web", "target/web");
const stars = arg("--stars", "D:/dr4-cache/r2/gaia-dr4");
const ffmpeg = arg("--ffmpeg", "ffmpeg");
const out = arg("--out");
if (!out) throw new Error("--out is required");
const height = +arg("--height", "1440");
const width = Math.round(height * 16 / 9);
const fps = +arg("--fps", "60");
const from = +arg("--from", "78");
const to = +arg("--to", "81");
const blur = +arg("--blur", "0");
const mblur = +arg("--mblur", "0");
const nlim = arg("--nlim", "auto");
const glare = +arg("--glare", "0.6");
const evOffset = +arg("--ev-offset", "0");
const evScaleHeight = !flag("--no-ev-scale");
const extra = arg("--extra", "");

mkdirSync(dirname(out), { recursive: true });

const types = {
  ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript",
  ".json": "application/json", ".wasm": "application/wasm", ".gz": "application/gzip",
};
const here = import.meta.dirname;
const sleep = ms => new Promise(r => setTimeout(r, ms));

// Start FFmpeg receiver for lossless RGB24 MKV (bit-exact ground truth, fast seek/read).
const ff = spawn(ffmpeg, [
  "-y", "-hide_banner", "-loglevel", "error",
  "-f", "rawvideo", "-pix_fmt", "rgba", "-s", `${width}x${height}`, "-r", String(fps), "-i", "pipe:0",
  "-c:v", "libx264rgb", "-crf", "0", "-preset", "superfast",
  out,
], { stdio: ["pipe", "inherit", "inherit"] });
const ffDone = new Promise((resolve, reject) => {
  ff.on("error", reject);
  ff.on("close", code => code === 0 ? resolve() : reject(new Error(`ffmpeg exited with code ${code}`)));
});

let receivedFrames = 0;
const expectedBytes = width * height * 4;
const server = createServer((q, r) => {
  const url = new URL(q.url, "http://x");
  const path = normalize(decodeURIComponent(url.pathname)).replaceAll("\\", "/");
  if (path.startsWith("/frame/")) {
    const chunks = [];
    q.on("data", d => chunks.push(d));
    q.on("end", () => {
      const buf = Buffer.concat(chunks);
      if (buf.length !== expectedBytes) {
        r.writeHead(400).end(`expected ${expectedBytes} bytes, got ${buf.length}`);
        return;
      }
      receivedFrames++;
      const ok = ff.stdin.write(buf);
      if (ok) {
        r.writeHead(200).end();
      } else {
        ff.stdin.once("drain", () => r.writeHead(200).end());
      }
    });
    return;
  }
  if (path === "/") {
    const page = readFileSync(join(web, "index.html"), "utf8")
      .replace("<head>", `<head><script src="/bench/bench-page.js"></script>`);
    r.writeHead(200, { "Content-Type": "text/html" }).end(page);
    return;
  }
  const file = path.startsWith("/gaia-dr4/")
    ? join(stars, path.slice(10))
    : path.startsWith("/bench/")
      ? join(here, path.slice(7))
      : join(web, path);
  let size;
  try {
    const s = statSync(file);
    if (!s.isFile() || path.includes("..")) throw 0;
    size = s.size;
  } catch {
    r.writeHead(404).end();
    return;
  }
  const m = /^bytes=(\d+)-(\d*)$/.exec(q.headers.range ?? "");
  const start = m ? +m[1] : 0;
  const end = m?.[2] ? Math.min(+m[2], size - 1) : size - 1;
  r.writeHead(m ? 206 : 200, {
    "Content-Type": types[extname(file)] ?? "application/octet-stream",
    "Accept-Ranges": "bytes",
    "Content-Length": end - start + 1,
    ...(m && { "Content-Range": `bytes ${start}-${end}/${size}` }),
  });
  createReadStream(file, { start, end }).pipe(r);
});

await new Promise(done => server.listen(0, "127.0.0.1", done));
const port = server.address().port;

const chrome = [
  "C:/Program Files/Google/Chrome/Application/chrome.exe",
  "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe",
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome",
].find(existsSync);
if (!chrome) throw new Error("Chrome not found");

const profile = mkdtempSync(join(tmpdir(), "star-bench-"));
const child = spawn(chrome, [
  "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`,
  "--no-first-run", "--disable-extensions", "--autoplay-policy=no-user-gesture-required",
  "--disable-background-timer-throttling", "--disable-renderer-backgrounding",
  `--window-size=${width},${height}`, "about:blank",
], { stdio: "ignore" });

const started = performance.now();
try {
  let page;
  const portFile = join(profile, "DevToolsActivePort");
  for (let i = 0; i < 100 && !page; i++) {
    await sleep(100);
    try {
      const p = readFileSync(portFile, "utf8").split("\n")[0];
      page = (await (await fetch(`http://127.0.0.1:${p}/json`)).json()).find(x => x.type === "page");
    } catch {}
  }
  if (!page) throw new Error("Failed to connect to headless Chrome");
  const socket = new WebSocket(page.webSocketDebuggerUrl);
  const waiting = new Map();
  let seq = 0;
  await new Promise(r => socket.onopen = r);
  const send = (method, params = {}) => new Promise((done, failed) => {
    waiting.set(++seq, d => d.error ? failed(new Error(d.error.message)) : done(d.result));
    socket.send(JSON.stringify({ id: seq, method, params }));
  });
  socket.onclose = () => { for (const f of waiting.values()) f({ error: { message: "Chrome closed" } }); };
  socket.onmessage = m => {
    const d = JSON.parse(m.data);
    if (d.id) { waiting.get(d.id)?.(d); waiting.delete(d.id); }
    else if (d.method === "Runtime.exceptionThrown") console.error("page:", d.params.exceptionDetails.exception?.description ?? d.params.exceptionDetails.text);
    else if (d.method === "Runtime.consoleAPICalled" && ["error", "warn"].includes(d.params.type)) console.error("page:", ...d.params.args.map(a => a.value ?? a.description));
  };
  await send("Runtime.enable");
  await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
  await send("Page.navigate", { url: `http://localhost:${port}/?film` });
  const run = async expression => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  };
  for (let i = 0; i < 300 && !await run("!!window.starMapStats && !!window.bench"); i++) await sleep(100);
  const params = { width, height, from, to, fps, blur, mblur, nlim, glare, evOffset, evScaleHeight, extra };
  const result = await run(`window.bench.renderSequence(${JSON.stringify(params)})`);
  await Promise.race([send("Browser.close").catch(() => {}), sleep(2000)]);
  ff.stdin.end();
  await ffDone;
  server.closeAllConnections();
  server.close();
  const elapsed = ((performance.now() - started) / 1000).toFixed(1);
  console.log(JSON.stringify({ out, width, height, fps, blur, mblur, nlim, glare, evOffset, evScaleHeight, elapsed_s: +elapsed, ...result }));
} finally {
  try { ff.stdin.end(); } catch {}
  child.kill();
  await sleep(300);
  try { rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }); } catch {}
}
