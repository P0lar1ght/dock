// 成片的响度：按 ITU-R BS.1770 量（K 加权 + 门限），拉到同一档。
// 没配音的片子只有配乐和音效，按「给人声让路」的音量混出来轻得听不见；有配音的本来就在这一档，几乎不动。

/** 目标响度（LUFS）和峰值上限。 */
const TARGET = -17;
const CEILING = 0.96;

/** 48 kHz 的 K 加权：高频搁架 + 低切。 */
const FILTERS = [
  { b: [1.53512485958697, -2.69169618940638, 1.19839281085285], a: [-1.69065929318241, 0.73248077421585] },
  { b: [1, -2, 1], a: [-1.99004745483398, 0.99007225036621] },
] as const;

/** 整段的响度（LUFS，48 kHz）；全是静音给 -Infinity。 */
export function loudness(channels: readonly Float32Array[]): number {
  const hop = 4800;
  const n = Math.floor((channels[0]?.length ?? 0) / hop);
  const power = new Float64Array(n);
  for (const ch of channels) {
    const z = [0, 0, 0, 0];
    for (let k = 0; k < n; k++) {
      let sum = 0;
      for (let i = k * hop; i < (k + 1) * hop; i++) {
        let x = ch[i];
        for (let f = 0; f < 2; f++) {
          const { b, a } = FILTERS[f];
          const y = b[0] * x + z[f * 2];
          z[f * 2] = b[1] * x - a[0] * y + z[f * 2 + 1];
          z[f * 2 + 1] = b[2] * x - a[1] * y;
          x = y;
        }
        sum += x * x;
      }
      power[k] += sum / hop;
    }
  }
  // 400 毫秒一块，每 100 毫秒起一块。
  const blocks: number[] = [];
  for (let k = 0; k + 4 <= n; k++) blocks.push((power[k] + power[k + 1] + power[k + 2] + power[k + 3]) / 4);
  const lufs = (p: number) => -0.691 + 10 * Math.log10(p);
  const mean = (v: number[]) => v.reduce((s, p) => s + p, 0) / v.length;
  const heard = blocks.filter((p) => lufs(p) > -70);
  if (!heard.length) return -Infinity;
  const gate = lufs(mean(heard)) - 10;
  return lufs(mean(heard.filter((p) => lufs(p) > gate)));
}

/** 原地拉到目标响度；峰值不破上限，静音不动。 */
export function level(channels: readonly Float32Array[]): void {
  const now = loudness(channels);
  if (now === -Infinity) return;
  let peak = 0;
  for (const ch of channels) for (const v of ch) peak = Math.max(peak, Math.abs(v));
  const gain = Math.min(10 ** ((TARGET - now) / 20), CEILING / peak);
  for (const ch of channels) for (let i = 0; i < ch.length; i++) ch[i] *= gain;
}
