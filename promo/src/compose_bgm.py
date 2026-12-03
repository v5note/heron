#!/usr/bin/env python3
"""Compose two original, royalty-free, 105-BPM beat-synced background tracks
tailored to the Heron 24s promo videos:
  1. bgm_synthwave.wav  -> Dark Tech / Synthwave Electronic (for Dark Cinema)
  2. bgm_upbeat.wav     -> Funky Rhodes / Future Pop (for Kinetic Editorial)

Exact beat grid matches scene_dark_cinema.html & scene_kinetic_editorial.html:
  B0  = 1.146s (first body beat)
  BPM = 105.0  (beat = 0.571428s, bar = 2.285714s)
  BRK = 18.60s (dramatic break / flash transition)
  FIN = 19.25s (finale drop & brand end card)
  END = 24.00s
"""
import subprocess
from pathlib import Path
import numpy as np

SR = 48000
DUR = 24.0
N = int(SR * DUR)
BPM = 105.0
BEAT = 60.0 / BPM          # 0.5714286 s
BAR = BEAT * 4.0           # 2.2857143 s
B0 = 1.146                 # first body beat
BRK = 18.60
FIN = 19.25

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "build"
BUILD.mkdir(parents=True, exist_ok=True)


def midi_to_hz(m):
    return 440.0 * (2.0 ** ((m - 69) / 12.0))


def add_stereo(buf, start_s, sig_l, sig_r=None):
    if sig_r is None:
        sig_r = sig_l
    i0 = int(round(start_s * SR))
    if i0 >= N:
        return
    L = len(sig_l)
    if i0 < 0:
        sig_l = sig_l[-i0:]
        sig_r = sig_r[-i0:]
        L = len(sig_l)
        i0 = 0
    end = min(N, i0 + L)
    n = end - i0
    if n > 0:
        buf[i0:end, 0] += sig_l[:n]
        buf[i0:end, 1] += sig_r[:n]


def lp_onepole(x, cutoff_hz):
    """Fast FFT low-pass filter with smooth rolloff."""
    n = len(x)
    X = np.fft.rfft(x)
    f = np.fft.rfftfreq(n, 1.0 / SR)
    H = 1.0 / (1.0 + (f / cutoff_hz) ** 4)
    return np.fft.irfft(X * H, n=n)


def hp_onepole(x, cutoff_hz):
    n = len(x)
    X = np.fft.rfft(x)
    f = np.fft.rfftfreq(n, 1.0 / SR)
    H = 1.0 / (1.0 + (cutoff_hz / np.maximum(f, 1.0)) ** 4)
    H[0] = 0.0
    return np.fft.irfft(X * H, n=n)


def bp_filter(x, lo, hi):
    return lp_onepole(hp_onepole(x, lo), hi)


def stereo_reverb(buf, decay=1.4, wet=0.22, predelay=0.018):
    """Lush stereo FFT convolution reverb with damped highs."""
    rng = np.random.default_rng(42)
    ir_len = int(SR * decay)
    t = np.arange(ir_len) / SR
    env = np.exp(-t * (5.5 / decay))
    ir_l = lp_onepole(rng.standard_normal(ir_len) * env, 4200)
    ir_r = lp_onepole(rng.standard_normal(ir_len) * env, 4200)
    ir_l /= np.sqrt(np.sum(ir_l ** 2) + 1e-12)
    ir_r /= np.sqrt(np.sum(ir_r ** 2) + 1e-12)
    pd = int(predelay * SR)
    fft_n = 1 << int(np.ceil(np.log2(len(buf) + ir_len + pd)))
    wl = np.fft.irfft(np.fft.rfft(buf[:, 0], fft_n) * np.fft.rfft(ir_l, fft_n), fft_n)[pd:pd + len(buf)]
    wr = np.fft.irfft(np.fft.rfft(buf[:, 1], fft_n) * np.fft.rfft(ir_r, fft_n), fft_n)[pd:pd + len(buf)]
    out = buf.copy()
    out[:, 0] += wet * wl
    out[:, 1] += wet * wr
    return out


