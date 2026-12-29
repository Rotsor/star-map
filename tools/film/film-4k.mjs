// Renders the full 3-minute Milky Way film in 4K (or any height) using parallel Chrome WebGPU browsers
// piped into FFmpeg (near-lossless CRF 14 H.264 with dark-scene AQ), then concatenates and muxes audio.
//
// Usage:
//   node tools/film/film-4k.mjs --web target/web --stars D:/dr4-cache/r2/gaia-dr4 \
//     --audio-from <original.mp4> --ffmpeg <ffmpeg.exe> --out target/film/milky-way-4k60-optimized.mp4 \
//     [--height 2160] [--fps 60] [--blur 2.0] [--mblur 0.5] [--nlim scene-auto] [--crf 14] [--browsers 3]
//     [--from 0] [--to 180]
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, statSync, unlinkSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { browse, serve } from "./browser.mjs";
import { LENGTH } from "./scenes.mjs";

const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const i = argv.indexOf(name);
  return i >= 0 ? argv[i + 1] : fallback;
};

const web = resolve(arg("--web", "target/web"));
const stars = resolve(arg("--stars", "D:/dr4-cache/r2/gaia-dr4"));
const audioFrom = arg("--audio-from", "");
const ffmpeg = arg("--ffmpeg", "ffmpeg");
const out = resolve(arg("--out", "target/film/milky-way-4k60-optimized.mp4"));
const height = +arg("--height", "2160");
const width = Math.round(height * 16 / 9);
const fps = +arg("--fps", "60");
const blur = +arg("--blur", "2.0");
const mblur = +arg("--mblur", "0.5");
const nlimMode = arg("--nlim", "scene-auto");
const crf = +arg("--crf", "14");
const browsers = +arg("--browsers", "3");
const fromSec = +arg("--from", "0");
const toSec = +arg("--to", String(LENGTH));

const here = import.meta.dirname;
// Finished parts are used again, but not those of other settings or another build of the page.
const build = createHash("sha256").update(readFileSync(join(web, "index.html"))).update(readFileSync(join(here, "page-4k.js"))).update(readFileSync(join(here, "scenes.mjs"))).digest("hex").slice(0, 8);
const partsDir = join(dirname(out), `parts-${height}p${fps}-b${blur}-m${mblur}-${nlimMode}-crf${crf}-${build}`);
mkdirSync(partsDir, { recursive: true });
mkdirSync(dirname(out), { recursive: true });

// Split the film into ~10-17s segments aligned with scene cuts for load balancing & resumability.
const BOUNDARIES = [0, 15, 28, 41, 55, 68, 78, 88, 98, 108, 121, 134, 151, 166, LENGTH];
const firstFrame = Math.round(fromSec * fps);
const endFrame = Math.round(toSec * fps);
const cuts = [firstFrame, ...BOUNDARIES.map(t => Math.round(t * fps)).filter(i => i > firstFrame && i < endFrame), endFrame];
const parts = [];
for (let k = 1; k < cuts.length; k++) {
  const a = cuts[k - 1], b = cuts[k];
  const id = `part-${String(a).padStart(5, "0")}-${String(b).padStart(5, "0")}`;
  parts.push({ id, a, b, file: join(partsDir, `${id}.mp4`), tmp: join(partsDir, `${id}.tmp.mp4`) });
}

const pipes = new Map();
const server = await serve(web, stars, { "page.js": join(here, "page-4k.js") }, async (name, data) => {
  const proc = pipes.get(name);
  if (!proc) throw new Error(`No FFmpeg pipe for ${name}`);
  if (!proc.stdin.write(data)) {
    await new Promise(resolveDrain => proc.stdin.once("drain", resolveDrain));
  }
});

function startPartEncoder(part) {
  if (existsSync(part.tmp)) unlinkSync(part.tmp);
  const proc = spawn(ffmpeg, [
    "-y", "-hide_banner", "-loglevel", "error",
    "-f", "rawvideo", "-pix_fmt", "rgba", "-s", `${width}x${height}`, "-r", String(fps), "-i", "pipe:0",
    "-vf", "scale=out_color_matrix=bt709:out_range=tv",
    "-c:v", "libx264", "-profile:v", "high", "-preset", "veryfast", "-crf", String(crf),
    "-x264-params", "aq-mode=3:keyint=300:min-keyint=60:colorprim=bt709:transfer=bt709:colormatrix=bt709",
    "-threads", "4",
    "-pix_fmt", "yuv420p",
    "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
    part.tmp,
  ], { stdio: ["pipe", "inherit", "inherit"] });
  const done = new Promise((res, rej) => {
    proc.on("error", rej);
    proc.on("close", code => code === 0 ? res() : rej(new Error(`ffmpeg ${part.id} exited ${code}`)));
  });
  pipes.set(part.id, proc);
  return { proc, done };
}

