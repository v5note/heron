#!/usr/bin/env python3
"""Render promo videos from scene.html with headless Chrome + ffmpeg.

usage:
  python3 render.py --v 24 --w 1920 --h 1080 --out ../heron-promo-24s-landscape.mp4
  python3 render.py --v 24 --w 1920 --h 1080 --stills 2.5,7,20   # preview frames
"""
import argparse
import asyncio
import subprocess
from pathlib import Path

from playwright.async_api import async_playwright

HERE = Path(__file__).resolve().parent
BUILD = HERE.parent / "build"
FPS = 30


async def open_page(pw, w, h, v, scene_file="scene.html"):
    browser = await pw.chromium.launch(channel="chrome", headless=True,
                                       args=["--allow-file-access-from-files", "--disable-web-security",
                                             "--force-color-profile=srgb", "--hide-scrollbars"])
    page = await browser.new_page(viewport={"width": w, "height": h}, device_scale_factor=1)
    await page.goto((HERE / scene_file).as_uri() + f"?w={w}&h={h}&v={v}")
    await page.evaluate("window.READY")
    return browser, page


async def worker(pw, args, idx, frames, seg_path):
    browser, page = await open_page(pw, args.w, args.h, args.v, args.scene)
    ff = subprocess.Popen(
        ["ffmpeg", "-v", "error", "-y", "-f", "image2pipe", "-framerate", str(FPS), "-c:v", "mjpeg", "-i", "-",
         "-c:v", "libx264", "-preset", "medium", "-crf", "16", "-pix_fmt", "yuv420p",
         "-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709", str(seg_path)],
        stdin=subprocess.PIPE)
    for n, f in enumerate(frames):
        t = f / FPS
        await page.evaluate(f"window.renderAt({t:.5f})")
        buf = await page.screenshot(type="jpeg", quality=95)
        ff.stdin.write(buf)
        if n % 60 == 0:
            print(f"[w{idx}] frame {f} ({n + 1}/{len(frames)})", flush=True)
    ff.stdin.close()
    ff.wait()
    await browser.close()


async def stills(args):
    async with async_playwright() as pw:
        browser, page = await open_page(pw, args.w, args.h, args.v, args.scene)
        outdir = BUILD / "stills"
        outdir.mkdir(parents=True, exist_ok=True)
        tag = Path(args.scene).stem
        for t in [float(x) for x in args.stills.split(",")]:
            await page.evaluate(f"window.renderAt({t:.5f})")
            p = outdir / f"{tag}_v{args.v}_{args.w}x{args.h}_{t:06.2f}.png"
            await page.screenshot(path=str(p))
            print(p)
        await browser.close()


async def render(args):
    dur = float(args.v)
    total = int(round(dur * FPS))
    n = args.workers
    chunk = (total + n - 1) // n
    segdir = BUILD / "segments" / f"{Path(args.scene).stem}_v{args.v}_{args.w}x{args.h}"
    segdir.mkdir(parents=True, exist_ok=True)
    segs = []
    async with async_playwright() as pw:
        tasks = []
        for i in range(n):
            fr = list(range(i * chunk, min(total, (i + 1) * chunk)))
            if not fr:
                continue
            sp = segdir / f"seg{i:02d}.mp4"
            segs.append(sp)
            tasks.append(worker(pw, args, i, fr, sp))
        await asyncio.gather(*tasks)
    lst = segdir / "list.txt"
    lst.write_text("".join(f"file '{p}'\n" for p in segs))
    music = BUILD / f"music_{args.v}.wav"
    out = Path(args.out).resolve()
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "concat", "-safe", "0", "-i", str(lst), "-i", str(music),
                    "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "aac", "-b:a", "192k",
                    "-t", f"{dur}", "-movflags", "+faststart", str(out)], check=True)
    print("wrote", out)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--v", default="24")
    ap.add_argument("--w", type=int, default=1920)
    ap.add_argument("--h", type=int, default=1080)
    ap.add_argument("--out")
    ap.add_argument("--workers", type=int, default=4)
    ap.add_argument("--stills")
    ap.add_argument("--scene", default="scene.html")
    args = ap.parse_args()
    asyncio.run(stills(args) if args.stills else render(args))


if __name__ == "__main__":
    main()
