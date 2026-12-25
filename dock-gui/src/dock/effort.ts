// 推理强度的档位：叫什么、一句说明、画面多「热」。
// 热度按档位的意思定，不按第几格：3 档模型的「高」和 5 档模型的「高」看起来一样。

export interface EffortStop {
  /** 发给 Dock 的值；空字符串 = 回到模型自己的默认。 */
  id: string;
  name: string;
  say: string;
  /** 0–1；「极致」超过 1，颜色再往金色走一段。 */
  heat: number;
}

const LEVELS: Record<string, Omit<EffortStop, "id">> = {
  "": { name: "默认", say: "交给模型自己定", heat: 0.1 },
  none: { name: "关", say: "不多想，直接答", heat: 0 },
  minimal: { name: "极低", say: "几乎不想", heat: 0.12 },
  low: { name: "低", say: "很快，简单的事", heat: 0.22 },
  medium: { name: "中", say: "平时够用", heat: 0.42 },
  high: { name: "高", say: "多想一会儿", heat: 0.62 },
  xhigh: { name: "极高", say: "难题，会慢一些", heat: 0.82 },
  max: { name: "最高", say: "想到底，最慢也最贵", heat: 1 },
  ultra: { name: "极致", say: "不计时间和花费", heat: 1.15 },
};

export const effortName = (id: string): string => LEVELS[id]?.name ?? id;

/**
 * 滑杆上从左到右的档位。
 *
 * - `fallback`：模型自己的默认（网关的 `reasoning.default`）。空 = 默认不是某一档，单独给一格「默认」；
 *   是某一档就不多给，默认就是那一格。老 Dock 不报这个字段：回不去默认，只有正停在默认上才列。
 * - `current` 不在模型的档位里也列出来，不然滑块没地方停。
 * - 不认识的名字（模型自己起的）热度取两边的中间。
 */
export function effortStops(options: readonly string[], current: string, fallback?: string): EffortStop[] {
  const ids = options.filter((id) => id !== "");
  if (current && !ids.includes(current)) {
    const heat = LEVELS[current]?.heat ?? Infinity;
    const at = ids.findIndex((id) => (LEVELS[id]?.heat ?? -1) > heat);
    ids.splice(at < 0 ? ids.length : at, 0, current);
  }
  const heats = ids.map((id) => LEVELS[id]?.heat);
  const stops = ids.map((id, i): EffortStop => {
    const known = LEVELS[id];
    if (known) return { id, ...known };
    let lo = i - 1;
    while (lo >= 0 && heats[lo] === undefined) lo--;
    let hi = i + 1;
    while (hi < ids.length && heats[hi] === undefined) hi++;
    const from = lo < 0 ? 0 : heats[lo]!;
    const to = hi < ids.length ? heats[hi]! : Math.max(1, from);
    return { id, name: id, say: "", heat: from + ((to - from) * (i - lo)) / (hi - lo) };
  });
  return fallback === "" || current === "" ? [{ id: "", ...LEVELS[""] }, ...stops] : stops;
}
