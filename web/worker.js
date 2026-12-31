// Downloads and unpacks stars, so that the page itself never has to wait. There are several of these workers.
//
// A job says which parts of which files it needs. Each part is kept in the browser by its key, as the
// server sends it, so a place seen before needs no download. `src/web/loader.rs` makes the jobs.

import init, { load_chunks, load_pages, load_haze, identify } from "./star-map.js";

// Parts of each kind to keep in one of its two stores, about 500 MB of stars and 150 MB of haze. When the one in
// use is full, the other one with the older parts is emptied and takes over.
const MAX_KEPT = { stars: 20000, haze: 25000 };

// Bytes to download for nothing if that saves a request. Pages of the haze are small and often close together.
const MAX_GAP = { haze: 16000 };

const NEW_FILES = "The server has other star files now. Please reload the page";

// Parts are kept under the address that they once had, so that they are still found when the files move.
const KEPT = new URL("../gaia-dr4/", location.href);

// The addresses of the folders with the two sets of files. `web/index.html` knows them.
let folders;
let ready;
let keep;
// Whether the server still has the star files that the page has the index of, for each `manifest.json`.
const checked = new Map();
const running = new Map();

onmessage = ({ data }) => {
  if (data.folders) {
    folders = data.folders;
  } else if (data.module) {
    ready = init({ module_or_path: data.module });
    keep = openStorage(`gaia-dr4-${data.version}`, data.tidy).catch(() => null);
  } else if (data.cancel !== undefined) {
    running.get(data.cancel)?.abort();
  } else {
    run(data);
  }
};

const result = request => new Promise((done, failed) => {
  request.onsuccess = () => done(request.result);
  request.onerror = () => failed(request.error);
});

// A database and not the browser's cache for requests, because that takes 2.5 ms for each part in Firefox, and
// Chrome cannot list one with 20,000 parts. It is missing in some private windows.
async function openStorage(name, tidy) {
  const request = indexedDB.open(name);
  request.onupgradeneeded = () => {
    for (const kind of Object.keys(MAX_KEPT)) {
      for (const i of [0, 1]) request.result.createObjectStore(kind + i);
    }
    request.result.createObjectStore("in-use");
  };
  const db = await result(request);
  // Another version of the page may want to delete it.
  db.onversionchange = () => db.close();
  const inUse = {};
  for (const kind of Object.keys(MAX_KEPT)) {
    inUse[kind] = await result(db.transaction("in-use").objectStore("in-use").get(kind)) ?? 0;
  }
  // Stars do not wait for this.
  if (tidy) tidyUp(db, name, inUse).catch(() => {});
  return { db, inUse };
}

async function tidyUp(db, name, inUse) {
  for (const [kind, most] of Object.entries(MAX_KEPT)) {
    const all = db.transaction([kind + 0, kind + 1, "in-use"], "readwrite");
    if (await result(all.objectStore(kind + inUse[kind]).count()) > most) {
      inUse[kind] = 1 - inUse[kind];
      all.objectStore(kind + inUse[kind]).clear();
      all.objectStore("in-use").put(inUse[kind], kind);
    }
  }
  // What earlier versions of the page kept.
  const isOld = other => other.startsWith("gaia-dr4-") && other !== name;
  for (const other of await indexedDB.databases?.() ?? []) {
    if (isOld(other.name)) indexedDB.deleteDatabase(other.name);
  }
  if (self.caches) {
    for (const other of await caches.keys()) {
      if (other.startsWith("gaia-dr4-")) await caches.delete(other);
    }
  }
}

// What is kept of these parts, and `undefined` for the others.
async function readKept({ db, inUse }, kind, keys) {
  const from = [inUse[kind], 1 - inUse[kind]].map(i => kind + i);
  const all = db.transaction(from);
  const [now, before] = await Promise.all(
    from.map(store => Promise.all(keys.map(key => result(all.objectStore(store).get(key))))));
  return now.map((data, i) => data ?? before[i]);
}

function writeKept({ db, inUse }, kind, parts) {
  const all = db.transaction(kind + inUse[kind], "readwrite", { durability: "relaxed" });
  // A full disk is no reason to stop.
  all.onabort = event => event.stopPropagation();
  for (const [key, data] of parts) all.objectStore(kind + inUse[kind]).put(data, key);
}

