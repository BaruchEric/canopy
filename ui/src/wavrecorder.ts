/** Records a microphone as a WAV clip through Web Audio, for a browser whose
 *  MediaRecorder gives an empty clip. WebKitGTK's does in 2.50 and 2.52, and
 *  the Linux app carries 2.50 (docs/architecture.md, "Native apps"). It has
 *  the parts of MediaRecorder that recorder.ts uses. */

/** what speech models work with, and a quarter of a wide-band clip's size */
export const WAV_RATE = 16_000;

/** Samples between -1 and 1 at another rate. Each new sample is the mean of
 *  the ones it stands for, which keeps most of what the lower rate cannot
 *  hold from coming back as noise. */
export function toRate(from: Float32Array, rate: number, to: number): Float32Array {
  if (rate <= to) return from;
  const step = rate / to;
  const out = new Float32Array(Math.floor(from.length / step));
  for (let i = 0; i < out.length; i++) {
    const start = Math.floor(i * step);
    const end = Math.min(from.length, Math.max(start + 1, Math.floor((i + 1) * step)));
    let sum = 0;
    for (let j = start; j < end; j++) sum += from[j] ?? 0;
    out[i] = sum / (end - start);
  }
  return out;
}

/** One channel of samples as a 16-bit WAV file. */
export function wavOf(samples: Float32Array, rate: number): ArrayBuffer {
  const data = samples.length * 2;
  const buf = new ArrayBuffer(44 + data);
  const v = new DataView(buf);
  const word = (at: number, s: string) => {
    for (let i = 0; i < s.length; i++) v.setUint8(at + i, s.charCodeAt(i));
  };
  word(0, "RIFF");
  v.setUint32(4, 36 + data, true);
  word(8, "WAVEfmt ");
  v.setUint32(16, 16, true);
  v.setUint16(20, 1, true); // plain samples
  v.setUint16(22, 1, true); // one channel
  v.setUint32(24, rate, true);
  v.setUint32(28, rate * 2, true);
  v.setUint16(32, 2, true);
  v.setUint16(34, 16, true);
  word(36, "data");
  v.setUint32(40, data, true);
  samples.forEach((s, i) => v.setInt16(44 + i * 2, Math.round(Math.max(-1, Math.min(1, s)) * 0x7fff), true));
  return buf;
}

export class WavRecorder {
  readonly mimeType = "audio/wav";
  state: RecordingState = "inactive";
  ondataavailable: ((e: { data: Blob }) => void) | null = null;
  onstop: (() => void) | null = null;
  onerror: (() => void) | null = null;
  readonly stream: MediaStream;
  private ctx: AudioContext | null = null;
  private readonly parts: Float32Array[] = [];

  constructor(stream: MediaStream) {
    this.stream = stream;
  }

  start(): void {
    const ctx = new AudioContext();
    this.ctx = ctx;
    this.state = "recording";
    const from = ctx.createMediaStreamSource(this.stream);
    // An audio worklet would need a script file of its own. This runs on the
    // page's thread, which a clip of speech does not strain.
    const tap = ctx.createScriptProcessor(4096, 1, 1);
    tap.onaudioprocess = (e) => {
      if (this.state === "recording") this.parts.push(toRate(e.inputBuffer.getChannelData(0).slice(), ctx.sampleRate, WAV_RATE));
    };
    from.connect(tap);
    // it only runs while it leads somewhere, and it plays silence
    tap.connect(ctx.destination);
    ctx.resume().catch(() => {
      this.end();
      this.onerror?.();
    });
  }

  stop(): void {
    if (this.state === "inactive") return;
    const rate = Math.min(this.ctx?.sampleRate ?? WAV_RATE, WAV_RATE);
    this.end();
    const all = new Float32Array(this.parts.reduce((n, p) => n + p.length, 0));
    let at = 0;
    for (const p of this.parts) {
      all.set(p, at);
      at += p.length;
    }
    // MediaRecorder tells after stop() returns, and so does this
    queueMicrotask(() => {
      if (all.length > 0) this.ondataavailable?.({ data: new Blob([wavOf(all, rate)], { type: this.mimeType }) });
      this.onstop?.();
    });
  }

  private end(): void {
    this.state = "inactive";
    void this.ctx?.close().catch(() => undefined);
    this.ctx = null;
  }
}
