// 动画：分镜表 → 一条能播、能拖的片子。真实里一步要想十来秒，这里压到一两秒；动作给够时间看清。
//
// 边跑边放也是同一条：已经上台的镜头不动，后面的随到随排；没跑完的镜头播到 `hold` 就停在那儿演「正在做」，
// 等它完了再往下。纯函数式的状态，不碰 DOM。测试在 dock-gui/test/theater.test.ts。

import { cluesOf, firstLine, type Act, type Beat, type Clue, type Cls } from "./compile.ts";

/** `flip` = 连着翻了几样、都没有要紧的行，一口气带过。 */
export type ShotKind = Exclude<Beat["kind"], "act"> | Cls | "flip";

export interface Shot {
  kind: ShotKind;
  /** 这个镜头管着分镜表里的哪几条。 */
  keys: string[];
  /** 片子里的秒。 */
  t0: number;
  t1: number;
  /** 从 `t0` 起放这么久就到「等它做完」的地方。 */
  hold: number;
  open: boolean;
  /** 真实里的毫秒。 */
  r0: number;
  r1: number;
  act: Act | null;
  acts: Act[];
  text: string;
  think: string[];
  itemId: string;
  ok: boolean;
  /** 看着它一行行写完的：不再重写一遍。 */
  wrote: boolean;
}

export interface WallClue extends Clue {
  /** 什么时候上墙。 */
  t: number;
  /** 第几面墙：动手做了别的事，就换一面新的。 */
  wall: number;
}
/** 绳子上的一张小卡：连着的同一类收成一张，数着加。 */
export interface Peg {
  cls: Cls;
  t: number;
  bumps: { t: number; label: string }[];
  bad: boolean;
}

const HOLD: Partial<Record<ShotKind, number>> = { run: 1.65, edit: 0.6, kid: 1.5, think: 0.7, say: 0.9, tell: 0.9, idle: 0.5, ask: 0.8 };
const holdOf = (kind: ShotKind): number => HOLD[kind] ?? 0.6;
/** 片子超过这么多秒就整体快一点，最快到 `FASTEST`。 */
const LONG = 110;
const FASTEST = 0.5;
/** 动作多到这样：短短想一下的不单独放，连着的同一类也收成一个镜头。 */
const CROWDED = 30;
const FLIP_MAX = 6;
/** 一起派出去的几个人同台。 */
const KIDS_MAX = 4;
const clamp = (v: number, a: number, b: number) => Math.max(a, Math.min(b, v));
/** 找东西、看东西：线索墙还接着用。 */
export const isSeeking = (cls: Cls | undefined): boolean => cls === "look" || cls === "web";
const hasHot = (a: Act): boolean => a.rows.some((r) => r.hot);

function actSeconds(a: Act): number {
  switch (a.cls) {
    case "look":
      return hasHot(a) ? (a.scan ? 2.4 : 2.1) : 1.4;
    case "web":
      return a.image ? 2.6 : hasHot(a) ? 2.4 : 1.8;
    case "edit":
      return 1.4 + 0.5 * (a.fresh.length + Math.min(1, a.old.length)) + (a.rest.length > 2 ? 0.75 : 0);
    case "run":
      return !a.ok ? 3.4 : a.tests ? 2.9 : 2.5;
    case "commit":
      return 2;
    case "send":
      return a.title.startsWith("PR") ? 2.5 : 1.7;
    case "branch":
      return 1.7;
    case "kid":
      return 3.4;
    case "back":
      return 3;
    case "ask":
      return 2.8;
    case "desk":
      return a.image ? 2.6 : 2;
    default:
      return 2;
  }
}

