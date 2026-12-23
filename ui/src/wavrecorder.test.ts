import { describe, expect, test } from "bun:test";
import { toRate, wavOf } from "./wavrecorder";

describe("wavrecorder", () => {
  test("a clip is brought down to the lower rate and keeps its length in time", () => {
    const tone = Float32Array.from({ length: 48_000 }, (_, i) => Math.sin((2 * Math.PI * 440 * i) / 48_000));
    const low = toRate(tone, 48_000, 16_000);
    expect(low.length).toBe(16_000);
    // 440 Hz crosses zero 880 times a second
    let crossings = 0;
    for (let i = 1; i < low.length; i++) if ((low[i - 1] ?? 0) < 0 !== (low[i] ?? 0) < 0) crossings++;
    expect(Math.abs(crossings - 880)).toBeLessThanOrEqual(2);
    expect(toRate(tone, 44_100, 16_000).length).toBe(Math.floor(48_000 / (44_100 / 16_000)));
  });

  test("a rate at or under the wanted one is left alone", () => {
    const some = new Float32Array([0.1, 0.2]);
    expect(toRate(some, 8_000, 16_000)).toBe(some);
  });

  test("the file's header names its rate and size, and a loud sample is cut, not wrapped", () => {
    const v = new DataView(wavOf(new Float32Array([0, 2, -2]), 16_000));
    const word = (at: number) => String.fromCharCode(...[0, 1, 2, 3].map((i) => v.getUint8(at + i)));
    expect([word(0), word(8), word(12), word(36)]).toEqual(["RIFF", "WAVE", "fmt ", "data"]);
    expect(v.byteLength).toBe(50);
    expect([v.getUint32(4, true), v.getUint32(24, true), v.getUint32(28, true), v.getUint32(40, true)]).toEqual([42, 16_000, 32_000, 6]);
    expect([44, 46, 48].map((at) => v.getInt16(at, true))).toEqual([0, 32_767, -32_767]);
  });
});
