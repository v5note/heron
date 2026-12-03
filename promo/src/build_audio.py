#!/usr/bin/env python3
"""Build the background music for the 24s and 48s cuts from the reference track.

The reference track runs at ~105 BPM (beat = 0.5714 s). The 48s version keeps
intro, break and outro intact and repeats whole bars of the body, joined
with short crossfades on beat boundaries. A slight atempo stretch makes it
exactly 48 s long.
"""
import subprocess
import sys
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "build"
SRC = BUILD / "music_src.wav"
SR = 48000
BEAT = 0.571428
B0 = 1.146  # first body beat (s)


def load(path):
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", str(path), "-ac", "2", "-ar", str(SR), "-f", "f32le", "-"],
        capture_output=True, check=True).stdout
    return np.frombuffer(raw, np.float32).reshape(-1, 2).copy()


def save(path, a):
    p = subprocess.run(
        ["ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(SR), "-ac", "2", "-i", "-",
         "-c:a", "pcm_s16le", str(path)], input=a.astype(np.float32).tobytes(), check=True)
    return p


def cut(k):
    return int(round((B0 + k * BEAT - 0.025) * SR))


def join(parts, xf=int(0.015 * SR)):
    out = parts[0]
    for p in parts[1:]:
        w = np.linspace(0, np.pi / 2, xf)[:, None]
        mixed = out[-xf:] * np.cos(w) + p[:xf] * np.sin(w)
        out = np.concatenate([out[:-xf], mixed, p[xf:]])
    return out


def main():
    a = load(SRC)
    # 24 s: original track, trimmed to exactly 24.0 s
    n24 = 24 * SR
    a24 = a[:n24].copy()
    save(BUILD / "music_24.wav", a24)

    # 48 s: insert 16 + 16 + 8 beats (40 beats) of the body.
    c8, c16, c24 = cut(8), cut(16), cut(24)
    parts = [a[:c24], a[c8:c24], a[c8:c16], a[c8:]]
    ext = join(parts)
    tmp = BUILD / "music_48_raw.wav"
    save(tmp, ext)
    dur = len(ext) / SR
    tempo = dur / 48.0
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(tmp), "-af",
                    f"atempo={tempo:.6f},atrim=0:48,apad=whole_dur=48", "-ar", str(SR),
                    "-c:a", "pcm_s16le", str(BUILD / "music_48.wav")], check=True)
    print(f"extended {dur:.3f}s -> 48s (atempo {tempo:.5f})")


if __name__ == "__main__":
    sys.exit(main())
