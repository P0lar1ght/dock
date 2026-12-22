// 谁是谁：会话、子代理各是一个人。按预设 / 来历 / 角色名认打扮（一眼认出是谁），同一种里按 id 换发型、
// 衣服颜色——一屋子会话不会长得都一样，同一个会话在 2D 节点和 1D 舞台里是同一个人。
// 只在 GUI 里按名字对应，不往预设里加键。人怎么画在 dock-core/sketch。测试在 dock-gui/test/figure.test.ts。

import type { Lineage } from "dock-core";
import { hash, type Look, type Role } from "dock-core/sketch";

export interface Person {
  role: Role;
  look: Partial<Look>;
  /** 眨眼、呼吸错开用。 */
  id: number;
}

const DRESS: readonly [RegExp, Role][] = [
  [/review|审查|审阅|verif|核对/i, "detective"],
  [/warden|guard|守望|安全|secur/i, "police"],
  [/master|总控|总管|orchestr/i, "boss"],
  [/test|测试|experiment|实验|数据|analy/i, "scientist"],
  [/design|设计|画|draw|canvas|\bui\b/i, "designer"],
  [/plan|计划|产品|\bpm\b/i, "pm"],
  [/debug|排查|修复|诊断/i, "doctor"],
  [/brows|web|浏览|桌面|\bcua\b/i, "astronaut"],
  [/explore|research|search|调研|研究|搜索|探索/i, "student"],
  [/cron|schedul|loop|watch|定时|巡检/i, "grandpa"],
  [/doc|write|写作|文档|翻译|teach|教|讲/i, "teacher"],
  [/deploy|ops|build|运维|部署|构建/i, "engineer"],
  [/code|coding|dev|cordis|编码|开发|编程/i, "dev"],
];
const dressOf = (name: string): Role | null => DRESS.find(([re]) => re.test(name))?.[1] ?? null;

/** 没有专门打扮的：都是 Dock 自己人（围巾 + 毛衣）。发型和颜色按 id 换。 */
const HAIR: readonly Look["hair"][] = ["messy", "bob", "side", "tail", "curly", "short", "bun", "long", "spiky"];
const HAIR_COLOR = ["#5c4a3d", "#343a40", "#8a5a2b", "#6b4226", "#c08b5c", "#495057"];
const SWEATER = ["#8ce0d3", "#a5d8ff", "#ffd8a8", "#d0bfff", "#b2f2bb", "#ffc9c9", "#ffec99", "#fcc2d7"];
const SCARF = ["#ff922b", "#e03131", "#7048e8", "#1971c2", "#2f9e44", "#f59f00", "#c2255c"];
const pick = <T,>(list: readonly T[], n: number): T => list[Math.floor(n) % list.length];
/** 同一身打扮里各人不一样的地方：认得出是干什么的，也分得清是哪一个。 */
function varied(role: Role, n: number): Partial<Look> {
  const hair = { hair: pick(HAIR, n), hairColor: pick(HAIR_COLOR, n / 9) };
  if (role === "host") return { ...hair, color: pick(SWEATER, n / 7), extraColor: pick(SCARF, n / 5) };
  // 写代码的最多（默认就是编码）：耳机、眼镜都在，发型、卫衣、耳机颜色各是各的。
  if (role === "dev") return { ...hair, color: pick(SWEATER, n / 7), hatColor: pick(SCARF, n / 5), glasses: n % 3 === 0 ? "" : n % 3 === 1 ? "square" : "round" };
  return { hairColor: hair.hairColor };
}

const known = new Map<string, Person>();
/** 同一个人回同一个对象：画他的组件按引用认换没换人。 */
function remember(key: string, make: () => Person): Person {
  let p = known.get(key);
  if (!p) known.set(key, (p = make()));
  return p;
}

/** 会话是谁；`key` 是它在画布上的键（主机 + 会话 id）。模型 / 工作流 / 插件分出来的矮一截。 */
export function personOf(s: { preset: string; presetId: string | null; lineage: Pick<Lineage, "by"> | null }, key: string): Person {
  return remember(`${key}\n${s.presetId}\n${s.preset}\n${s.lineage?.by}`, () => sessionPerson(s.preset, s.presetId, s.lineage, key));
}
export function sessionPerson(preset: string, presetId: string | null, lineage: Pick<Lineage, "by"> | null, key: string): Person {
  const n = hash(key);
  const small = lineage && lineage.by !== "user" ? { size: 0.8 } : {};
  const role = dressOf(`${presetId ?? ""} ${preset}`) ?? "host";
  return { role, look: { ...varied(role, n), ...small }, id: n % 97 };
}

const KIDS: readonly Role[] = ["kid", "girl", "robot", "cat", "rabbit", "fox", "panda", "bear"];
/** 子代理是谁：有专门打扮的穿那一身（小一号），没有的是小孩、小机器人、小动物。 */
export function agentPerson(roleName: string, key: string): Person {
  return remember(`agent\n${key}\n${roleName}`, () => {
    const n = hash(key);
    const role = dressOf(roleName) ?? pick(KIDS, n);
    return { role, look: { size: role === "kid" || role === "girl" ? 0.76 : 0.72 }, id: n % 97 };
  });
}
