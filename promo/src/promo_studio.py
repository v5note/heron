#!/usr/bin/env python3
"""Promo Studio — Universal Product Promo Video & Cover Generator.

Turn any JSON product config + screenshots into studio-grade promo videos
(3 visual styles × 16:9/9:16 + built-in royalty-free BGMs) and Douyin-ready
4:3 & 3:4 cover images.

Commands:
  python3 promo_studio.py init my-product.json
  python3 promo_studio.py cover --config configs/heron.json --out ./dist
  python3 promo_studio.py video --config configs/heron.json --style dark-cinema --bgm synthwave --out ./dist
  python3 promo_studio.py bgm --style synthwave --out bgm.wav
  python3 promo_studio.py all --config configs/heron.json --out ./dist
"""
from __future__ import annotations

import argparse
import asyncio
import copy
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from playwright.async_api import async_playwright

HERE = Path(__file__).resolve().parent
TEMPLATES = HERE / "templates"
FPS = 30

ASPECTS = {
    "landscape": (1920, 1080),
    "portrait": (1080, 1920),
}
COVER_SIZES = {
    "landscape": (1200, 900),
    "portrait": (900, 1200),
}

STARTER_CONFIG = {
    "slug": "my-app",
    "brand": {
        "name": "MyApp",
        "cnName": "示例产品",
        "version": "v1.0.0",
        "tagline": "一句话讲清你的核心价值",
        "badge": "免费开源 · MIT",
        "url": "github.com/yourname/my-app",
        "platforms": "macOS · Windows · Linux",
        "logo": "./assets/logo.png",
    },
    "cover": {
        "titleLandscape": "核心卖点 <span class=\"hl\">关键词</span> 一眼看懂",
        "titlePortrait": "核心卖点<br /><span class=\"hl\">关键词</span> 一眼看懂",
        "subtitle": "副标题补充核心场景与受众价值",
        "tags": [
            {"text": "亮点一", "color": "#10b981"},
            {"text": "亮点二", "color": "#3b82f6"},
            {"text": "亮点三", "color": "#f59e0b"},
        ],
        "chipHtml": "✦ <k>核心视图</k> · 一键体验",
        "mainShot": "./assets/shot-main.png",
        "subShot": "./assets/shot-dark.png",
    },
    "video": {
        "style": "dark-cinema",
        "duration": 24,
        "bgm": "synthwave",
        "hook": {
            "kicker": "THE PROBLEM",
            "title": "痛点场景<br><span style=\"color:#f87171\">还在手工重复？</span>",
            "title2": "现在开始<br><span style=\"color:#52e0a1\">彻底告别低效</span>",
            "titleEditorial": "告别繁琐流程<br><span style=\"background:#111;color:#f5f1e8;padding:0 22px 6px;border-radius:12px\">效率翻倍</span>",
            "caption": "还在为繁琐流程头疼？",
            "items": [
                {"label": "痛点模块 A", "tag": "耗时"},
                {"label": "痛点模块 B", "tag": "重复"},
                {"label": "痛点模块 C", "tag": "易错"},
                {"label": "痛点模块 D", "tag": "割裂"},
            ],
        },
        "slides": [
            {
                "type": "screenshot",
                "image": "./assets/shot-main.png",
                "eyebrow": "CORE FEATURE 01",
                "bigNum": "01",
                "title": "核心功能一<br>一目了然",
                "sub": "用一句简洁的话说明这个界面解决什么问题。",
                "caption": "核心功能一 · <k>高效直达</k>",
                "color": "cobalt",
            },
            {
                "type": "terminal",
                "termTitle": "my-app — cli",
                "eyebrow": "AUTOMATION",
                "bigNum": "02",
                "title": "一条命令<br>全自动完成",
                "sub": "支持 CLI 与脚本集成，零学习成本。",
                "caption": "一行命令 · <k>自动化工作流</k>",
                "color": "ink",
                "lines": [
                    "<span class=\"g\">$</span> my-app init",
                    "  <span class=\"m\">Scanning workspace...</span>",
                    "<span class=\"g\">$</span> my-app run --all",
                    "  <span class=\"y\">✓</span> Done in 0.4s",
                ],
            },
        ],
        "finale": {
            "statement": "你的产品<br><span style=\"color:#52e0a1\">让工作回归简单</span>",
            "flashWords": ["更快", "更稳", "更省心", "现在就开始"],
        },
    },
}