def ping_pong_delay(buf, delay_s, feedback=0.32, wet=0.24):
    d = int(round(delay_s * SR))
    out = np.zeros_like(buf)
    tap_l = lp_onepole(buf[:, 0], 3800)
    tap_r = lp_onepole(buf[:, 1], 3800)
    g = 1.0
    for k in range(1, 5):
        g *= feedback
        shift = k * d
        if shift >= len(buf):
            break
        if k % 2 == 1:
            out[shift:, 0] += g * tap_r[:-shift]
            out[shift:, 1] += g * tap_l[:-shift]
        else:
            out[shift:, 0] += g * tap_l[:-shift]
            out[shift:, 1] += g * tap_r[:-shift]
    return buf + wet * out


# ---------------- Instruments ----------------

def synth_kick(punch=155.0, base=46.0, dur=0.26, gain=0.9):
    t = np.arange(int(SR * dur)) / SR
    freq = base + (punch - base) * np.exp(-t * 34.0)
    phase = 2.0 * np.pi * np.cumsum(freq) / SR
    body = np.sin(phase) * np.exp(-t * 11.5)
    click = np.sin(2 * np.pi * 1800 * t) * np.exp(-t * 180.0) * 0.25
    sig = np.tanh((body + click) * 1.45) * gain
    return sig


def synth_snare(dur=0.22, gain=0.55, clap=False):
    rng = np.random.default_rng(101 if clap else 7)
    n = int(SR * dur)
    t = np.arange(n) / SR
    noise = rng.standard_normal(n)
    if clap:
        env = (np.exp(-np.maximum(0, t - 0.000) * 45) * (t >= 0.000)
               + np.exp(-np.maximum(0, t - 0.011) * 45) * (t >= 0.011)
               + np.exp(-np.maximum(0, t - 0.022) * 26) * (t >= 0.022)) * 0.55
        sig = bp_filter(noise * env, 900, 7500)
    else:
        body = np.sin(2 * np.pi * (185 - 40 * t) * t) * np.exp(-t * 24.0) * 0.55
        snap = bp_filter(noise * np.exp(-t * 20.0), 1100, 9000) * 0.75
        sig = body + snap
    return np.tanh(sig * 1.3) * gain


def synth_hat(dur=0.06, gain=0.20, open_hat=False):
    rng = np.random.default_rng(33 if open_hat else 19)
    n = int(SR * (0.22 if open_hat else dur))
    t = np.arange(n) / SR
    decay = 14.0 if open_hat else 58.0
    sig = hp_onepole(rng.standard_normal(n), 6800) * np.exp(-t * decay)
    return sig * gain


def synth_pad_chord(midis, dur, gain=0.14, bright=1600.0):
    n = int(SR * dur)
    t = np.arange(n) / SR
    env = np.minimum(1.0, t / 0.28) * np.minimum(1.0, (dur - t) / 0.35)
    env = np.clip(env, 0, 1) ** 1.3
    sl = np.zeros(n)
    sr = np.zeros(n)
    for idx, m in enumerate(midis):
        f0 = midi_to_hz(m)
        for det, pan in [(-0.005, 0.25), (0.0, 0.5), (0.005, 0.75)]:
            f = f0 * (1.0 + det)
            # Warm band-limited saw/tri blend (harmonics 1..6)
            w = np.zeros(n)
            for h in range(1, 7):
                w += np.sin(2 * np.pi * f * h * t + idx * 0.7) / (h ** 1.25)
            sl += w * (1.0 - pan)
            sr += w * pan
    sl = lp_onepole(sl * env, bright) * gain / max(1, len(midis))
    sr = lp_onepole(sr * env, bright) * gain / max(1, len(midis))
    return sl, sr


def synth_pluck(midi, dur=0.38, gain=0.22, bright=3200.0):
    n = int(SR * dur)
    t = np.arange(n) / SR
    f = midi_to_hz(midi)
    # Time-varying brightness via harmonic envelopes
    sig = (np.sin(2 * np.pi * f * t) * np.exp(-t * 5.5)
           + 0.45 * np.sin(2 * np.pi * 2 * f * t) * np.exp(-t * 10.0)
           + 0.25 * np.sin(2 * np.pi * 3 * f * t) * np.exp(-t * 16.0)
           + 0.14 * np.sin(2 * np.pi * 4 * f * t) * np.exp(-t * 24.0))
    atk = np.minimum(1.0, t / 0.004)
    return lp_onepole(sig * atk, bright) * gain