/** 一个镜头放多久。 */
function secondsOf(kind: ShotKind, beats: Beat[], quick: number): number {
  const [b] = beats;
  switch (kind) {
    case "note":
      return clamp(1.9 + b.text.length / 45, 2.2, 3.6);
    case "think": {
      const read = b.think.reduce((n, s) => n + Math.max(0.8, s.length / 22), 0);
      return (0.6 + read) * Math.max(0.7, quick);
    }
    case "idle":
      return 0.8;
    case "say":
      return clamp(firstLine(b.text).length / 17 + 0.7, 1.2, 3.2) * Math.max(0.75, quick);
    case "tell":
      return clamp(b.text.length / 45, 3, 8);
    case "end":
      return 3;
    case "flip":
      return 0.55 + beats.length * 0.42 * Math.max(0.7, quick);
    default:
      return Math.max(holdOf(kind) + 0.6, actSeconds(b.act!) * quick);
  }
}

const kindOfBeat = (b: Beat): ShotKind => (b.kind === "act" ? b.act!.cls : b.kind);
/** 能收进一摞里的：跑完了、顺利、没有非看不可的。平时只收「看」，长任务里别的也收。 */
function flippable(b: Beat, crowded: boolean): boolean {
  if (b.kind !== "act" || b.open || !b.ok || b.act!.image) return false;
  const { cls, tests } = b.act!;
  return cls === "look" ? crowded || !hasHot(b.act!) : crowded && !tests && STACKS.has(cls);
}
const STACKS = new Set<Cls>(["web", "edit", "run", "tool", "desk", "memory"]);
const isKid = (b: Beat | undefined): boolean => b?.kind === "act" && b.act!.cls === "kid";

/** 连着几样没有要紧的行的「看」收成一个镜头；一起派出去的人也是。 */
function group(beats: Beat[], crowded: boolean): { kind: ShotKind; beats: Beat[] }[] {
  const out: { kind: ShotKind; beats: Beat[] }[] = [];
  for (const b of beats) {
    const last = out[out.length - 1];
    if (last && flippable(b, crowded) && flippable(last.beats[0], crowded) && last.beats[0].act!.cls === b.act!.cls && last.beats.length < FLIP_MAX) {
      last.beats.push(b);
      last.kind = "flip";
    } else if (last && isKid(b) && isKid(last.beats[0]) && last.beats.length < KIDS_MAX) last.beats.push(b);
    else out.push({ kind: kindOfBeat(b), beats: [b] });
  }
  return out;
}

function labelOf(cls: Cls, a: Act, n: number, files: Set<string>): string {
  switch (cls) {
    case "look":
      return `${n} 处`;
    case "edit":
      return files.size > 1 ? `${files.size} 个文件` : ([...files][0] ?? a.title);
    case "run":
      return !a.ok ? (a.tests?.fail ? `挂了 ${a.tests.fail} 个` : "报错了") : a.tests ? `${a.tests.pass} 过` : "通过";
    case "send":
      return a.title;
    case "plan":
      return `${a.rows.filter((r) => r.no === "x").length}/${a.rows.length}`;
    case "kid":
      return `${n} 个`;
    default:
      return n > 1 ? `${n} 次` : a.ok ? "好了" : "没成";
  }
}

export class Reel {
  shots: Shot[] = [];
  clues: WallClue[] = [];
  pegs: Peg[] = [];
  /** 真实里到哪了（毫秒）。 */
  real = 0;
  /** 每换一次内容加一：画的那边据此重排人走的路。 */
  version = 0;
  private quick = 1;
  private readonly clueAt = new Map<string, number>();