// Heaviest scenes (end of film, clusters, dust wipe) first for better multi-browser balance.
const pending = parts.filter(p => !(existsSync(p.file) && statSync(p.file).size > 50_000));
const skippedFrames = parts.filter(p => !pending.includes(p)).reduce((s, p) => s + (p.b - p.a), 0);
const totalFrames = endFrame - firstFrame;
const queue = pending.toReversed()[Symbol.iterator]();
const started = performance.now();
let doneFrames = skippedFrames;
let totalLate = 0;

console.log(`Rendering ${width}x${height} @ ${fps}fps | blur=${blur} mblur=${mblur} nlim=${nlimMode} crf=${crf}`);
console.log(`Parts: ${parts.length} total, ${pending.length} to render (${skippedFrames}/${totalFrames} frames cached), ${browsers} browsers`);

if (pending.length > 0) {
  await Promise.all(Array.from({ length: Math.min(browsers, pending.length) }, (_, k) =>
    browse(server.port, width, height, async run => {
      for (const part of queue) {
        const t0 = performance.now();
        const { proc, done } = startPartEncoder(part);
        try {
          const r = await run(`film.renderPart(${JSON.stringify(part.id)}, ${part.a}, ${part.b}, ${JSON.stringify({ width, height, fps, blur, mblur, nlimMode })})`);
          totalLate += r.late;
          proc.stdin.end();
          await done;
          pipes.delete(part.id);
          renameSync(part.tmp, part.file);
          doneFrames += (part.b - part.a);
          const partS = ((performance.now() - t0) / 1000).toFixed(1);
          const elapsedS = (performance.now() - started) / 1000;
          const renderedSoFar = doneFrames - skippedFrames;
          const fpsEff = renderedSoFar / Math.max(0.1, elapsedS);
          const etaMin = ((totalFrames - doneFrames) / Math.max(0.1, fpsEff) / 60).toFixed(1);
          const mb = (statSync(part.file).size / 1e6).toFixed(1);
          console.log(`[B${k}] ${part.id} done in ${partS}s (${mb} MB, late=${r.late}) | total ${doneFrames}/${totalFrames} (${(100 * doneFrames / totalFrames).toFixed(1)}%) | eff ${fpsEff.toFixed(2)} fps | ETA ${etaMin} min`);
        } catch (err) {
          try { proc.stdin.end(); } catch {}
          pipes.delete(part.id);
          throw err;
        }
      }
    })
  ));
}
server.close();

// Concatenate all parts losslessly and mux exact original audio stream + credits metadata.
const listFile = join(partsDir, "concat.txt");
writeFileSync(listFile, parts.map(p => `file '${p.file.replaceAll("\\", "/")}'`).join("\n") + "\n");

const muxArgs = [
  "-y", "-hide_banner", "-loglevel", "warning",
  "-f", "concat", "-safe", "0", "-i", listFile,
];
if (audioFrom && existsSync(resolve(audioFrom))) {
  if (fromSec > 0 || toSec < LENGTH) {
    muxArgs.push("-ss", String(fromSec), "-t", String(toSec - fromSec));
  }
  muxArgs.push("-i", resolve(audioFrom), "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy", "-c:a", "copy", "-shortest");
} else {
  muxArgs.push("-c:v", "copy");
}
muxArgs.push(
  "-metadata", "title=A Flight Through the Milky Way (4K60)",
  "-metadata", "comment=Made with https://starmapexplorer.com/. Stars: ESA/Gaia/DPAC and Hipparcos, CC BY-NC 3.0 IGO. Music: Infinite Perspective by Kevin MacLeod (incompetech.com), CC BY 4.0.",
  "-movflags", "+faststart",
  out,
);

await new Promise((res, rej) => {
  const p = spawn(ffmpeg, muxArgs, { stdio: "inherit" });
  p.on("error", rej);
  p.on("close", code => code === 0 ? res() : rej(new Error(`ffmpeg concat/mux exited ${code}`)));
});

const totalS = ((performance.now() - started) / 1000).toFixed(1);
const outMB = (statSync(out).size / 1e6).toFixed(1);
const avgMbps = (statSync(out).size * 8 / ((toSec - fromSec) * 1e6)).toFixed(1);
console.log(`FINISHED ${out}: ${outMB} MB (${avgMbps} Mbps), ${totalFrames} frames, ${totalLate} late, ${totalS}s`);