def resolve_uri(base_dir: Path, raw_path: str) -> str:
    if not raw_path or raw_path.startswith(("http://", "https://", "file://", "data:")):
        return raw_path
    p = Path(raw_path)
    if not p.is_absolute():
        p = (base_dir / p).resolve()
    return p.as_uri()


def load_config(cfg_path: Path) -> dict:
    cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
    base = cfg_path.resolve().parent
    resolved = copy.deepcopy(cfg)

    if resolved.get("brand", {}).get("logo"):
        resolved["brand"]["logo"] = resolve_uri(base, resolved["brand"]["logo"])
    for key in ("mainShot", "subShot"):
        if resolved.get("cover", {}).get(key):
            resolved["cover"][key] = resolve_uri(base, resolved["cover"][key])
    for sl in resolved.get("video", {}).get("slides", []):
        if sl.get("image"):
            sl["image"] = resolve_uri(base, sl["image"])
    return resolved


def prepare_bgm(bgm_spec: str, duration: float, base_dir: Path, tmp_dir: Path) -> Path:
    """Return a stereo 48kHz WAV of exact `duration` seconds."""
    out_wav = tmp_dir / "bgm.wav"
    if bgm_spec in ("synthwave", "upbeat"):
        sys.path.insert(0, str(HERE))
        import compose_bgm

        compose_bgm.BUILD = tmp_dir
        if bgm_spec == "synthwave":
            compose_bgm.build_synthwave()
            src_wav = tmp_dir / "bgm_synthwave.wav"
        else:
            compose_bgm.build_upbeat()
            src_wav = tmp_dir / "bgm_upbeat.wav"
    else:
        src_wav = Path(bgm_spec)
        if not src_wav.is_absolute():
            src_wav = (base_dir / src_wav).resolve()
        if not src_wav.exists():
            raise FileNotFoundError(f"BGM file not found: {src_wav}")

    # Loop/trim cleanly with gentle fade-out at end
    fade_start = max(0.0, duration - 0.8)
    subprocess.run(
        [
            "ffmpeg", "-v", "error", "-y",
            "-stream_loop", "-1", "-i", str(src_wav),
            "-t", f"{duration:.3f}",
            "-af", f"afade=t=out:st={fade_start:.3f}:d=0.8",
            "-ar", "48000", "-ac", "2", "-c:a", "pcm_s16le", str(out_wav),
        ],
        check=True,
    )
    return out_wav


async def render_covers(cfg: dict, out_dir: Path, mode: str):
    out_dir.mkdir(parents=True, exist_ok=True)
    slug = cfg.get("slug", "promo")
    modes = ["landscape", "portrait"] if mode == "both" else [mode]
    async with async_playwright() as pw:
        browser = await pw.chromium.launch(
            channel="chrome", headless=True,
            args=["--allow-file-access-from-files", "--disable-web-security", "--force-color-profile=srgb"],
        )
        for m in modes:
            w, h = COVER_SIZES[m]
            page = await browser.new_page(viewport={"width": w, "height": h}, device_scale_factor=1)
            await page.goto((TEMPLATES / "cover.html").as_uri())
            await page.evaluate("([cfg, m]) => window.initCover(cfg, m)", [cfg, m])
            out_path = out_dir / f"{slug}-cover-{m}.png"
            await page.screenshot(path=str(out_path))
            print(f"[cover] {out_path} ({w}x{h})")
            await page.close()
        await browser.close()