def synth_rhodes_chord(midis, dur, gain=0.24):
    n = int(SR * dur)
    t = np.arange(n) / SR
    atk = np.minimum(1.0, t / 0.007)
    rel = np.minimum(1.0, np.maximum(0.0, (dur - t) / 0.14))
    env = atk * rel
    sl = np.zeros(n)
    sr = np.zeros(n)
    trem = 0.92 + 0.08 * np.sin(2 * np.pi * 4.2 * t)
    for i, m in enumerate(midis):
        f = midi_to_hz(m)
        # Warm electric piano: sine fundamental + soft 2nd + glassy tine attack
        w = (np.sin(2 * np.pi * f * t) * np.exp(-t * 1.45)
             + 0.28 * np.sin(2 * np.pi * 2 * f * t) * np.exp(-t * 3.8)
             + 0.12 * np.sin(2 * np.pi * 3 * f * t) * np.exp(-t * 9.0)
             + 0.09 * np.sin(2 * np.pi * 7 * f * t) * np.exp(-t * 22.0))
        pan = 0.28 + 0.44 * (i / max(1, len(midis) - 1))
        sl += w * (1.0 - pan)
        sr += w * pan
    norm = gain / np.sqrt(len(midis))
    return sl * env * trem * norm, sr * env * trem * norm


def synth_bass(midi, dur, gain=0.38, funky=False):
    n = int(SR * dur)
    t = np.arange(n) / SR
    f = midi_to_hz(midi)
    atk = np.minimum(1.0, t / 0.006)
    rel = np.minimum(1.0, np.maximum(0.0, (dur - t) / 0.05))
    decay = np.exp(-t * (4.5 if funky else 1.8))
    if funky:
        w = (np.sin(2 * np.pi * f * t)
             + 0.55 * np.sin(2 * np.pi * 2 * f * t) * np.exp(-t * 7.0)
             + 0.30 * np.sin(2 * np.pi * 3 * f * t) * np.exp(-t * 11.0))
    else:
        w = (np.sin(2 * np.pi * f * t)
             + 0.32 * np.sin(2 * np.pi * 2 * f * t)
             + 0.14 * np.sin(2 * np.pi * 3 * f * t))
    return lp_onepole(np.tanh(w * 1.2) * atk * rel * decay, 900 if funky else 520) * gain


def synth_riser(dur, gain=0.22):
    rng = np.random.default_rng(77)
    n = int(SR * dur)
    t = np.arange(n) / SR
    u = t / dur
    noise = rng.standard_normal(n) * (u ** 2.2)
    # Rising pitch shimmer + filtered air
    shimmer = np.sin(2 * np.pi * np.cumsum(260 + 900 * (u ** 2)) / SR) * (u ** 2.5) * 0.22
    sig = bp_filter(noise, 400, 6500) * 0.5 + shimmer
    return sig * gain


def synth_sub_drop(dur=1.4, gain=0.55):
    t = np.arange(int(SR * dur)) / SR
    f = 42.0 + 75.0 * np.exp(-t * 4.5)
    ph = 2 * np.pi * np.cumsum(f) / SR
    return np.sin(ph) * np.exp(-t * 2.6) * gain


def apply_sidechain(buf, kick_times, depth=0.45):
    sc = np.ones(N)
    rel_len = int(SR * 0.24)
    curve = 1.0 - depth * np.exp(-np.arange(rel_len) / (SR * 0.075))
    for kt in kick_times:
        i0 = int(round(kt * SR))
        if 0 <= i0 < N:
            end = min(N, i0 + rel_len)
            sc[i0:end] = np.minimum(sc[i0:end], curve[:end - i0])
    buf[:, 0] *= sc
    buf[:, 1] *= sc
    return buf


