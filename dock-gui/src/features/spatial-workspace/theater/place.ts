// 动画的台面：小人站哪、东西摆哪、气泡放哪。画面里的坐标（和手绘引擎的人物同一种尺寸），`k` 换算成屏幕像素。
// 纯函数。测试在 dock-gui/test/theater.test.ts。

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}
export interface Place {
  /** 画面多大（逻辑尺寸）、一个单位合几个 CSS 像素。 */
  W: number;
  H: number;
  k: number;
  /** 地面。 */
  floor: number;
  /** 小人平时站的地方。 */
  home: number;
  /** 台上那张纸。 */
  sheet: Rect;
  /** 他说的话、想的事放在这块里面，不压着纸。 */
  talk: Rect;
  /** 绳子有多高、挂得下几张卡。 */
  rope: number;
  pegs: number;
  /** 窄的时候：纸在下面，话在上面。 */
  tall: boolean;
}

/** 一两句话：不铺一整张纸。 */
export const isShort = (text: string): boolean => text.length < 90 && !text.includes("\n");
/** 他写给你的那张纸摆哪、多大（字短就是一块小牌子）。 */
export function paperOf({ sheet: s }: Place, text: string): Rect {
  if (!isShort(text)) return s;
  const h = s.h * 0.44;
  return { x: s.x + s.w * 0.06, y: s.y + s.h * 0.16, w: s.w * 0.84, h };
}

/** 最矮也要这么高，再矮就整体缩小。 */
const MIN_H = 700;
/** 宽版最窄、最宽。 */
const MIN_W = 1040;
const MAX_W = 1640;
const TALL_W = 760;
const TALL_H = 800;
/** 绳子上每张卡占的宽。 */
export const PEG_STEP = 176;

export function placeOf(width: number, height: number): Place {
  const w = Math.max(200, width);
  const h = Math.max(160, height);
  const tall = w < 760 && h > w * 0.8;
  if (tall) {
    const k = Math.min(w / TALL_W, h / TALL_H);
    const W = w / k;
    const H = h / k;
    const floor = H - 34;
    const sheetH = Math.min(470, floor - 38 - 300);
    const sheet = { x: 232, y: floor - 38 - sheetH, w: W - 232 - 22, h: sheetH };
    return { W, H, k, floor, home: 116, sheet, talk: { x: 18, y: 112, w: W - 36, h: sheet.y - 112 - 16 }, rope: 24, pegs: Math.floor((W - 40) / PEG_STEP), tall };
  }
  const k = Math.min(h / MIN_H, w / MIN_W);
  const W = w / k;
  const H = h / k;
  const floor = H - 34;
  // 太宽了就整组居中，不把纸拉得没边。
  const left = Math.max(0, (W - MAX_W) / 2);
  const sheetH = Math.min(620, floor - 38 - 146);
  return {
    W,
    H,
    k,
    floor,
    home: left + 214,
    sheet: { x: left + 440, y: floor - 38 - sheetH, w: Math.min(W, MAX_W) - 440 - 56, h: sheetH },
    talk: { x: left + 18, y: 112, w: 408, h: floor - 280 - 112 },
    rope: 24,
    pegs: Math.max(3, Math.floor((W - 60) / PEG_STEP)),
    tall,
  };
}