  /**
   * 换上新的分镜表。`played` = 已经放到过的最远处：在它之前上台的镜头不动（还开着的接着演）。
   * 从头放一段现成的给 `-1`。
   */
  update(beats: Beat[], played: number, real: number): void {
    const byKey = new Map(beats.map((b) => [b.key, b]));
    const crowd = beats.filter((b) => b.kind === "act").length / CROWDED;
    const { quick } = this;
    const kept = this.shots.filter((s) => s.t0 <= played);
    for (const s of kept) this.carry(s, s.keys.map((k) => byKey.get(k)).filter((b) => b !== undefined), played, quick);
    const used = new Set(kept.flatMap((s) => s.keys));
    // 正在台上的那几个人还没回来，又派了一个：一起站上去。
    const tail = kept[kept.length - 1];
    if (tail?.open && tail.kind === "kid") {
      for (let i = beats.findIndex((b) => tail.keys.includes(b.key)); i >= 0 && isKid(beats[i]) && tail.keys.length < KIDS_MAX; i++) {
        if (used.has(beats[i].key)) continue;
        used.add(beats[i].key);
        fill(tail, [...beats.filter((b) => tail.keys.includes(b.key)), beats[i]]);
      }
    }
    const first = beats.find((b) => b.kind === "think")?.key;
    const rest = beats.filter((b) => !used.has(b.key) && !(crowd > 1 && b.kind === "think" && !b.open && b.key !== first && b.r1 - b.r0 < Math.min(20_000, 4000 * crowd)));
    let t = kept.length ? kept[kept.length - 1].t1 : 0;
    const shots = [...kept];
    const groups = group(rest, crowd > 1);
    // 现成的一整段：太长就整体快一点。边跑边放不用，落下了播放头自己会追。
    if (!kept.length) this.quick = Math.max(FASTEST, Math.min(1, LONG / groups.reduce((n, g) => n + secondsOf(g.kind, g.beats, 1), 1)));
    for (const g of groups) {
      const [b] = g.beats;
      const s: Shot = { kind: g.kind, keys: [], t0: t, t1: t, hold: holdOf(g.kind), open: g.beats.some((x) => x.open), r0: b.r0, r1: b.r1, act: null, acts: [], text: "", think: [], itemId: b.itemId, ok: true, wrote: false };
      fill(s, g.beats);
      s.t1 = t + (s.open ? s.hold + 0.6 : secondsOf(g.kind, g.beats, this.quick));
      t = s.t1;
      shots.push(s);
    }
    this.shots = shots;
    this.real = real;
    this.collect(byKey, played);
    this.version++;
  }

  /** 已经上台的镜头：没演完的换成最新的内容，完了的给个收尾。 */
  private carry(s: Shot, fresh: Beat[], played: number, quick: number): void {
    const parked = played >= s.t0 + s.hold - 0.01;
    if (!s.open) {
      // 真实里用了多久常常晚一步才知道（思考的结束时间等下一步开始才记）：放过的也跟着改，进度条不留空。
      if (fresh.length) span(s, fresh);
      // 刚上台、还没露出内容：补上刚知道的（哪几行要紧）。
      if (!parked && fresh.length) fill(s, fresh);
      // 当成顺嘴一句放过去了，其实是最后写给你的话：接着把那张纸拿出来。
      if (s.kind === "say" && fresh[0]?.kind === "tell") {
        fill(s, fresh);
        s.kind = "tell";
        s.t1 = Math.max(s.t0, played) + secondsOf("tell", fresh, quick);
      }
      return;
    }
    if (!fresh.length) {
      // 那条没了（等的东西来了、草稿变成了真的调用）：就到这里。
      s.open = false;
      s.t1 = Math.max(s.t0 + 0.3, Math.min(s.t1, played + 0.05));
      return;
    }
    const writing = (s.act?.live.length ?? 0) > 2;
    const kind = s.kind === "flip" ? s.kind : kindOfBeat(fresh[0]);
    fill(s, fresh);
    s.kind = kind;
    s.open = fresh.some((b) => b.open);
    if (s.open) return;
    if (kind === "edit" && parked && writing) s.wrote = true;
    if (parked && (kind === "think" || kind === "say" || kind === "idle")) s.t1 = Math.max(played, s.t0 + s.hold) + (kind === "say" ? 0.7 : 0.35);
    else if (s.wrote) s.t1 = s.t0 + s.hold + 1.1;
    else s.t1 = s.t0 + secondsOf(kind, fresh, quick);
    s.t1 = Math.max(s.t1, played + 0.05);
  }

