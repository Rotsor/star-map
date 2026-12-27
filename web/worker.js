// Downloads and unpacks stars, so that the page itself never has to wait. There are several of these workers.
//
// A job says which parts of which files it needs. Each part is kept in the browser's cache by its key, as the
// server sends it, so a place seen before needs no download. `src/web/loader.rs` makes the jobs.

import init, { load_cubes, load_shell, identify } from "./star-map.js";

// Parts to keep, about 2 GB.
const MAX_KEPT = 25000;

let ready;
let cache;
// Which version of the star files this page was made for, and whether the server has it.
let version;
let checked;
const running = new Map();

onmessage = ({ data }) => {
  if (data.module) {
    ready = init({ module_or_path: data.module });
    version = data.version;
    cache = openCache(`gaia-dr4-${version}`, data.tidy);
  } else if (data.cancel !== undefined) {
    running.get(data.cancel)?.abort();
  } else {
    run(data);
  }
};

async function openCache(name, tidy) {
  // Missing on pages without encryption, and in some private windows.
  try {
    if (tidy) {
      for (const other of await caches.keys()) {
        // Stars of another version of the files.
        if (other.startsWith("gaia-dr4-") && other !== name) await caches.delete(other);
      }
    }
    const cache = await caches.open(name);
    if (tidy) {
      const keys = await cache.keys();
      if (keys.length > MAX_KEPT) {
        // The oldest ones come first.
        await Promise.all(keys.slice(0, keys.length - MAX_KEPT * 0.8).map(key => cache.delete(key)));
      }
    }
    return cache;
  } catch {
    return null;
  }
}

// With other files, the parts would be in other places. Asked once, at the same time as the first stars.
async function checkVersion(url) {
  const response = await fetch(new URL("manifest.json", url), { cache: "no-store" });
  if (!response.ok) throw new Error(`The server answered ${response.status} instead of sending stars`);
  if ((await response.json()).checksum !== version) {
    throw new Error("The server has other star files than this page was made for. Try to reload the page");
  }
}

async function run({ id, kind, job, files, file, offline }) {
  const abort = new AbortController();
  running.set(id, abort);
  const report = { id, downloaded: 0 };
  try {
    await ready;
    let result;
    if (kind === "shell") {
      result = load_shell(Number(job), new Uint8Array(file));
    } else {
      const work = kind === "cubes" ? load_cubes : identify;
      const load = again =>
        Promise.all(files.map(parts => parts && read(parts, abort.signal, offline, again, report)));
      const [render, detail] = await load(false);
      try {
        result = work(job, render, detail);
      } catch (e) {
        // What was kept may be damaged.
        if (offline || report.downloaded === total(files)) throw e;
        const [render, detail] = await load(true);
        result = work(job, render, detail);
      }
    }
    const [header, stars] = result;
    postMessage({ ...report, header, stars }, stars ? [stars.buffer] : []);
  } catch (e) {
    postMessage({ ...report, error: abort.signal.aborted ? "" : String(e?.message ?? e), missing: !!e?.missing });
  } finally {
    running.delete(id);
  }
}

const total = files => files.flat().reduce((sum, part) => sum + (part ? part.bytes : 0), 0);

// The bytes of neighboring parts of a file, one after the other.
async function read(parts, signal, offline, again, report) {
  const kept = await cache;
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.bytes, 0));
  let at = 0;
  const missing = [];
  await Promise.all(parts.map(async part => {
    const start = at;
    at += part.bytes;
    if (kept && !again) {
      const found = await kept.match(part.key);
      const data = found && new Uint8Array(await found.arrayBuffer());
      if (data?.length === part.bytes) {
        out.set(data, start);
        return;
      }
    }
    missing.push({ ...part, start });
  }));
  if (!missing.length) return out;
  if (offline) throw Object.assign(new Error("Downloads are paused"), { missing: true });
  missing.sort((a, b) => a.start - b.start);
  const runs = [];
  for (const part of missing) {
    const last = runs.at(-1);
    if (last && last.end === part.offset) {
      last.parts.push(part);
      last.end += part.bytes;
    } else {
      runs.push({ url: part.url, start: part.offset, end: part.offset + part.bytes, parts: [part] });
    }
  }
  checked ??= checkVersion(new URL(runs[0].url, location.href)).catch(e => {
    checked = undefined;
    throw e;
  });
  const isRightVersion = checked;
  // Reported below.
  isRightVersion.catch(() => {});
  await Promise.all(runs.map(async run => {
    // The cache above keeps it. Browsers let requests for parts of a file in their own cache wait for each other.
    const response = await fetch(run.url, {
      headers: { Range: `bytes=${run.start}-${run.end - 1}` }, cache: "no-store", signal,
    });
    if (response.status !== 206) {
      await response.body?.cancel();
      throw new Error(`The server answered ${response.status} instead of sending stars`);
    }
    const data = new Uint8Array(await response.arrayBuffer());
    if (data.length !== run.end - run.start) throw new Error("A download is cut off");
    report.downloaded += data.length;
    await isRightVersion;
    for (const part of run.parts) {
      const from = part.offset - run.start;
      const block = data.subarray(from, from + part.bytes);
      out.set(block, part.start);
      // A full disk is no reason to stop.
      kept?.put(part.key, new Response(block.slice())).catch(() => {});
    }
  }));
  return out;
}