async def _video_worker(pw, cfg: dict, opts: dict, idx: int, frames: list[int], seg_path: Path):
    browser = await pw.chromium.launch(
        channel="chrome", headless=True,
        args=["--allow-file-access-from-files", "--disable-web-security", "--force-color-profile=srgb", "--hide-scrollbars"],
    )
    page = await browser.new_page(viewport={"width": opts["w"], "height": opts["h"]}, device_scale_factor=1)
    await page.goto((TEMPLATES / "video.html").as_uri())
    await page.evaluate("([cfg, opts]) => window.initVideo(cfg, opts)", [cfg, opts])

    ff = subprocess.Popen(
        [
            "ffmpeg", "-v", "error", "-y",
            "-f", "image2pipe", "-framerate", str(FPS), "-c:v", "mjpeg", "-i", "-",
            "-c:v", "libx264", "-preset", "medium", "-crf", "16", "-pix_fmt", "yuv420p",
            "-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709",
            str(seg_path),
        ],
        stdin=subprocess.PIPE,
    )
    for n, f in enumerate(frames):
        await page.evaluate(f"window.renderAt({f / FPS:.5f})")
        buf = await page.screenshot(type="jpeg", quality=95)
        ff.stdin.write(buf)
        if n % 60 == 0:
            print(f"  [w{idx}] frame {f} ({n + 1}/{len(frames)})", flush=True)
    ff.stdin.close()
    ff.wait()
    await browser.close()


