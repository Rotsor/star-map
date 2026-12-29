"""
Star-map YouTube compression experiment pipeline.

1. Renders a short 3s fragment of the Milky Way film (M7 + Galactic Center flyby, t=78..81s)
   across resolutions and rendering treatments via headless Chrome WebGPU (`render.mjs`).
2. Transcodes each variant through an emulated YouTube pipeline (2-pass VP9 constrained quality
   for 1080p/1440p/2160p @ 60 & 30fps, plus H.264 for 1080p60).
3. Computes objective star-focused compression metrics (star-masked PSNR, star survival by
   brightness tier, flux error, temporal flicker index, background ringing/ghosting, chroma
   error, and surviving distinct star count).
4. Saves a zoomed visual comparison contact sheet PNG and a JSON report.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import math
import os
import subprocess
import sys
import threading
import time
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont


def find_ffmpeg(explicit=None):
    if explicit and os.path.exists(explicit):
        return explicit
    try:
        import imageio_ffmpeg
        return imageio_ffmpeg.get_ffmpeg_exe()
    except ImportError:
        return "ffmpeg"


def run_cmd(cmd, cwd=None, quiet=False):
    t0 = time.perf_counter()
    res = subprocess.run(
        cmd,
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    dt = time.perf_counter() - t0
    if res.returncode != 0:
        raise RuntimeError(
            f"Command failed ({res.returncode}): {' '.join(map(str, cmd))}\n"
            f"STDOUT:\n{res.stdout[-2000:]}\nSTDERR:\n{res.stderr[-2000:]}"
        )
    if not quiet and res.stdout.strip():
        print("  ", res.stdout.strip().splitlines()[-1])
    return res.stdout, dt


def box_blur_2d(img: np.ndarray, r: int) -> np.ndarray:
    """Fast exact separable box blur of radius r (kernel 2r+1) using cumsum."""
    k = 2 * r + 1
    # Horizontal
    pad_x = np.pad(img, ((0, 0), (r + 1, r)), mode="edge")
    cs_x = np.cumsum(pad_x, axis=1, dtype=np.float64)
    hor = (cs_x[:, k:] - cs_x[:, :-k]) / k
    # Vertical
    pad_y = np.pad(hor, ((r + 1, r), (0, 0)), mode="edge")
    cs_y = np.cumsum(pad_y, axis=0, dtype=np.float64)
    ver = (cs_y[k:, :] - cs_y[:-k, :]) / k
    return ver.astype(np.float32)


def max_filter_3x3(img: np.ndarray) -> np.ndarray:
    p = np.pad(img, 1, mode="edge")
    out = p[1:-1, 1:-1].copy()
    for dy in (-1, 0, 1):
        for dx in (-1, 0, 1):
            if dy == 0 and dx == 0:
                continue
            np.maximum(out, p[1 + dy : p.shape[0] - 1 + dy, 1 + dx : p.shape[1] - 1 + dx], out=out)
    return out


def max_filter_5x5(img: np.ndarray) -> np.ndarray:
    return max_filter_3x3(max_filter_3x3(img))


def box_sum_5x5(img: np.ndarray) -> np.ndarray:
    return box_blur_2d(img, 2) * 25.0


def stream_frames(ffmpeg: str, video_path: Path, width: int, height: int, vf: str = None):
    """Yield RGB24 frames (H, W, 3) uint8 from a video file."""
    cmd = [ffmpeg, "-hide_banner", "-loglevel", "error", "-i", str(video_path)]
    if vf:
        cmd += ["-vf", vf]
    cmd += ["-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"]
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    frame_bytes = width * height * 3
    try:
        while True:
            buf = proc.stdout.read(frame_bytes)
            if len(buf) < frame_bytes:
                break
            yield np.frombuffer(buf, dtype=np.uint8).reshape((height, width, 3))
    finally:
        proc.stdout.close()
        stderr = proc.stderr.read().decode("utf-8", errors="replace")
        proc.wait()
        if proc.returncode not in (0, None) and stderr:
            raise RuntimeError(f"FFmpeg decode error on {video_path}: {stderr}")


def evaluate_videos(
    ffmpeg: str,
    ref_path: Path,
    comp_path: Path,
    width: int,
    height: int,
    ref_vf: str = None,
    comp_vf: str = None,
    sample_stride: int = 2,
    crop_frame_idx: int = None,
):
    """
    Compare compressed video against uncompressed reference on star-specific metrics.
    We evaluate every `sample_stride` pair of consecutive frames (t-1, t) across the clip
    (skipping the first 0.2s warmup and last 0.1s) for fast, exact temporal + spatial metrics.
    """
    ref_iter = stream_frames(ffmpeg, ref_path, width, height, vf=ref_vf)
    comp_iter = stream_frames(ffmpeg, comp_path, width, height, vf=comp_vf)

    # Accumulators
    star_sse = 0.0
    star_px_count = 0
    full_sse = 0.0
    full_px_count = 0

    bg_sse = 0.0
    bg_px_count = 0
    ghost_px_count = 0

    chroma_sse = 0.0
    chroma_px_count = 0

    temp_err_sse = 0.0
    temp_ref_ss = 0.0
    temp_px_count = 0

    # Per-tier star survival counters: [survived, total]
    tiers = {"faint": [0, 0], "mid": [0, 0], "bright": [0, 0], "all": [0, 0]}
    flux_rel_errs = []
    flux_ratios = []
    surviving_stars_counts = []
    ref_stars_counts = []
    peak_sharpness_vals = []

    prev_y_ref = None
    prev_y_comp = None
    prev_s_ref = None
    prev_s_comp = None

    saved_ref_frame = None
    saved_comp_frame = None

    border = 16
    frames_used = 0

    for idx, (f_ref, f_comp) in enumerate(zip(ref_iter, comp_iter)):
        if crop_frame_idx is not None and idx == crop_frame_idx:
            saved_ref_frame = f_ref.copy()
            saved_comp_frame = f_comp.copy()

        # Skip initial 6 frames (encoder ramp-up) so we measure steady-state motion
        if idx < 6:
            continue

        # Evaluate pairs (idx-1, idx) at stride to keep 4K evaluation ~5s per video
        need_this = (idx % sample_stride == 0) or ((idx + 1) % sample_stride == 0)
        if not need_this:
            prev_y_ref = None
            continue

        rf = f_ref.astype(np.float32)
        cf = f_comp.astype(np.float32)

        # BT.709 luminance (0..255)
        y_ref = 0.2126 * rf[:, :, 0] + 0.7152 * rf[:, :, 1] + 0.0722 * rf[:, :, 2]
        y_comp = 0.2126 * cf[:, :, 0] + 0.7152 * cf[:, :, 1] + 0.0722 * cf[:, :, 2]

        # Local Milky Way background (radius 7 => 15x15 box)
        bg_ref = box_blur_2d(y_ref, 7)
        bg_comp = box_blur_2d(y_comp, 7)
        s_ref = np.maximum(0.0, y_ref - bg_ref)
        s_comp = np.maximum(0.0, y_comp - bg_comp)

        if idx % sample_stride == 0:
            frames_used += 1

            # 1. Full-frame & Star-masked MSE (RGB)
            diff_rgb = cf - rf
            sq_rgb = diff_rgb * diff_rgb
            full_sse += float(np.sum(sq_rgb))
            full_px_count += sq_rgb.size

            star_mask = (s_ref > 8.0) | (s_comp > 8.0)
            n_star = int(np.count_nonzero(star_mask))
            if n_star > 0:
                star_sse += float(np.sum(sq_rgb[star_mask]))
                star_px_count += n_star * 3

            # 2. Chroma error on stars (R-Y, B-Y)
            c_mask = s_ref > 15.0
            n_c = int(np.count_nonzero(c_mask))
            if n_c > 0:
                dr = (cf[:, :, 0] - y_comp) - (rf[:, :, 0] - y_ref)
                db = (cf[:, :, 2] - y_comp) - (rf[:, :, 2] - y_ref)
                chroma_sse += float(np.sum(dr[c_mask] ** 2 + db[c_mask] ** 2))
                chroma_px_count += n_c * 2

            # 3. Background ringing / ghosting / mosquito noise outside star footprints
            star_footprint = max_filter_5x5(s_ref) > 6.0
            bg_mask = ~star_footprint
            bg_mask[:border, :] = False
            bg_mask[-border:, :] = False
            bg_mask[:, :border] = False
            bg_mask[:, -border:] = False
            n_bg = int(np.count_nonzero(bg_mask))
            if n_bg > 0:
                bg_diff = y_comp[bg_mask] - y_ref[bg_mask]
                bg_sse += float(np.sum(bg_diff * bg_diff))
                bg_px_count += n_bg
                ghost_px_count += int(np.count_nonzero(np.abs(bg_diff) > 6.0))

            # 4. Star detection, survival by tier, and aperture flux error
            # Local 3x3 max on interior
            s_ref_max3 = max_filter_3x3(s_ref)
            is_peak = (s_ref >= s_ref_max3) & (s_ref >= 12.0)
            is_peak[:border, :] = False
            is_peak[-border:, :] = False
            is_peak[:, :border] = False
            is_peak[:, -border:] = False

            ys, xs = np.nonzero(is_peak)
            ref_stars_counts.append(len(ys))
            if len(ys) > 0:
                s_comp_max3 = max_filter_3x3(s_comp)
                p_ref = s_ref[ys, xs]
                p_comp = s_comp_max3[ys, xs]

                # Survival: retains >= 50% of contrast above local haze (and >= 6 luma)
                survived = p_comp >= np.maximum(6.0, 0.50 * p_ref)
                # Count distinct surviving stars (peak in output >= 10)
                surviving_stars_counts.append(int(np.count_nonzero(survived & (p_comp >= 10.0))))
                peak_sharpness_vals.append(float(np.median(p_comp)))

                faint_m = (p_ref >= 12.0) & (p_ref < 45.0)
                mid_m = (p_ref >= 45.0) & (p_ref < 120.0)
                bright_m = p_ref >= 120.0
                for name, m in (("faint", faint_m), ("mid", mid_m), ("bright", bright_m)):
                    cnt = int(np.count_nonzero(m))
                    tiers[name][1] += cnt
                    tiers[name][0] += int(np.count_nonzero(survived & m))
                tiers["all"][1] += len(ys)
                tiers["all"][0] += int(np.count_nonzero(survived))

                # 5x5 aperture integrated flux
                f5_ref = box_sum_5x5(s_ref)[ys, xs]
                f5_comp = box_sum_5x5(s_comp)[ys, xs]
                good_f = (p_ref >= 15.0) & (f5_ref > 20.0)
                if np.any(good_f):
                    ratio = f5_comp[good_f] / f5_ref[good_f]
                    flux_ratios.append(float(np.median(ratio)))
                    flux_rel_errs.append(float(np.median(np.abs(ratio - 1.0)) * 100.0))

            # 5. Temporal motion residual error (flicker / ghosting / pumping)
            if prev_y_ref is not None:
                dy_ref = y_ref - prev_y_ref
                dy_comp = y_comp - prev_y_comp
                act = (s_ref > 8.0) | (prev_s_ref > 8.0) | (s_comp > 8.0) | (prev_s_comp > 8.0)
                n_act = int(np.count_nonzero(act))
                if n_act > 0:
                    t_err = dy_comp[act] - dy_ref[act]
                    temp_err_sse += float(np.sum(t_err * t_err))
                    temp_ref_ss += float(np.sum(s_ref[act] ** 2 + prev_s_ref[act] ** 2) * 0.5)
                    temp_px_count += n_act

        prev_y_ref = y_ref
        prev_y_comp = y_comp
        prev_s_ref = s_ref
        prev_s_comp = s_comp

    def psnr(sse, n):
        if n == 0 or sse <= 0:
            return 99.0
        return 10.0 * math.log10((255.0 * 255.0) / (sse / n))

    def pct(a, b):
        return (100.0 * a / b) if b > 0 else 0.0

    temp_flicker_pct = (
        100.0 * math.sqrt(temp_err_sse / max(1, temp_px_count))
        / max(1e-6, math.sqrt(temp_ref_ss / max(1, temp_px_count)))
    )

    metrics = {
        "frames_evaluated": frames_used,
        "full_psnr_db": round(psnr(full_sse, full_px_count), 2),
        "star_psnr_db": round(psnr(star_sse, star_px_count), 2),
        "surv_all_pct": round(pct(*tiers["all"]), 1),
        "surv_faint_pct": round(pct(*tiers["faint"]), 1),
        "surv_mid_pct": round(pct(*tiers["mid"]), 1),
        "surv_bright_pct": round(pct(*tiers["bright"]), 1),
        "flux_err_pct": round(float(np.median(flux_rel_errs)) if flux_rel_errs else 0.0, 1),
        "flux_ratio": round(float(np.median(flux_ratios)) if flux_ratios else 0.0, 3),
        "flicker_pct": round(temp_flicker_pct, 1),
        "bg_rmse": round(math.sqrt(bg_sse / max(1, bg_px_count)), 3),
        "ghost_px_pct": round(100.0 * ghost_px_count / max(1, bg_px_count), 3),
        "chroma_rmse": round(math.sqrt(chroma_sse / max(1, chroma_px_count)), 2),
        "ref_stars_per_frame": round(float(np.mean(ref_stars_counts)) if ref_stars_counts else 0.0, 0),
        "surv_stars_per_frame": round(float(np.mean(surviving_stars_counts)) if surviving_stars_counts else 0.0, 0),
    }
    return metrics, saved_ref_frame, saved_comp_frame


def transcode_youtube(ffmpeg: str, src: Path, out: Path, preset: str, fps: int, scale_wh=None, pre_vf=None):
    """
    Emulate YouTube's delivery transcoding ladder using FFmpeg.
    """
    vf_parts = []
    if pre_vf:
        vf_parts.append(pre_vf)
    if scale_wh:
        w, h = scale_wh
        vf_parts.append(f"scale={w}:{h}:flags=lanczos")
    vf_args = ["-vf", ",".join(vf_parts)] if vf_parts else []

    common_color = [
        "-pix_fmt", "yuv420p",
        "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
    ]

    if preset == "yt_1080p60_h264":
        cmd = [
            ffmpeg, "-y", "-hide_banner", "-loglevel", "error",
            "-i", str(src), *vf_args,
            "-c:v", "libx264", "-profile:v", "high", "-preset", "medium",
            "-crf", "23", "-maxrate", "5500k", "-bufsize", "11000k",
            "-g", str(fps * 5), "-bf", "2", *common_color, str(out),
        ]
        run_cmd(cmd, quiet=True)
        return

    if preset == "chrome_h264_36m":
        cmd = [
            ffmpeg, "-y", "-hide_banner", "-loglevel", "error",
            "-i", str(src), *vf_args,
            "-c:v", "libx264", "-profile:v", "high", "-preset", "fast",
            "-b:v", "36000k", "-maxrate", "42000k", "-bufsize", "72000k",
            "-g", str(fps * 10), "-bf", "0", *common_color, str(out),
        ]
        run_cmd(cmd, quiet=True)
        return

    vp9_profiles = {
        "yt_1080p60_vp9": dict(bv="5000k", maxrate="7250k", bufsize="10000k", crf="31", tiles="2", speed="2"),
        "yt_1440p60_vp9": dict(bv="10000k", maxrate="14500k", bufsize="20000k", crf="31", tiles="2", speed="2"),
        "yt_1440p30_vp9": dict(bv="6800k", maxrate="10000k", bufsize="13600k", crf="31", tiles="2", speed="2"),
        "yt_2160p60_vp9": dict(bv="22000k", maxrate="32000k", bufsize="44000k", crf="30", tiles="3", speed="3"),
        "yt_2160p30_vp9": dict(bv="15000k", maxrate="22000k", bufsize="30000k", crf="30", tiles="3", speed="3"),
    }
    if preset not in vp9_profiles:
        raise ValueError(f"Unknown preset: {preset}")

    p = vp9_profiles[preset]
    passlog = str(out.with_suffix("")) + "_2pass"
    base = [
        ffmpeg, "-y", "-hide_banner", "-loglevel", "error",
        "-i", str(src), *vf_args,
        "-c:v", "libvpx-vp9",
        "-b:v", p["bv"], "-maxrate", p["maxrate"], "-bufsize", p["bufsize"],
        "-crf", p["crf"], "-g", str(fps * 5),
        "-tile-columns", p["tiles"], "-row-mt", "1", "-threads", "4",
        "-lag-in-frames", "25", "-auto-alt-ref", "1",
        "-arnr-maxframes", "7", "-arnr-strength", "4",
        *common_color,
        "-passlogfile", passlog,
    ]
    # Pass 1 (fast stats pass)
    run_cmd(base + ["-pass", "1", "-speed", "4", "-an", "-f", "null", os.devnull], quiet=True)
    # Pass 2 (quality encode)
    run_cmd(base + ["-pass", "2", "-speed", p["speed"], str(out)], quiet=True)
    for f in Path(passlog).parent.glob(Path(passlog).name + "*"):
        try:
            f.unlink()
        except OSError:
            pass


def make_crop_sheet(crops, out_path: Path):
    """
    Build a side-by-side contact sheet showing for each variant:
      [Uncompressed Crop] | [YouTube Compressed Crop] | [4x Amplified Error Heatmap]
    All zoomed to the same angular patch (center of M7 cluster) so 1440p and 4K align!
    """
    if not crops:
        return
    tile_w, tile_h = 360, 240
    header_h = 34
    pad = 8
    cols = 3
    rows = len(crops)
    sheet_w = pad + cols * (tile_w + pad)
    sheet_h = pad + rows * (tile_h + header_h + pad)
    canvas = Image.new("RGB", (sheet_w, sheet_h), (16, 18, 24))
    draw = ImageDraw.Draw(canvas)
    try:
        font = ImageFont.truetype("segoeui.ttf", 14)
    except Exception:
        font = ImageFont.load_default()

    for r_idx, item in enumerate(crops):
        label = item["label"]
        ref_f = item["ref"]
        comp_f = item["comp"]
        h, w, _ = ref_f.shape
        # Take the exact same angular box (12.5% of frame width x 12.5% * 2/3 height near center M7)
        cw = max(64, int(round(w * 0.09)))
        ch = max(48, int(round(cw * tile_h / tile_w)))
        cx = int(round(w * 0.50)) - cw // 2
        cy = int(round(h * 0.46)) - ch // 2

        ref_c = ref_f[cy : cy + ch, cx : cx + cw]
        comp_c = comp_f[cy : cy + ch, cx : cx + cw]

        # 5x amplified error map: Red = star lost/dimmed, Cyan = ringing/ghost added
        diff = comp_c.astype(np.float32) - ref_c.astype(np.float32)
        y_diff = 0.2126 * diff[:, :, 0] + 0.7152 * diff[:, :, 1] + 0.0722 * diff[:, :, 2]
        err_vis = np.zeros_like(ref_c, dtype=np.uint8)
        lost = np.clip(-y_diff * 5.0, 0, 255).astype(np.uint8)
        added = np.clip(y_diff * 5.0, 0, 255).astype(np.uint8)
        err_vis[:, :, 0] = lost
        err_vis[:, :, 1] = added
        err_vis[:, :, 2] = added

        y0 = pad + r_idx * (tile_h + header_h + pad)
        draw.text((pad + 4, y0 + 6), label, fill=(235, 240, 255), font=font)

        for c_idx, (arr, sub) in enumerate(((ref_c, "Ref (uncompressed)"), (comp_c, "YouTube output"), (err_vis, "5x Err (Red=lost, Cyan=ghost)"))):
            x0 = pad + c_idx * (tile_w + pad)
            pil = Image.fromarray(arr).resize((tile_w, tile_h), Image.Resampling.NEAREST)
            canvas.paste(pil, (x0, y0 + header_h))
            draw.rectangle([x0, y0 + header_h, x0 + tile_w - 1, y0 + header_h + tile_h - 1], outline=(55, 65, 85))
            if r_idx == 0:
                draw.rectangle([x0 + 2, y0 + header_h + 2, x0 + 230, y0 + header_h + 22], fill=(10, 12, 18))
                draw.text((x0 + 6, y0 + header_h + 3), sub, fill=(255, 220, 140), font=font)

    out_path.parent.mkdir(parents=True, exist_ok=True)
    canvas.save(out_path)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--work-dir", default="target/compression-exp")
    parser.add_argument("--web", default="target/web")
    parser.add_argument("--stars", default="D:/dr4-cache/r2/gaia-dr4")
    parser.add_argument("--from-sec", type=float, default=78.0)
    parser.add_argument("--to-sec", type=float, default=81.0)
    parser.add_argument("--ffmpeg", default=None)
    parser.add_argument("--only", default=None, help="Comma-separated experiment ids to run")
    parser.add_argument("--artifact-dir", default=None, help="Directory to copy contact sheet PNG")
    args = parser.parse_args()

    repo = Path(__file__).resolve().parents[2]
    work = Path(args.work_dir)
    if not work.is_absolute():
        work = repo / work
    if (args.from_sec, args.to_sec) != (78.0, 81.0):
        # Files are used again, so each part of the film needs its own.
        work = work / f"{args.from_sec:g}-{args.to_sec:g}"
    src_dir = work / "sources"
    enc_dir = work / "encoded"
    src_dir.mkdir(parents=True, exist_ok=True)
    enc_dir.mkdir(parents=True, exist_ok=True)

    ffmpeg = find_ffmpeg(args.ffmpeg)
    print(f"Using FFmpeg: {ffmpeg}")
    print(f"Work dir:     {work}")
    print(f"Fragment:     M7 + Galactic Center flyby, t={args.from_sec}..{args.to_sec}s ({args.to_sec - args.from_sec:.1f}s)")

    # 1. Unique rendered source sequences (cached on disk if already rendered)
    sources = {
        "1080p60_sharp":          dict(height=1080, fps=60, blur=0,   mblur=0,   nlim="auto"),
        "1440p60_sharp":          dict(height=1440, fps=60, blur=0,   mblur=0,   nlim="auto"),
        "1440p60_mblur05":        dict(height=1440, fps=60, blur=0,   mblur=0.5, nlim="auto"),
        "1440p60_mblur10":        dict(height=1440, fps=60, blur=0,   mblur=1.0, nlim="auto"),
        "1440p60_blur15":         dict(height=1440, fps=60, blur=1.5, mblur=0,   nlim="auto"),
        "1440p60_blur20":         dict(height=1440, fps=60, blur=2.0, mblur=0,   nlim="auto"),
        "1440p60_nlim98":         dict(height=1440, fps=60, blur=0,   mblur=0,   nlim="9.8"),
        "1440p60_mblur05_b15_n98":dict(height=1440, fps=60, blur=1.5, mblur=0.5, nlim="9.8"),
        "1440p30_sharp":          dict(height=1440, fps=30, blur=0,   mblur=0,   nlim="auto"),
        "1440p30_mblur05":        dict(height=1440, fps=30, blur=0,   mblur=0.5, nlim="auto"),
        "1440p30_mblur05_blur15": dict(height=1440, fps=30, blur=1.5, mblur=0.5, nlim="auto"),
        "1440p30_mblur05_b15_n98":dict(height=1440, fps=30, blur=1.5, mblur=0.5, nlim="9.8"),
        "2160p60_sharp":          dict(height=2160, fps=60, blur=0,   mblur=0,   nlim="auto"),
        "2160p60_nlim105":        dict(height=2160, fps=60, blur=0,   mblur=0,   nlim="10.5"),
        "2160p60_blur15":         dict(height=2160, fps=60, blur=1.5, mblur=0,   nlim="auto"),
        "2160p60_blur20":         dict(height=2160, fps=60, blur=2.0, mblur=0,   nlim="auto"),
        "2160p60_mblur05":        dict(height=2160, fps=60, blur=0,   mblur=0.5, nlim="auto"),
        "2160p60_mblur05_blur20": dict(height=2160, fps=60, blur=2.0, mblur=0.5, nlim="auto"),
        "2160p30_sharp":          dict(height=2160, fps=30, blur=0,   mblur=0,   nlim="auto"),
        "2160p30_mblur05":        dict(height=2160, fps=30, blur=0,   mblur=0.5, nlim="auto"),
        "2160p30_mblur05_blur20": dict(height=2160, fps=30, blur=2.0, mblur=0.5, nlim="auto"),
        "2160p30_mblur05_b15_n105":dict(height=2160, fps=30, blur=1.5, mblur=0.5, nlim="10.5"),
    }

    # 2. Experiment matrix
    experiments = [
        # --- Pre-4K baselines & upload master check ---
        dict(id="1080p60_h264_base",      src="1080p60_sharp",            yt="yt_1080p60_h264", desc="1080p60 sharp -> YT H.264 (5.5M)"),
        dict(id="1080p60_vp9_base",       src="1080p60_sharp",            yt="yt_1080p60_vp9",  desc="1080p60 sharp -> YT VP9 (5M)"),
        dict(id="1440p60_vp9_base",       src="1440p60_sharp",            yt="yt_1440p60_vp9",  desc="1440p60 sharp -> YT VP9 (10M) [pre-4K orig]"),
        dict(id="1440p60_via_h264_36m",   src="1440p60_sharp",            yt="yt_1440p60_vp9",  pre_encode="chrome_h264_36m", desc="1440p60 -> 36M H.264 master -> YT VP9"),
        # --- 1440p rendering treatments ---
        dict(id="1440p60_mblur180",       src="1440p60_mblur05",          yt="yt_1440p60_vp9",  desc="1440p60 + 180deg analytic mblur"),
        dict(id="1440p60_mblur360",       src="1440p60_mblur10",          yt="yt_1440p60_vp9",  desc="1440p60 + 360deg analytic mblur"),
        dict(id="1440p60_blur15",         src="1440p60_blur15",           yt="yt_1440p60_vp9",  desc="1440p60 + optical PSF blur=1.5 (0.82px)"),
        dict(id="1440p60_blur20",         src="1440p60_blur20",           yt="yt_1440p60_vp9",  desc="1440p60 + optical PSF blur=2.0 (1.12px)"),
        dict(id="1440p60_nlim98",         src="1440p60_nlim98",           yt="yt_1440p60_vp9",  desc="1440p60 + nlim=9.8 (faintest->smooth haze)"),
        dict(id="1440p60_combo",          src="1440p60_mblur05_b15_n98",  yt="yt_1440p60_vp9",  desc="1440p60 + 180deg mblur + blur=1.5 + nlim=9.8"),
        dict(id="1440p60_post_gblur07",   src="1440p60_sharp",            yt="yt_1440p60_vp9",  pre_vf="gblur=sigma=0.7", compare_to_post=True, desc="1440p60 + post sRGB gblur=0.7px"),
        # --- 1440p @ 30fps ---
        dict(id="1440p30_vp9_base",       src="1440p30_sharp",            yt="yt_1440p30_vp9",  desc="1440p30 sharp -> YT VP9 (6.8M)"),
        dict(id="1440p30_mblur180",       src="1440p30_mblur05",          yt="yt_1440p30_vp9",  desc="1440p30 + 180deg analytic mblur"),
        dict(id="1440p30_mblur180_b15",   src="1440p30_mblur05_blur15",   yt="yt_1440p30_vp9",  desc="1440p30 + 180deg mblur + blur=1.5"),
        dict(id="1440p30_combo",          src="1440p30_mblur05_b15_n98",  yt="yt_1440p30_vp9",  desc="1440p30 + 180deg mblur + blur=1.5 + nlim=9.8"),
        dict(id="1440p30_tavg2x",         src="1440p60_sharp",            yt="yt_1440p30_vp9",  pre_vf="tblend=all_mode=average,framestep=2,setpts=N/(30*TB)", out_fps=30, compare_to_post=True, desc="1440p30 via 2x temporal average of 60fps"),
        # --- Fake-4K upscale trick ---
        dict(id="1440p60_up4k_eval4k",    src="1440p60_sharp",            yt="yt_2160p60_vp9",  scale_wh=(3840, 2160), eval_wh=(3840, 2160), ref_vf="scale=3840:2160:flags=lanczos", desc="1440p60 Lanczos->4K -> YT 4K60 VP9 (eval 4K)"),
        dict(id="1440p60_up4k_eval1440",  src="1440p60_sharp",            yt="yt_2160p60_vp9",  scale_wh=(3840, 2160), eval_wh=(2560, 1440), comp_vf="scale=2560:1440:flags=lanczos", reuse_enc="1440p60_up4k_eval4k", desc="1440p60 Lanczos->4K -> YT 4K60 (eval @1440p)"),
        # --- Native 4K (2160p) ---
        dict(id="2160p60_vp9_base",       src="2160p60_sharp",            yt="yt_2160p60_vp9",  desc="4K60 sharp -> YT 4K60 VP9 (22M) [naive 4K]"),
        dict(id="2160p60_nlim105",        src="2160p60_nlim105",          yt="yt_2160p60_vp9",  desc="4K60 sharp + nlim=10.5 (faintest->smooth haze)"),
        dict(id="2160p60_mblur180",       src="2160p60_mblur05",          yt="yt_2160p60_vp9",  desc="4K60 + 180deg analytic mblur"),
        dict(id="2160p60_blur15",         src="2160p60_blur15",           yt="yt_2160p60_vp9",  desc="4K60 + optical PSF blur=1.5 (0.82px)"),
        dict(id="2160p60_blur20",         src="2160p60_blur20",           yt="yt_2160p60_vp9",  desc="4K60 + optical PSF blur=2.0 (1.12px)"),
        dict(id="2160p60_mblur180_b20",   src="2160p60_mblur05_blur20",   yt="yt_2160p60_vp9",  desc="4K60 + 180deg mblur + blur=2.0"),
        dict(id="2160p30_vp9_base",       src="2160p30_sharp",            yt="yt_2160p30_vp9",  desc="4K30 sharp -> YT 4K30 VP9 (15M)"),
        dict(id="2160p30_mblur180",       src="2160p30_mblur05",          yt="yt_2160p30_vp9",  desc="4K30 + 180deg analytic mblur"),
        dict(id="2160p30_mblur180_b20",   src="2160p30_mblur05_blur20",   yt="yt_2160p30_vp9",  desc="4K30 + 180deg mblur + blur=2.0"),
        dict(id="2160p30_combo",          src="2160p30_mblur05_b15_n105", yt="yt_2160p30_vp9",  desc="4K30 + 180deg mblur + blur=1.5 + nlim=10.5"),
    ]

    if args.only:
        wanted = set(args.only.split(","))
        experiments = [e for e in experiments if e["id"] in wanted]

    needed_sources = sorted({e["src"] for e in experiments})
    render_meta = {}
    meta_path = work / "render_meta.json"
    if meta_path.exists():
        render_meta = json.loads(meta_path.read_text())

    # Step 1: Render missing sources (2 parallel Chrome WebGPU instances)
    print(f"\n=== STEP 1: Rendering {len(needed_sources)} source sequences ===", flush=True)
    render_js = repo / "tools" / "compression-bench" / "render.mjs"
    meta_lock = threading.Lock()

    def render_one(name):
        s = sources[name]
        out_mkv = src_dir / f"{name}.mkv"
        with meta_lock:
            if out_mkv.exists() and out_mkv.stat().st_size > 100_000 and name in render_meta:
                print(f"  [cached] {name} ({out_mkv.stat().st_size / 1e6:.1f} MB, avgDrawn={render_meta[name].get('avgDrawn')})", flush=True)
                return
        print(f"  [render] {name} ({s['height']}p@{s['fps']} blur={s['blur']} mblur={s['mblur']} nlim={s['nlim']})...", flush=True)
        cmd = [
            "node", str(render_js),
            "--web", str(repo / args.web),
            "--stars", args.stars,
            "--ffmpeg", ffmpeg,
            "--out", str(out_mkv),
            "--height", str(s["height"]),
            "--fps", str(s["fps"]),
            "--from", str(args.from_sec),
            "--to", str(args.to_sec),
            "--blur", str(s["blur"]),
            "--mblur", str(s["mblur"]),
            "--nlim", str(s["nlim"]),
        ]
        stdout, dt = run_cmd(cmd, cwd=repo, quiet=True)
        info = json.loads(stdout.strip().splitlines()[-1])
        with meta_lock:
            render_meta[name] = info
            meta_path.write_text(json.dumps(render_meta, indent=2))
        print(f"  [done]   {name} in {dt:.1f}s ({out_mkv.stat().st_size / 1e6:.1f} MB, drawn={info['avgDrawn']}, ev={info['evUsed']}, late={info['late']})", flush=True)

    with ThreadPoolExecutor(max_workers=2) as pool:
        futs = [pool.submit(render_one, name) for name in needed_sources]
        for f in as_completed(futs):
            f.result()

    # Step 2: YouTube transcodes (3 parallel FFmpeg workers)
    print(f"\n=== STEP 2: YouTube transcoding ({len(experiments)} experiments) ===", flush=True)
    duration = args.to_sec - args.from_sec
    enc_times = {}

    def prepare_and_encode(exp):
        eid = exp["id"]
        src_cfg = sources[exp["src"]]
        src_mkv = src_dir / f"{exp['src']}.mkv"
        out_fps = exp.get("out_fps", src_cfg["fps"])
        ext = ".mp4" if "h264" in exp["yt"] else ".webm"
        enc_file = enc_dir / f"{eid}{ext}"

        enc_input = src_mkv
        if exp.get("pre_encode"):
            master = enc_dir / f"{eid}_master.mp4"
            if not master.exists():
                transcode_youtube(ffmpeg, src_mkv, master, exp["pre_encode"], out_fps)
            enc_input = master

        pre_vf = exp.get("pre_vf")
        if pre_vf and exp.get("compare_to_post"):
            post_ref = enc_dir / f"{eid}_postref.mkv"
            if not post_ref.exists():
                cmd = [
                    ffmpeg, "-y", "-hide_banner", "-loglevel", "error",
                    "-i", str(src_mkv), "-vf", pre_vf,
                    "-r", str(out_fps),
                    "-c:v", "libx264rgb", "-crf", "0", "-preset", "superfast",
                    str(post_ref),
                ]
                run_cmd(cmd, quiet=True)
            enc_input = post_ref
            pre_vf = None

        t0 = time.perf_counter()
        if not enc_file.exists():
            transcode_youtube(
                ffmpeg, enc_input, enc_file, exp["yt"], out_fps,
                scale_wh=exp.get("scale_wh"), pre_vf=pre_vf,
            )
        dt = time.perf_counter() - t0
        mbps = (enc_file.stat().st_size * 8.0) / (duration * 1e6)
        print(f"  [enc]    {eid:<24} -> {mbps:5.2f} Mbps ({dt:.1f}s)", flush=True)
        return eid, dt

    unique_enc_exps = [e for e in experiments if "reuse_enc" not in e]
    with ThreadPoolExecutor(max_workers=3) as pool:
        futs = [pool.submit(prepare_and_encode, e) for e in unique_enc_exps]
        for f in as_completed(futs):
            eid, dt = f.result()
            enc_times[eid] = dt

    # Step 3: Metric evaluation (3 parallel workers)
    print(f"\n=== STEP 3: Objective metric evaluation ({len(experiments)} experiments) ===", flush=True)
    crop_ids = [
        "1080p60_h264_base",
        "1440p60_vp9_base",
        "1440p60_mblur180",
        "1440p60_blur15",
        "1440p60_nlim98",
        "1440p30_combo",
        "1440p60_up4k_eval4k",
        "2160p60_vp9_base",
        "2160p60_blur20",
        "2160p30_mblur180_b20",
        "2160p30_combo",
    ]
    crop_set = set(crop_ids)
    results_by_id = {}
    crops_by_id = {}

    def eval_one(exp):
        eid = exp["id"]
        src_cfg = sources[exp["src"]]
        src_mkv = src_dir / f"{exp['src']}.mkv"
        out_fps = exp.get("out_fps", src_cfg["fps"])
        ext = ".mp4" if "h264" in exp["yt"] else ".webm"
        enc_file = enc_dir / f"{exp.get('reuse_enc', eid)}{ext}"
        ref_for_eval = enc_dir / f"{eid}_postref.mkv" if exp.get("compare_to_post") else src_mkv
        eval_w, eval_h = exp.get("eval_wh", (round(src_cfg["height"] * 16 / 9), src_cfg["height"]))
        stride = 8 if out_fps >= 60 else 4
        crop_idx = int(round(1.5 * out_fps)) if eid in crop_set else None

        t1 = time.perf_counter()
        m, ref_f, comp_f = evaluate_videos(
            ffmpeg, ref_for_eval, enc_file, eval_w, eval_h,
            ref_vf=exp.get("ref_vf"), comp_vf=exp.get("comp_vf"),
            sample_stride=stride, crop_frame_idx=crop_idx,
        )
        eval_s = time.perf_counter() - t1
        actual_mbps = (enc_file.stat().st_size * 8.0) / (duration * 1e6)
        row = {
            "id": eid,
            "desc": exp["desc"],
            "res": f"{eval_h}p@{out_fps}",
            "mbps": round(actual_mbps, 2),
            "kb_per_frame": round(enc_file.stat().st_size / (duration * out_fps) / 1024.0, 1),
            **m,
        }
        print(
            f"  {eid:<24} | {row['mbps']:5.2f}M ({row['kb_per_frame']:5.1f}KB/f) | "
            f"starPSNR={m['star_psnr_db']:5.2f}dB | surv={m['surv_all_pct']:5.1f}% (faint={m['surv_faint_pct']:5.1f}%) | "
            f"fluxErr={m['flux_err_pct']:4.1f}% | flicker={m['flicker_pct']:4.1f}% | "
            f"bgRMSE={m['bg_rmse']:.3f} | stars={int(m['surv_stars_per_frame']):6d}/{int(m['ref_stars_per_frame']):6d} ({eval_s:.1f}s)",
            flush=True,
        )
        crop_item = None
        if ref_f is not None and comp_f is not None:
            label = (
                f"{eid}  |  {row['mbps']:.1f} Mbps  |  starPSNR {m['star_psnr_db']:.1f} dB  |  "
                f"surv {m['surv_all_pct']:.0f}% (faint {m['surv_faint_pct']:.0f}%)  |  flicker {m['flicker_pct']:.1f}%"
            )
            crop_item = {"label": label, "ref": ref_f, "comp": comp_f}
        return eid, row, crop_item

    with ThreadPoolExecutor(max_workers=3) as pool:
        futs = [pool.submit(eval_one, e) for e in experiments]
        for f in as_completed(futs):
            eid, row, crop_item = f.result()
            results_by_id[eid] = row
            if crop_item is not None:
                crops_by_id[eid] = crop_item

    # Preserve canonical experiment order
    results = [results_by_id[e["id"]] for e in experiments]
    crops = [crops_by_id[cid] for cid in crop_ids if cid in crops_by_id]

    out_json = work / "results.json"
    out_json.write_text(json.dumps(results, indent=2))
    sheet_path = work / "visual_comparison.png"
    make_crop_sheet(crops, sheet_path)
    if args.artifact_dir:
        art_sheet = Path(args.artifact_dir) / "visual_comparison.png"
        make_crop_sheet(crops, art_sheet)
        print(f"\nSaved visual contact sheet to {art_sheet}", flush=True)
    print(f"Saved JSON results to {out_json}", flush=True)


if __name__ == "__main__":
    main()
