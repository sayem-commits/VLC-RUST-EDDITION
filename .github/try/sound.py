# Temporary: plays signals with the installed program through a virtual cable, records the other end of
# it and looks for anything that was lost, added or changed.
import json, os, subprocess, sys, threading, time
import numpy as np
from scipy.signal import firwin, fftconvolve, resample_poly

SECS = 8.0

def signal(rate, bits):
    """Noise up to 16 kHz, different on both sides, that never repeats: every fault shows."""
    g = np.random.default_rng(rate + bits)
    x = g.uniform(-1, 1, (int(rate * SECS), 2))
    if rate > 34000:
        h = firwin(1023, 16000, fs=rate, window=('kaiser', 12))
        x = np.stack([fftconvolve(x[:, c], h, 'same') for c in (0, 1)], 1)
    x *= 0.4 / np.abs(x).max()
    ramp = np.minimum(1, np.minimum(np.arange(len(x)), np.arange(len(x))[::-1]) / (rate * 0.02))
    full = 1 << (bits - 1)
    return np.round(x * ramp[:, None] * full) / full

def write_wav(path, x, rate, bits):
    n = bits // 8
    v = np.round(x * (1 << (bits - 1))).astype('<i4').reshape(-1)
    raw = v.view(np.uint8).reshape(-1, 4)[:, :n].tobytes()
    ch = x.shape[1]
    with open(path, 'wb') as f:
        f.write(b'RIFF' + (36 + len(raw)).to_bytes(4, 'little') + b'WAVEfmt ' + (16).to_bytes(4, 'little') + (1).to_bytes(2, 'little') + ch.to_bytes(2, 'little') + rate.to_bytes(4, 'little')
                + (rate * ch * n).to_bytes(4, 'little') + (ch * n).to_bytes(2, 'little') + bits.to_bytes(2, 'little') + b'data' + len(raw).to_bytes(4, 'little') + raw)