def master_and_save(buf, wav_path):
    # Fade out cleanly at 23.4..24.0s
    fade_n = int(SR * 0.65)
    buf[-fade_n:, :] *= np.linspace(1.0, 0.0, fade_n)[:, None]
    # Gentle analog bus glue
    buf = np.tanh(buf * 1.15) * 0.88
    raw_tmp = BUILD / (wav_path.stem + "_raw.wav")
    subprocess.run(
        ["ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(SR), "-ac", "2", "-i", "-",
         "-c:a", "pcm_s16le", str(raw_tmp)],
        input=buf.astype(np.float32).tobytes(), check=True
    )
    # Commercial -14 LUFS loudness mastering
    subprocess.run(
        ["ffmpeg", "-v", "error", "-y", "-i", str(raw_tmp),
         "-af", "loudnorm=I=-14:TP=-1.5:LRA=8",
         "-ar", str(SR), "-c:a", "pcm_s16le", str(wav_path)],
        check=True
    )
    print("Mastered:", wav_path)


# ========================================================================
# TRACK 1: Dark Tech / Synthwave Electronic (for heron-promo-24s-dark-cinema)
# Key: F# minor (F#m -> Dmaj7 -> A -> E)
# ========================================================================
def build_synthwave():
    mel = np.zeros((N, 2))
    drums = np.zeros((N, 2))
    kick_times = []

    # Chords per bar (8 bars: bar0 intro tension, bars 1..6 main groove, bar7 break+finale)
    prog_chords = [
        ([54, 57, 61, 64], 42),   # F#m7
        ([54, 57, 61, 66], 42),   # F#m
        ([50, 54, 57, 61], 38),   # Dmaj7
        ([57, 61, 64, 68], 45),   # Amaj7
        ([52, 56, 59, 64], 40),   # E
        ([54, 57, 61, 64], 42),   # F#m7
        ([50, 54, 57, 61], 38),   # Dmaj7
        ([52, 56, 59, 63], 40),   # Emaj7
    ]

    # Intro pulse & riser (0..3.43s)
    pl, pr = synth_pad_chord([54, 61, 64], B0 + BAR, gain=0.16, bright=1100)
    add_stereo(mel, 0.0, pl, pr)
    add_stereo(mel, B0 + BAR - 1.3, synth_riser(1.3, gain=0.24))

    # Main 16th-note arp & driving synthwave bass (bars 1..6.6 up to BRK)
    for b_idx in range(1, 8):
        t_bar = B0 + b_idx * BAR
        if t_bar >= BRK - 0.1:
            break
        chord, bass_m = prog_chords[b_idx]
        seg_dur = min(BAR, BRK - t_bar)
        pl, pr = synth_pad_chord(chord, seg_dur + 0.25, gain=0.17, bright=1850)
        add_stereo(mel, t_bar, pl, pr)

        # Driving 8th-note synthwave bass
        for step in range(8):
            ts = t_bar + step * (BEAT / 2.0)
            if ts >= BRK - 0.05:
                break
            oct_shift = 12 if (step % 2 == 1 and b_idx >= 2) else 0
            add_stereo(mel, ts, synth_bass(bass_m + oct_shift, BEAT * 0.48, gain=0.36, funky=False))

        # 16th-note glowing arpeggio pluck
        arp_notes = [chord[0] + 12, chord[1] + 12, chord[2] + 12, chord[3] + 12,
                     chord[2] + 12, chord[1] + 12, chord[3] + 12, chord[2] + 12]
        for step in range(16):
            ts = t_bar + step * (BEAT / 4.0)
            if ts >= BRK - 0.05:
                break
            note = arp_notes[step % len(arp_notes)]
            pan = 0.35 + 0.30 * ((step % 4) / 3.0)
            pk = synth_pluck(note, dur=0.28, gain=0.15 if step % 2 == 0 else 0.10, bright=3400)
            add_stereo(mel, ts, pk * (1 - pan), pk * pan)

        # Drums: 4-on-the-floor kick, snare on 2 & 4, crisp 16th hats
        for beat in range(4):
            tb = t_bar + beat * BEAT
            if tb >= BRK - 0.05:
                break
            add_stereo(drums, tb, synth_kick(punch=150, base=45, gain=0.88))
            kick_times.append(tb)
            if beat in (1, 3):
                add_stereo(drums, tb, synth_snare(gain=0.52, clap=False))
                add_stereo(drums, tb + 0.004, synth_snare(gain=0.25, clap=True))
            for sub in range(4):
                th = tb + sub * (BEAT / 4.0)
                if th >= BRK - 0.05:
                    break
                if sub == 2:
                    add_stereo(drums, th, synth_hat(gain=0.16, open_hat=(beat == 3)))
                elif sub in (1, 3):
                    add_stereo(drums, th, synth_hat(gain=0.07))

    # Impact drops at bar(1) (collapse!) and FIN (grand reveal)
    add_stereo(drums, B0 + BAR, synth_sub_drop(dur=1.2, gain=0.58))
    add_stereo(mel, BRK - 0.25, synth_riser(FIN - BRK + 0.25, gain=0.28))

    # Finale chord resolution (19.25s..24.0s): lush F#m9 -> Aadd9 shimmer
    add_stereo(drums, FIN, synth_sub_drop(dur=1.6, gain=0.62))
    add_stereo(drums, FIN, synth_kick(gain=0.85))
    kick_times.append(FIN)
    fl, fr = synth_pad_chord([54, 57, 61, 64, 68, 73], 4.6, gain=0.24, bright=2600)
    add_stereo(mel, FIN, fl, fr)
    # Gentle crystalline chime notes on finale
    for i, nm in enumerate([73, 76, 78, 81]):
        pk = synth_pluck(nm, dur=1.4, gain=0.14, bright=4200)
        add_stereo(mel, FIN + i * (BEAT * 0.5), pk * 0.6, pk * 0.4)

    mel = ping_pong_delay(mel, BEAT * 0.75, feedback=0.28, wet=0.20)
    mel = apply_sidechain(mel, kick_times, depth=0.42)
    mix = stereo_reverb(mel, decay=1.6, wet=0.25) + stereo_reverb(drums, decay=0.6, wet=0.08)
    master_and_save(mix, BUILD / "bgm_synthwave.wav")