// With other files, the parts would be in other places. Asked once, at the same time as the first stars. Not
// needed for files in folders that are named after their contents.
function checkVersion(url, version) {
  if (/\/(haze|stars)-[0-9a-f]+\//.test(url)) return Promise.resolve();
  const manifest = new URL("manifest.json", url).href;
  if (!checked.has(manifest)) {
    checked.set(manifest, isStillThere(manifest, version).catch(e => {
      checked.delete(manifest);
      throw e;
    }));
  }
  return checked.get(manifest);
}

async function isStillThere(manifest, version) {
  const response = await fetch(manifest, { cache: "no-store" });
  if (!response.ok) throw new Error(`The server answered ${response.status} instead of sending stars`);
  if ((await response.json()).checksum !== version) {
    throw new Error(NEW_FILES);
  }
}

async function run({ id, kind, job, files, version, offline, held }) {
  const abort = new AbortController();
  running.set(id, abort);
  const report = { id, downloaded: 0 };
  try {
    await ready;
    let result;
    const work = { chunks: load_chunks, pages: load_pages, haze: load_haze, identify }[kind];
    const load = again =>
      Promise.all(files.map(parts =>
        parts && read(parts, version, abort.signal, offline, again, report, kind)));
    const data = held ? [held] : await load(false);
    try {
      result = work(job, ...data);
    } catch (e) {
      // What was kept may be damaged.
      if (held || offline || report.downloaded >= total(files)) throw e;
      data.splice(0, 2, ...await load(true));
      result = work(job, ...data);
    }
    const [header, stars] = result;
    // The page keeps them, because it often needs more pieces of them soon.
    const pages = kind === "haze" && !held ? data[0] : undefined;
    postMessage({ ...report, header, stars, pages }, [stars, pages].filter(Boolean).map(a => a.buffer));
  } catch (e) {
    postMessage({ ...report, error: abort.signal.aborted ? "" : String(e?.message ?? e), missing: !!e?.missing });
  } finally {
    running.delete(id);
  }
}

const total = files => files.flat().reduce((sum, part) => sum + (part ? part.bytes : 0), 0);

// The bytes of neighboring parts of a file, one after the other.
async function read(parts, version, signal, offline, again, report, kind) {
  const maxGap = MAX_GAP[kind] ?? 0;
  // Other versions of the stars are in `releases`, with the same folders inside.
  const address = url => url.startsWith("releases/") ? folders.all + url : url.replace(/^\w+\//, set => folders[set.slice(0, -1)]);
  parts = parts.map(part => ({ ...part, url: address(part.url), key: new URL(part.key, KEPT).href }));
  const store = kind === "haze" ? "haze" : "stars";
  const storage = await keep;
  let kept = [];
  if (storage && !again) kept = await readKept(storage, store, parts.map(part => part.key)).catch(() => []);
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.bytes, 0));
  let at = 0;
  const missing = [];
  parts.forEach((part, i) => {
    if (kept[i]?.length === part.bytes) {
      out.set(kept[i], at);
    } else {
      missing.push({ ...part, start: at });
    }
    at += part.bytes;
  });
  if (!missing.length) return out;
  if (offline) throw Object.assign(new Error("Downloads are paused"), { missing: true });
  missing.sort((a, b) => a.start - b.start);
  const runs = [];
  for (const part of missing) {
    const last = runs.at(-1);
    if (last && part.url === last.url && part.offset >= last.end && part.offset - last.end <= maxGap) {
      last.parts.push(part);
      last.end = part.offset + part.bytes;
    } else {
      runs.push({ url: part.url, start: part.offset, end: part.offset + part.bytes, parts: [part] });
    }
  }
  const isRightVersion = checkVersion(runs[0].url, version);
  // Reported below.
  isRightVersion.catch(() => {});
  const arrived = [];
  const downloads = await Promise.allSettled(runs.map(async run => {
    // The cache above keeps it. Browsers let requests for parts of a file in their own cache wait for each other.
    const response = await fetch(run.url, {
      headers: { Range: `bytes=${run.start}-${run.end - 1}` }, cache: "no-store", signal,
    });
    if (response.status !== 206) {
      await response.body?.cancel();
      if (response.status === 404) throw new Error(NEW_FILES);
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
      arrived.push([part.key, block.slice()]);
    }
  }));
  if (storage && arrived.length) {
    try {
      writeKept(storage, store, arrived);
    } catch {
      // It was closed for another version of the page.
    }
  }
  const failed = downloads.find(d => d.status === "rejected");
  if (failed) throw failed.reason;
  return out;
}
