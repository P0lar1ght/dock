// 小人的时钟：画布上所有会动的人共用一个循环。谁什么时候要再画一张自己说（回「再过几秒」），
// 都不用动就停表，不空转；人多了自动降帧率。闲着的人不一直动：每隔几秒挑一个眨眨眼、换换重心。

import { reducedMotion } from "../pen";

/** 画一张；回再过几秒要再画，`Infinity` = 等人叫。 */
type Draw = (now: number) => number;
interface Entry {
  draw: Draw;
  due: number;
  /** 闲着时让他动一下（没给 = 不参加）。 */
  stir?: () => boolean;
}

const crowd = new Set<Entry>();
let raf = 0;
let timer = 0;
let ambient = 0;
/** 上一圈里在动的有几个：定帧率。 */
let busy = 0;

export const now = () => performance.now() / 1000;
/** 在动的人每隔多久画一张：一两个时 30 帧，一屋子人时 12 帧（逐帧手画的样子）。 */
export const pace = (): number => (busy <= 4 ? 1 / 30 : busy <= 9 ? 1 / 20 : 1 / 12);

function turn() {
  raf = 0;
  const t = now();
  let active = 0;
  for (const e of crowd) {
    // 半帧之内的提前画：不然 30 帧会掉成 20 帧。
    if (e.due > t + 0.006) {
      if (e.due < t + 0.2) active++;
      continue;
    }
    const wait = e.draw(t);
    e.due = t + wait;
    if (wait < 0.2) active++;
  }
  busy = active;
  plan();
}

function plan() {
  if (raf) return;
  let due = Infinity;
  for (const e of crowd) due = Math.min(due, e.due);
  window.clearTimeout(timer);
  timer = 0;
  if (due === Infinity) return;
  const wait = due - now();
  if (wait < 0.05) raf = requestAnimationFrame(turn);
  else timer = window.setTimeout(() => (raf ||= requestAnimationFrame(turn)), wait * 1000 - 12);
}

/** 屋子里的动静：过两三秒挑一个闲着的人动一下。窗口不在前台就都歇着。 */
function stirring() {
  ambient = 0;
  const idle = [...crowd].filter((e) => e.stir && e.due === Infinity);
  if (!idle.length) return;
  if (document.hasFocus()) {
    for (let i = 0; i < 4; i++) if (idle[Math.floor(Math.random() * idle.length)].stir!()) break;
  }
  ambient = window.setTimeout(stirring, 1800 + Math.random() * 2600);
}

export interface Seat {
  /** 有新的事：马上画。 */
  wake: () => void;
  leave: () => void;
}
export function join(draw: Draw, stir?: () => boolean): Seat {
  const e: Entry = { draw, due: 0, ...(stir && !reducedMotion() ? { stir } : {}) };
  crowd.add(e);
  plan();
  return {
    wake: () => {
      e.due = 0;
      plan();
    },
    leave: () => {
      crowd.delete(e);
      if (!crowd.size) {
        window.clearTimeout(timer);
        window.clearTimeout(ambient);
        cancelAnimationFrame(raf);
        raf = timer = ambient = 0;
      }
    },
  };
}
/** 有人闲下来了：开始隔几秒动一个。 */
export function lull() {
  ambient ||= window.setTimeout(stirring, 1500 + Math.random() * 2000);
}
