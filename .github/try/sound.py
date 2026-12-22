# Temporary: plays signals with the installed program through "Scream", a sound card made of software
# that sends the bytes it is given over the network, and compares them with the file.
import json, os, socket, subprocess, sys, threading, time
import numpy as np
from scipy.signal import firwin, fftconvolve, resample_poly

SECS = 8.0

def signal(rate, bits, ch=2):
    """Noise up to 16 kHz, different in each channel, that never repeats: every fault shows."""
    g = np.random.default_rng(rate + bits + ch)
    x = g.uniform(-1, 1, (int(rate * SECS), ch))
    if rate > 34000:
        h = firwin(1023, 16000, fs=rate, window=('kaiser', 12))
        x = np.stack([fftconvolve(x[:, c], h, 'same') for c in range(ch)], 1)
    x *= 0.4 / np.abs(x).max()
    ramp = np.minimum(1, np.minimum(np.arange(len(x)), np.arange(len(x))[::-1]) / (rate * 0.02))
    full = 1 << (bits - 1)
    return np.round(x * ramp[:, None] * full).astype(np.int64)

def write_wav(path, x, rate, bits):
    n, ch = bits // 8, x.shape[1]
    raw = x.astype('<i4').reshape(-1).view(np.uint8).reshape(-1, 4)[:, :n].tobytes()
    guid = bytes.fromhex('0100000000001000800000aa00389b71')
    fmt = (0xFFFE).to_bytes(2, 'little') + ch.to_bytes(2, 'little') + rate.to_bytes(4, 'little') + (rate * ch * n).to_bytes(4, 'little') + (ch * n).to_bytes(2, 'little') + bits.to_bytes(2, 'little')
    fmt += (22).to_bytes(2, 'little') + bits.to_bytes(2, 'little') + {1: 4, 2: 3, 6: 0x3F, 8: 0x63F}[ch].to_bytes(4, 'little') + guid
    with open(path, 'wb') as f:
        f.write(b'RIFF' + (4 + 8 + len(fmt) + 8 + len(raw)).to_bytes(4, 'little') + b'WAVEfmt ' + len(fmt).to_bytes(4, 'little') + fmt + b'data' + len(raw).to_bytes(4, 'little') + raw)

class Listener:
    def __init__(self, port=4010):
        s = self.s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 64 << 20)
        s.bind(('', port))
        for ip in {'127.0.0.1', *(a[4][0] for a in socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET))}:
            try: s.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, socket.inet_aton('239.255.77.77') + socket.inet_aton(ip))
            except OSError as e: print('  ', ip, e)
        s.settimeout(0.2)
        self.got, self.stop = [], False
        self.t = threading.Thread(target=self.run); self.t.start()
    def run(self):
        while not self.stop:
            try: self.got.append(self.s.recv(4096))
            except socket.timeout: pass
    def close(self):
        self.stop = True; self.t.join(); self.s.close()
        out = []
        for p in self.got:
            if len(p) < 6: continue
            if not out or out[-1][0] != p[:5]: out.append((p[:5], []))
            out[-1][1].append(p[5:])
        return [((44100 if h[0] & 0x80 else 48000) * (h[0] & 0x7F), h[1], h[2], h[3] | h[4] << 8, b''.join(d)) for h, d in out]