async def render_video(cfg: dict, cfg_dir: Path, out_dir: Path, style: str, aspect: str,
                       duration: float, bgm: str, workers: int, stills: str | None):
    out_dir.mkdir(parents=True, exist_ok=True)
    slug = cfg.get("slug", "promo")
    aspects = ["landscape", "portrait"] if aspect == "both" else [aspect]

    for asp in aspects:
        w, h = ASPECTS[asp]
        opts = {"style": style, "w": w, "h": h, "duration": duration}

        if stills:
            async with async_playwright() as pw:
                browser = await pw.chromium.launch(
                    channel="chrome", headless=True,
                    args=["--allow-file-access-from-files", "--disable-web-security", "--force-color-profile=srgb"],
                )
                page = await browser.new_page(viewport={"width": w, "height": h}, device_scale_factor=1)
                await page.goto((TEMPLATES / "video.html").as_uri())
                await page.evaluate("([cfg, opts]) => window.initVideo(cfg, opts)", [cfg, opts])
                for ts in [float(x) for x in stills.split(",")]:
                    await page.evaluate(f"window.renderAt({ts:.5f})")
                    p = out_dir / f"{slug}-{style}-{asp}-t{ts:05.2f}.png"
                    await page.screenshot(path=str(p))
                    print(f"[still] {p}")
                await browser.close()
            continue

        tmp_dir = Path(tempfile.mkdtemp(prefix="promo_studio_"))
        try:
            bgm_wav = prepare_bgm(bgm, duration, cfg_dir, tmp_dir)
            total = int(round(duration * FPS))
            chunk = (total + workers - 1) // workers
            segs = []
            async with async_playwright() as pw:
                tasks = []
                for i in range(workers):
                    fr = list(range(i * chunk, min(total, (i + 1) * chunk)))
                    if not fr:
                        continue
                    sp = tmp_dir / f"seg{i:02d}.mp4"
                    segs.append(sp)
                    tasks.append(_video_worker(pw, cfg, opts, i, fr, sp))
                await asyncio.gather(*tasks)

            lst = tmp_dir / "concat.txt"
            lst.write_text("".join(f"file '{p}'\n" for p in segs))
            bgm_tag = bgm if bgm in ("synthwave", "upbeat") else "custom"
            out_mp4 = out_dir / f"{slug}-{int(duration)}s-{style}-{asp}-{bgm_tag}.mp4"
            subprocess.run(
                [
                    "ffmpeg", "-v", "error", "-y",
                    "-f", "concat", "-safe", "0", "-i", str(lst),
                    "-i", str(bgm_wav),
                    "-map", "0:v", "-map", "1:a",
                    "-c:v", "copy", "-c:a", "aac", "-b:a", "192k",
                    "-t", f"{duration:.3f}", "-movflags", "+faststart", str(out_mp4),
                ],
                check=True,
            )
            print(f"[video] {out_mp4} ({w}x{h}, {duration}s, {style}, bgm={bgm_tag})")
        finally:
            shutil.rmtree(tmp_dir, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser(prog="promo_studio", description="Universal Product Promo Video & Cover Generator")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_init = sub.add_parser("init", help="Create a starter JSON config for a new product")
    p_init.add_argument("output", help="Output JSON file path (e.g. my-app.json)")

    p_cov = sub.add_parser("cover", help="Render 4:3 landscape & 3:4 portrait Douyin-standard covers")
    p_cov.add_argument("--config", required=True, help="Path to product JSON config")
    p_cov.add_argument("--out", default="./dist", help="Output directory")
    p_cov.add_argument("--mode", choices=["both", "landscape", "portrait"], default="both")

    p_vid = sub.add_parser("video", help="Render promo video(s) or preview stills")
    p_vid.add_argument("--config", required=True, help="Path to product JSON config")
    p_vid.add_argument("--out", default="./dist", help="Output directory")
    p_vid.add_argument("--style", choices=["pastel-island", "dark-cinema", "kinetic-editorial"], help="Override visual style")
    p_vid.add_argument("--aspect", choices=["landscape", "portrait", "both"], default="landscape")
    p_vid.add_argument("--duration", type=float, help="Duration in seconds (default from config or 24)")
    p_vid.add_argument("--bgm", help="Built-in 'synthwave' | 'upbeat' or path to MP3/WAV/MP4")
    p_vid.add_argument("--workers", type=int, default=4, help="Parallel Chrome render workers")
    p_vid.add_argument("--stills", help="Comma-separated timestamps to render preview PNGs instead of MP4")

    p_bgm = sub.add_parser("bgm", help="Generate standalone royalty-free 105-BPM background music")
    p_bgm.add_argument("--style", choices=["synthwave", "upbeat"], default="synthwave")
    p_bgm.add_argument("--duration", type=float, default=24.0)
    p_bgm.add_argument("--out", required=True, help="Output WAV path")

    p_all = sub.add_parser("all", help="Render both covers and video from config")
    p_all.add_argument("--config", required=True)
    p_all.add_argument("--out", default="./dist")
    p_all.add_argument("--aspect", choices=["landscape", "portrait", "both"], default="landscape")
    p_all.add_argument("--workers", type=int, default=4)

    args = ap.parse_args()

    if args.cmd == "init":
        p = Path(args.output)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(STARTER_CONFIG, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"Created starter config: {p}")
        return

    if args.cmd == "bgm":
        tmp = Path(tempfile.mkdtemp(prefix="promo_bgm_"))
        try:
            wav = prepare_bgm(args.style, args.duration, Path.cwd(), tmp)
            out_p = Path(args.out)
            out_p.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(wav, out_p)
            print(f"[bgm] {out_p} ({args.style}, {args.duration}s)")
        finally:
            shutil.rmtree(tmp, ignore_errors=True)
        return

    cfg_path = Path(args.config).resolve()
    cfg = load_config(cfg_path)
    out_dir = Path(args.out).resolve()
    vcfg = cfg.get("video", {})

    if args.cmd == "cover":
        asyncio.run(render_covers(cfg, out_dir, args.mode))
    elif args.cmd == "video":
        asyncio.run(render_video(
            cfg, cfg_path.parent, out_dir,
            style=args.style or vcfg.get("style", "dark-cinema"),
            aspect=args.aspect,
            duration=args.duration or float(vcfg.get("duration", 24)),
            bgm=args.bgm or vcfg.get("bgm", "synthwave"),
            workers=args.workers,
            stills=args.stills,
        ))
    elif args.cmd == "all":
        asyncio.run(render_covers(cfg, out_dir, "both"))
        asyncio.run(render_video(
            cfg, cfg_path.parent, out_dir,
            style=vcfg.get("style", "dark-cinema"),
            aspect=args.aspect,
            duration=float(vcfg.get("duration", 24)),
            bgm=vcfg.get("bgm", "synthwave"),
            workers=args.workers,
            stills=None,
        ))


if __name__ == "__main__":
    main()
