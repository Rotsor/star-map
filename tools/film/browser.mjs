// Opens the film version of the star map in Chrome, and lets scripts talk to it.
import { spawn } from "node:child_process";
import { createReadStream, existsSync, mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, normalize } from "node:path";

const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".json": "application/json", ".wasm": "application/wasm", ".mp3": "audio/mpeg" };
const here = import.meta.dirname;
const sleep = ms => new Promise(r => setTimeout(r, ms));

/// Serves the page `web` with `page.js` added to it, the star files, and `extra` files by name. What the page sends
/// to `/put/<name>` goes to `put`.
export async function serve(web, stars, extra = {}, put = () => {}) {
  const server = createServer((q, r) => {
    const url = new URL(q.url, "http://x"), path = normalize(decodeURIComponent(url.pathname)).replaceAll("\\", "/");
    if (path.startsWith("/put/")) {
      const parts = []; q.on("data", d => parts.push(d));
      return q.on("end", async () => { await put(path.slice(5), Buffer.concat(parts), url.searchParams); r.writeHead(200).end(); });
    }
    if (path === "/") {
      const page = readFileSync(join(web, "index.html"), "utf8").replace("<head>", `<head><script src="/film/page.js"></script>`);
      return r.writeHead(200, { "Content-Type": "text/html" }).end(page);
    }
    const file = path.startsWith("/gaia-dr4/") ? join(stars, path.slice(10)) : path.startsWith("/film/") ? extra[path.slice(6)] ?? join(here, path.slice(6)) : join(web, path);
    let size; try { const s = statSync(file); if (!s.isFile() || path.includes("..")) throw 0; size = s.size; } catch { return r.writeHead(404).end(); }
    const m = /^bytes=(\d+)-(\d*)$/.exec(q.headers.range ?? "");
    const start = m ? +m[1] : 0, end = m?.[2] ? Math.min(+m[2], size - 1) : size - 1;
    r.writeHead(m ? 206 : 200, { "Content-Type": types[extname(file)] ?? "application/octet-stream", "Accept-Ranges": "bytes", "Content-Length": end - start + 1, ...(m && { "Content-Range": `bytes ${start}-${end}/${size}` }) });
    createReadStream(file, { start, end }).pipe(r);
  });
  await new Promise(done => server.listen(0, "127.0.0.1", done));
  return { port: server.address().port, close: () => { server.closeAllConnections(); server.close(); } };
}

const chrome = [process.env.CHROME ?? "", "C:/Program Files/Google/Chrome/Application/chrome.exe", "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/usr/bin/google-chrome"].find(existsSync);

/// Opens the page with a view of this size, and calls `work` with a function that runs code in it.
export async function browse(port, width, height, work) {
  if (!chrome) throw new Error("Google Chrome was not found. Set CHROME to the path of its program.");
  const profile = mkdtempSync(join(tmpdir(), "film-"));
  const child = spawn(chrome, ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run", "--disable-extensions", "--autoplay-policy=no-user-gesture-required", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", `--window-size=${width},${height}`, "about:blank"], { stdio: "ignore" });
  try {
    let page; const file = join(profile, "DevToolsActivePort");
    for (let i = 0; i < 100 && !page; i++) { await sleep(100); try { page = (await (await fetch(`http://127.0.0.1:${readFileSync(file, "utf8").split("\n")[0]}/json`)).json()).find(p => p.type === "page"); } catch {} }
    const socket = new WebSocket(page.webSocketDebuggerUrl), waiting = new Map(); let n = 0;
    await new Promise(r => socket.onopen = r);
    const send = (method, params = {}) => new Promise((done, failed) => { waiting.set(++n, d => d.error ? failed(new Error(d.error.message)) : done(d.result)); socket.send(JSON.stringify({ id: n, method, params })); });
    socket.onclose = () => { for (const f of waiting.values()) f({ error: { message: "Chrome has closed" } }); };
    socket.onmessage = m => {
      const d = JSON.parse(m.data);
      if (d.id) { waiting.get(d.id)?.(d); waiting.delete(d.id); }
      else if (d.method === "Runtime.exceptionThrown") console.error("page:", d.params.exceptionDetails.exception?.description ?? d.params.exceptionDetails.text);
      else if (d.method === "Runtime.consoleAPICalled" && ["error", "log"].includes(d.params.type)) console.error("page:", ...d.params.args.map(a => a.value ?? a.description));
    };
    await send("Runtime.enable");
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await send("Page.navigate", { url: `http://localhost:${port}/?film` });
    const run = async expression => {
      const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
      return r.result.value;
    };
    for (let i = 0; i < 300 && !await run("!!window.starMapStats && !!window.film"); i++) await sleep(100);
    const result = await work(run);
    await Promise.race([send("Browser.close").catch(() => {}), sleep(2000)]);
    return result;
  } finally { child.kill(); await sleep(300); try { rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }); } catch {} }
}