def whole(data, bits, ch):
    n = bits // 8
    b = np.frombuffer(data[:len(data) // (n * ch) * n * ch], np.uint8).reshape(-1, n)
    v = np.zeros((len(b), 4), np.uint8); v[:, 4 - n:] = b
    return (v.reshape(-1).view('<i4').astype(np.int64) >> (32 - bits)).reshape(-1, ch)

def follow(src, rec, rate, exact):
    """Goes through the source in pieces of 20 ms, and finds each of them in the recording."""
    w, size = rate // 50, 1 << int(np.ceil(np.log2(len(rec) + rate)))
    R = np.fft.rfft(rec[:, 0], size)
    at, rest, level = [], [], []
    for a in range(0, len(src) - w, w):
        s = src[a:a + w]
        k = np.fft.irfft(R * np.conj(np.fft.rfft(s[:, 0], size)), size)[:len(rec) - w]
        i = int(np.argmax(k)); seg = rec[i:i + w]
        g = float((seg * s).sum() / max((s * s).sum(), 1e-30))
        at.append(i - a); level.append(g)
        rest.append(0.0 if exact and np.array_equal(seg, s) else float(np.sqrt(((seg - g * s) ** 2).mean() / max((s ** 2).mean(), 1e-30))))
    return np.array(at), np.array(rest), np.array(level), w / rate

def db(x): return 20 * np.log10(max(abs(x), 1e-9))

def compare(x, rate, bits, parts):
    for r, b, ch, mask, data in parts:
        y = whole(data, b, ch)
        head = f'   {r} Hz, {b} bit, {ch} channels ({mask:#x}), {len(y) / r:.2f} s'
        if not len(y) or not np.abs(y).max(): print(head + ': silence'); continue
        if ch != x.shape[1]: print(head + ': another number of channels'); continue
        if r == rate and b >= bits:
            z = y >> (b - bits) if not (y & ((1 << (b - bits)) - 1)).any() else None
            if z is not None:
                at, rest, level, step = follow(x.astype(float), z.astype(float), rate, True)
                same = rest == 0
                print(head + f': {same.mean() * 100:.2f} % of {len(rest)} pieces are the very same bits; others at {[round(i * step, 2) for i in np.flatnonzero(~same)][:12]} s; moved {sorted({int(v - at[len(at) // 2]) for v in at})[:12]}')
                continue
        s = x / (1 << (bits - 1)); q = y / (1 << (b - 1))
        if r != rate:
            g = np.gcd(r, rate); s = resample_poly(s, r // g, rate // g, window=('kaiser', 14.0))
            # Two conversions may differ by a part of a sample, which is no fault.
            n = min(1 << 17, len(s)); m = len(s) // 2 - n // 2
            size = 1 << int(np.ceil(np.log2(len(q) + n)))
            d = int(np.argmax(np.fft.irfft(np.fft.rfft(q[:, 0], size) * np.conj(np.fft.rfft(s[m:m + n, 0], size)), size)[:len(q)]))
            win = np.hanning(n); A, B = np.fft.rfft(s[m:m + n, 0] * win), np.fft.rfft(np.resize(q[d:d + n, 0], n) * win)
            f = np.arange(len(A)) / n; use = (f * r > 200) & (f * r < 0.3 * min(r, rate)); part = 0.0
            for _ in range(4):
                X = (B * np.conj(A * np.exp(-2j * np.pi * f * part)))[use]
                part -= float(np.sum(np.angle(X) * np.abs(X) * f[use]) / np.sum(np.abs(X) * f[use] ** 2)) / (2 * np.pi)
            g = np.arange(len(s) // 2 + 1) / len(s)
            s = np.stack([np.fft.irfft(np.fft.rfft(s[:, k]) * np.exp(-2j * np.pi * g * part), len(s)) for k in range(ch)], 1)
        at, rest, level, step = follow(s, q, r, False)
        usual = np.median(rest[2:-2])
        bad = [round(i * step, 2) for i in np.flatnonzero(rest > max(usual * 6, 1e-3))]
        print(head + f': difference {db(usual):.1f} dB (worst {db(rest[2:-2].max()):.1f}), level {db(np.median(level)):+.4f} dB, disturbed at {bad[:12]}, moved {sorted({int(v - at[len(at) // 2]) for v in at})[:12]}')

def main(out, exe):
    home, tmp = os.environ['VLC_RUST_HOME'], os.environ['RUNNER_TEMP']
    def one(name, rate, bits, settings, ch=2, load=0, codec=None):
        x = signal(rate, bits, ch); wav = os.path.join(tmp, f'{name}.wav'); write_wav(wav, x, rate, bits)
        if codec:
            coded = os.path.join(tmp, f'{name}.mka'); subprocess.run([os.path.join(os.environ['FFMPEG_DIR'], 'bin', 'ffmpeg.exe'), '-v', 'error', '-y', '-i', wav, '-c:a', codec, '-b:a', '640k', coded]); wav = coded
        json.dump({'autoplay_folder': False, 'resume': 'Never', **settings}, open(os.path.join(home, 'settings.json'), 'w'))
        ear = Listener(); burn = [subprocess.Popen([sys.executable, '-c', 'while True: pass']) for _ in range(load)]
        log = os.path.join(out, f'snd-{name}.txt')
        with open(log, 'w') as f:
            p = subprocess.Popen([exe, '-v', '--new-window', '--play-and-exit', wav], stderr=f, stdout=f)
            try: p.wait(SECS + 15)
            except subprocess.TimeoutExpired: print('  did not end'); p.kill()
        time.sleep(0.4)
        for b in burn: b.kill()
        print(f'[{name}] {rate} Hz, {bits} bit, {ch} channels'); compare(x, rate, bits, ear.close())
        for l in open(log, errors='replace'):
            if any(w in l for w in ('audio', 'sound', 'Dolby', 'WARN')): print('     ' + l.strip()[:200])
        sys.stdout.flush()
    own = {'audio_exclusive': True}; n = (os.cpu_count() or 4) * 3
    one('shared-48', 48000, 24, {}); one('shared-44', 44100, 16, {}); one('shared-96', 96000, 24, {})
    one('own-44', 44100, 16, own); one('own-48', 48000, 24, own); one('own-96', 96000, 24, own); one('own-192', 192000, 24, own); one('own-22', 22050, 16, own)
    one('own-51', 48000, 24, own, 6); one('shared-51', 48000, 24, {}, 6)
    one('dolby-refused', 48000, 24, {'passthrough': 'Spdif'}, codec='ac3'); one('dolby-refused-own', 48000, 24, {'passthrough': 'Spdif', **own}, codec='ac3')
    one('busy-shared', 48000, 24, {}, 2, n); one('busy-own', 48000, 24, own, 2, n)

if __name__ == '__main__' and len(sys.argv) > 2:
    main(sys.argv[1], sys.argv[2])