# ========================================================================
# TRACK 2: Upbeat Funky Rhodes / Future Pop (for heron-promo-24s-kinetic-editorial)
# Key: C major / A minor (Fmaj9 -> G13 -> Em7 -> Am9)
# ========================================================================
def build_upbeat():
    mel = np.zeros((N, 2))
    drums = np.zeros((N, 2))
    kick_times = []

    chords = [
        ([53, 57, 60, 64, 67], 41),  # Fmaj9
        ([55, 59, 62, 64, 69], 43),  # G13
        ([52, 55, 59, 62, 67], 40),  # Em7
        ([57, 60, 64, 67, 71], 45),  # Am9
    ]

    # Intro playful Rhodes stab + snap countdown (0..3.43s)
    for i, m in enumerate([64, 67, 72, 76]):
        t_st = 0.12 + i * (BEAT * 0.5)
        pk = synth_pluck(m, dur=0.45, gain=0.22, bright=4400)
        add_stereo(mel, t_st, pk * 0.55, pk * 0.45)
    rl, rr = synth_rhodes_chord(chords[0][0], 1.6, gain=0.26)
    add_stereo(mel, B0, rl, rr)
    for beat in range(4):
        tb = B0 + beat * BEAT
        if beat in (1, 3):
            add_stereo(drums, tb, synth_snare(gain=0.44, clap=True))
    add_stereo(mel, B0 + BAR - 0.6, synth_riser(0.6, gain=0.18))

    # Main bouncy groove (bars 1..6.6 up to BRK)
    hook_melody = [
        (0.0, 76), (0.5, 79), (1.0, 81), (1.75, 79), (2.5, 76), (3.0, 74), (3.5, 72),
        (0.0, 74), (0.5, 76), (1.0, 79), (1.75, 76), (2.5, 74), (3.25, 72),
    ]
    for b_idx in range(1, 8):
        t_bar = B0 + b_idx * BAR
        if t_bar >= BRK - 0.08:
            break
        chord, bass_m = chords[(b_idx - 1) % len(chords)]

        # Syncopated Rhodes hits (beats 0, 1.5, 2.75)
        for off, d_hit in [(0.0, 1.15), (1.5, 0.95), (2.75, 1.05)]:
            th = t_bar + off * BEAT
            if th >= BRK - 0.08:
                break
            rl, rr = synth_rhodes_chord(chord, min(d_hit * BEAT, BRK - th + 0.1), gain=0.27)
            add_stereo(mel, th, rl, rr)

        # Groovy funky bassline
        bass_pat = [(0.0, 0, 0.45), (0.75, 0, 0.35), (1.5, 12, 0.4), (2.0, 7, 0.45), (2.75, 0, 0.4), (3.5, 10, 0.35)]
        for off, semi, bd in bass_pat:
            tb = t_bar + off * BEAT
            if tb >= BRK - 0.05:
                break
            add_stereo(mel, tb, synth_bass(bass_m + semi, bd * BEAT, gain=0.40, funky=True))

        # Playful bell/marimba hook
        seg = hook_melody[:7] if b_idx % 2 == 1 else hook_melody[7:]
        for off, nm in seg:
            tm = t_bar + off * BEAT
            if tm >= BRK - 0.05:
                break
            pk = synth_pluck(nm, dur=0.35, gain=0.18, bright=4800)
            pan = 0.35 if (int(off * 4) % 2 == 0) else 0.65
            add_stereo(mel, tm, pk * (1 - pan), pk * pan)

        # Tight pop-funk drums: kick on 0, 1.5, 2.5; crisp clap/snare on 1 & 3; groovy hats
        for off in [0.0, 1.5, 2.5]:
            tk = t_bar + off * BEAT
            if tk < BRK - 0.05:
                add_stereo(drums, tk, synth_kick(punch=165, base=52, dur=0.22, gain=0.86))
                kick_times.append(tk)
        for off in [1.0, 3.0]:
            ts = t_bar + off * BEAT
            if ts < BRK - 0.05:
                add_stereo(drums, ts, synth_snare(gain=0.46, clap=True))
                add_stereo(drums, ts + 0.002, synth_snare(gain=0.22, clap=False))
        for step in range(8):
            th = t_bar + step * (BEAT / 2.0)
            if th < BRK - 0.05:
                add_stereo(drums, th, synth_hat(gain=0.14 if step % 2 == 1 else 0.08, open_hat=(step == 7)))

    # Rapid Flash hits during 18.6s..21.3s (matching the 4 flash words: 收拢 / 分发 / 升级 / 只留一份)
    flash_dur = 21.3 - BRK
    flash_chords = [
        [60, 64, 67, 71],  # Cmaj7
        [62, 65, 69, 72],  # Dm7
        [64, 67, 71, 74],  # Em7
        [60, 64, 67, 72, 76],  # Cmaj9 resolve
    ]
    for i in range(4):
        tf = BRK + i * (flash_dur / 4.0)
        add_stereo(drums, tf, synth_kick(punch=170, base=50, gain=0.90))
        add_stereo(drums, tf, synth_snare(gain=0.42, clap=True))
        kick_times.append(tf)
        rl, rr = synth_rhodes_chord(flash_chords[i], 0.85, gain=0.30)
        add_stereo(mel, tf, rl, rr)

    # End Poster bright chime resolution (21.3s..24.0s)
    rl, rr = synth_rhodes_chord([48, 55, 60, 64, 67, 71, 76], 2.6, gain=0.32)
    add_stereo(mel, 21.3, rl, rr)
    add_stereo(drums, 21.3, synth_kick(gain=0.80))
    for i, nm in enumerate([72, 76, 79, 84]):
        pk = synth_pluck(nm, dur=1.2, gain=0.16, bright=5200)
        add_stereo(mel, 21.3 + i * 0.14, pk * 0.45, pk * 0.55)

    mel = ping_pong_delay(mel, BEAT * 0.5, feedback=0.22, wet=0.16)
    mel = apply_sidechain(mel, kick_times, depth=0.32)
    mix = stereo_reverb(mel, decay=1.1, wet=0.18) + stereo_reverb(drums, decay=0.45, wet=0.07)
    master_and_save(mix, BUILD / "bgm_upbeat.wav")


if __name__ == "__main__":
    build_synthwave()
    build_upbeat()