  /** 线索墙和绳子上的小卡。 */
  private collect(byKey: Map<string, Beat>, played: number): void {
    this.clues = [];
    this.pegs = [];
    const files = new Map<Peg, Set<string>>();
    let wall = 0;
    this.shots.forEach((s, i) => {
      if (!s.act) return;
      const { cls } = s.act;
      if (!isSeeking(cls) && this.shots[i - 1]?.act?.cls !== cls && this.clues.some((c) => c.wall === wall)) wall++;
      for (const key of s.keys) {
        // 哪几行要紧，常常是它看完、想了以后才知道：按最新的分镜表算，不按上台时的样子。
        const act = byKey.get(key)?.act ?? s.act;
        for (const c of cluesOf(act)) {
          if (this.clues.some((o) => o.text === c.text)) continue;
          const t = this.clueAt.get(c.text) ?? (s.t1 <= played ? Math.max(s.t1, played) : s.t1);
          if (t <= played) this.clueAt.set(c.text, t);
          this.clues.push({ ...c, t, wall });
        }
      }
      if (s.open) return;
      let peg = this.pegs[this.pegs.length - 1];
      // 快演完才摘下来飞上绳子：别挡着印章、结果。
      const t = s.t1 - 0.12;
      if (!peg || peg.cls !== cls) {
        peg = { cls, t, bumps: [], bad: false };
        this.pegs.push(peg);
        files.set(peg, new Set());
      }
      const seen = files.get(peg)!;
      s.acts.forEach((a, k) => {
        a.files.forEach((f) => seen.add(f));
        peg.bumps.push({ t: t - (s.acts.length - 1 - k) * 0.3, label: labelOf(cls, a, peg.bumps.length + 1, seen) });
      });
      peg.bad = !s.ok && (cls === "run" || cls === "commit" || cls === "send");
    });
  }

  get end(): number {
    return this.shots[this.shots.length - 1]?.t1 ?? 0;
  }
  /** 现在最多放到哪：第一个还没完的镜头停在它的 `hold` 上。 */
  limit(): number {
    const open = this.shots.find((s) => s.open);
    return open ? open.t0 + open.hold : this.end;
  }
  indexAt(t: number): number {
    let i = 0;
    while (i < this.shots.length - 1 && t >= this.shots[i + 1].t0) i++;
    return i;
  }
  at(t: number): Shot | undefined {
    return this.shots[this.indexAt(t)];
  }
  /** 这时候墙上贴着哪些：动手做了别的事以后，旧的那面墙就不用了。 */
  wallAt(t: number): WallClue[] {
    const had = this.clues.filter((c) => c.t <= t + 1e-6);
    const last = had[had.length - 1];
    if (!last) return [];
    const moved = this.shots.some((s) => s.act && !isSeeking(s.act.cls) && s.t0 >= last.t - 1e-6 && s.t0 <= t);
    return moved ? [] : had.filter((c) => c.wall === last.wall).slice(-10);
  }
  /** 真实里过了多久（毫秒）。 */
  realAt(t: number): number {
    const s = this.at(t);
    if (!s) return 0;
    if (s.open) return this.real;
    return s.r0 + (s.r1 - s.r0) * clamp((t - s.t0) / (s.t1 - s.t0 || 1), 0, 1);
  }
  /** 反过来：真实里的那一刻在片子的哪。落在空当里（什么都没发生）就到前一件事的末尾。 */
  timeOf(real: number): number {
    let best = 0;
    for (const s of this.shots) {
      if (s.r0 > real) break;
      best = s.r1 > s.r0 ? s.t0 + (s.t1 - s.t0) * clamp((real - s.r0) / (s.r1 - s.r0), 0, 1) : s.t0;
    }
    return best;
  }
}

function fill(s: Shot, beats: Beat[]): void {
  const [b] = beats;
  s.keys = [...new Set([...s.keys, ...beats.map((x) => x.key)])];
  s.acts = beats.flatMap((x) => (x.act ? [x.act] : []));
  s.act = s.acts[0] ?? null;
  s.text = b.text;
  s.think = b.think;
  s.ok = beats.every((x) => x.ok);
  s.itemId = b.itemId;
  span(s, beats);
}
function span(s: Shot, beats: Beat[]): void {
  s.r0 = Math.min(...beats.map((x) => x.r0));
  s.r1 = Math.max(...beats.map((x) => x.r1));
}