def compare(src, rec, rs, rr, bits):
    """What became of `src` in `rec`, in a few words."""
    exact = rs == rr
    if not exact:
        g = np.gcd(rs, rr)
        src = resample_poly(src, rr // g, rs // g, window=('kaiser', 14.0))
    if np.abs(rec).max() < 1e-4:
        return 'SILENT'
    size = 1 << int(np.ceil(np.log2(len(src) + len(rec))))
    c = np.fft.irfft(np.fft.rfft(rec[:, 0], size) * np.conj(np.fft.rfft(src[:, 0], size)))
    d = int(np.argmax(np.abs(c)))
    d = d - size if d > size // 2 else d
    if not exact:
        # Two conversions may differ by a part of a sample, which is no fault.
        lo = max(0, d)
        n = min(len(src) - (lo - d), len(rec) - lo)
        A, B = np.fft.rfft(src[lo - d:lo - d + n, 0]), np.fft.rfft(rec[lo:lo + n, 0])
        f = np.arange(len(A)) / n
        use = (f * rr > 200) & (f * rr < 0.6 * min(rs, 32000) / 2)
        part = 0.0
        for _ in range(4):
            X = (B * np.conj(A * np.exp(-2j * np.pi * f * part)))[use]
            part -= float(np.sum(np.angle(X) * np.abs(X) * f[use]) / np.sum(np.abs(X) * f[use] ** 2)) / (2 * np.pi)
        g = np.arange(len(src) // 2 + 1) / len(src)
        src = np.stack([np.fft.irfft(np.fft.rfft(src[:, k]) * np.exp(-2j * np.pi * g * part), len(src)) for k in (0, 1)], 1)
    # Piece by piece: how far it is shifted, and what remains when it is taken away.
    w, reach = rr // 50, 400
    shifts, rest, level = [], [], []
    for a in range(0, len(src) - w, w):
        s = src[a:a + w, 0]
        lo, hi = a + d - reach, a + d + reach + w
        if lo < 0 or hi > len(rec):
            continue
        r = rec[lo:hi, 0]
        k = np.correlate(r, s, 'valid')
        i = int(np.argmax(k))
        e = float(np.dot(s, s))
        if e < 1e-9:
            continue
        seg = rec[lo + i:lo + i + w]
        full = src[a:a + w]
        gain = float((seg * full).sum() / (full * full).sum())
        shifts.append(i - reach)
        level.append(gain)
        rest.append(float(np.sqrt(((seg - gain * full) ** 2).mean() / (full ** 2).mean())))
    if not shifts:
        return 'NOT FOUND'
    shifts, rest, level = np.array(shifts), np.array(rest), np.array(level)
    usual = np.median(rest)
    jumps = [(round(i * w / rr, 2), int(b - a)) for i, (a, b) in enumerate(zip(shifts, shifts[1:])) if a != b]
    bad = [round(i * w / rr, 2) for i, r in enumerate(rest) if r > max(usual * 8, 1e-3)]
    out = f'{len(shifts)} pieces, difference {20 * np.log10(max(usual, 1e-9)):.1f} dB (worst {20 * np.log10(max(rest.max(), 1e-9)):.1f}), level {20 * np.log10(max(np.median(level), 1e-9)):+.3f} dB, shifts {jumps[:12] or "none"}, disturbed {bad[:12] or "none"}'
    if exact:
        lo = max(0, d)
        n = min(len(src) - (lo - d), len(rec) - lo)
        a, b = src[lo - d:lo - d + n], rec[lo:lo + n]
        full = 1 << (bits - 1)
        same = np.round(b * full) == np.round(a * full)
        out += f', same to the last of {bits} bits: {same.mean() * 100:.3f} %'
    return out

def main(out, exe):
    import sounddevice as sd
    home = os.environ['VLC_RUST_HOME']
    print(sd.query_hostapis())
    api = next(i for i, a in enumerate(sd.query_hostapis()) if 'WASAPI' in a['name'])
    for i, d in enumerate(sd.query_devices()):
        if d['hostapi'] == api:
            print(i, d['name'], d['max_input_channels'], d['max_output_channels'], d['default_samplerate'])
    mic = next((i for i, d in enumerate(sd.query_devices()) if d['hostapi'] == api and d['max_input_channels'] > 0 and 'CABLE' in d['name']), None)
    if mic is None:
        print('no cable')
        return
    usual = int(sd.query_devices(mic)['default_samplerate'])

    def one(name, rate, bits, settings, load=0, extra=()):
        src = signal(rate, bits)
        wav = os.path.join(os.environ['RUNNER_TEMP'], f'{name}.wav')
        write_wav(wav, src, rate, bits)
        with open(os.path.join(home, 'settings.json'), 'w') as f:
            json.dump({'autoplay_folder': False, 'resume': 'Never', **settings}, f)
        rr, rec, how = usual, None, 'shared'
        for r, own in ([(rate, True)] if settings.get('audio_exclusive') else []) + [(usual, False)]:
            try:
                sd.check_input_settings(device=mic, channels=2, dtype='int32' if own else 'float32', samplerate=r, extra_settings=sd.WasapiSettings(exclusive=own))
                rec = sd.InputStream(device=mic, channels=2, dtype='int32' if own else 'float32', samplerate=r, latency=0.2, extra_settings=sd.WasapiSettings(exclusive=own))
                rr, how = r, 'exclusive' if own else 'shared'
                break
            except Exception as e:
                print(f'  recording at {r}, exclusive {own}: {e}')
        got, lost, stop = [], [0], threading.Event()
        def listen():
            with rec:
                while not stop.is_set():
                    b, over = rec.read(rr // 20)
                    got.append(b.copy())
                    lost[0] += bool(over)
        t = threading.Thread(target=listen); t.start()
        time.sleep(0.5)
        burn = [subprocess.Popen([sys.executable, '-c', 'while True: pass']) for _ in range(load)]
        log = os.path.join(out, f'snd-{name}.txt')
        with open(log, 'w') as f:
            p = subprocess.Popen([exe, '-v', '--new-window', '--play-and-exit', *extra, wav], stderr=f, stdout=f)
            try:
                p.wait(SECS + 12)
            except subprocess.TimeoutExpired:
                print('  did not end'); p.kill()
        time.sleep(0.5)
        for b in burn: b.kill()
        stop.set(); t.join(10)
        x = np.concatenate(got)
        x = x / 2147483648.0 if x.dtype == np.int32 else x.astype(float)
        print(f'[{name}] {rate} Hz {bits} bit, recorded {how} at {rr} Hz, {lost[0]} gaps in the recording')
        print('   ' + compare(src, x, rate, rr, bits))
        for l in open(log, errors='replace'):
            if 'audio' in l or 'sound' in l:
                print('   ' + l.strip())

    one('shared-48', 48000, 24, {})
    one('shared-44', 44100, 16, {})
    one('shared-96', 96000, 24, {})
    one('own-48', 48000, 24, {'audio_exclusive': True})
    one('own-44', 44100, 16, {'audio_exclusive': True})
    one('own-96', 96000, 24, {'audio_exclusive': True})
    one('own-22', 22050, 16, {'audio_exclusive': True})
    n = (os.cpu_count() or 4) * 3
    one('busy-shared', 48000, 24, {}, n)
    one('busy-own', 48000, 24, {'audio_exclusive': True}, n)

if __name__ == '__main__':
    if len(sys.argv) > 2:
        main(sys.argv[1], sys.argv[2])
