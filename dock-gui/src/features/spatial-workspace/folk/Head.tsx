// 小小的头像：卡片标题、一行说明前面用。和画布上走来走去的是同一个人，只是不动。

import { memo } from "react";
import { actorAt, svgDoc, type Mood } from "dock-core/sketch";
import { useDarkTheme } from "../../../dock/prefs";
import type { Person } from "../figure";
import { HALO } from "./sprite";

const cache = new Map<string, string>();
function headOf(person: Person, mood: Mood, dark: boolean): string {
  const key = JSON.stringify([person.role, person.look, mood, dark]);
  let src = cache.get(key);
  if (!src) {
    const { marks, at } = actorAt({ ...person, pose: "stand", mood, emote: "", hold: null, still: true, gaze: [0.4, 0] }, 1);
    // 头像只要肩膀以上：耳朵、帽子都框进来。
    const r = at.headR * 1.75;
    const box = { x: at.head[0] - r, y: at.head[1] - r * 1.08, w: r * 2, h: r * 2 };
    src = `data:image/svg+xml,${encodeURIComponent(svgDoc(marks, box, { scale: 2, ...(dark ? { halo: HALO } : {}) }))}`;
    if (cache.size > 200) cache.clear();
    cache.set(key, src);
  }
  return src;
}

export const Head = memo(function Head({ person, size, mood = "calm", className = "" }: { person: Person; size: number; mood?: Mood; className?: string }) {
  const dark = useDarkTheme();
  return <img aria-hidden alt="" draggable={false} src={headOf(person, mood, dark)} width={size} height={size} className={`shrink-0 ${className}`} />;
});
