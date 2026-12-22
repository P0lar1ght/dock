// 1D 舞台的几何：列放哪、右边的卡怎么错开。纯函数，不碰 DOM。测试在 dock-gui/test/one-d.test.ts。

export interface StageLayout {
  /**
   * - `full`：左边有小人（够宽时还钉着 TODO），中间正文，右边卡片；
   * - `cards`：小人小一号，正文 + 右边卡片；
   * - `inline`：放不下右边那一列，卡片排在动作下面；小人坐到输入框上沿。
   */
  mode: "full" | "cards" | "inline";
  /** 正文列。 */
  col: { x: number; w: number };
  /** 卡片：离正文列右边多远、多宽。 */
  card: { gap: number; w: number };
  /** 左边留了多宽（小人、云朵、TODO 都在这里面）。 */
  left: number;
  /** 小人：脚底离正文列左沿多远（负的 = 在左边）、画多大（1 = 约 200px 高）。 */
  figure: { x: number; k: number };
  /** TODO：钉着一张纸 / 收成一个小标签点开看 / 不画（列在动作卡里）。 */
  todo: "sheet" | "chip" | "none";
}

/** TODO 那张纸的宽度和左边距。 */
export const SHEET = { w: 256, x: 26 };
const COL = 600;
const CARD = 346;
const GAP = 56;
const RIGHT = 26;
/** 小人要的最少宽度。 */
const FIGURE_LEFT = 132;
/** 窄一点时给小人留的。 */
const SMALL_LEFT = 96;

export function stageLayout(width: number): StageLayout {
  const group = COL + GAP + CARD + RIGHT;
  const sheetLeft = SHEET.x + SHEET.w + 100;
  if (width >= group + FIGURE_LEFT) {
    const sheet = width >= group + sheetLeft;
    const want = sheet ? sheetLeft : FIGURE_LEFT;
    // 宽出来的往两边分：整组居中，TODO 仍钉在窗口左边。
    const left = Math.round((width - group - want) / 2 + want);
    return { mode: "full", col: { x: left, w: COL }, card: { gap: GAP, w: CARD }, left, figure: left >= 360 ? { x: -92, k: 0.74 } : left >= 210 ? { x: -80, k: 0.64 } : { x: -66, k: 0.54 }, todo: sheet ? "sheet" : "chip" };
  }
  if (width >= 900) {
    const left = SMALL_LEFT;
    const w = Math.min(COL, width - left - 44 - 300 - RIGHT);
    return { mode: "cards", col: { x: left, w }, card: { gap: 44, w: width - left - w - 44 - RIGHT }, left, figure: { x: -50, k: 0.44 }, todo: "none" };
  }
  const pad = width < 560 ? 20 : 32;
  const w = Math.min(780, width - pad * 2);
  return { mode: "inline", col: { x: Math.round((width - w) / 2), w }, card: { gap: 0, w }, left: 0, figure: { x: w - 58, k: 0.42 }, todo: "none" };
}

export interface CardBox {
  id: string;
  /** 想放的位置（和它那一行对齐的上沿）。 */
  want: number;
  h: number;
}

/** 两张卡之间至少隔这么多。 */
export const CARD_GAP = 8;

/** 底下放不下时最多往上收这么多；再多就让内容在底下多留一截（`extra`），不把前面的卡挤得离自己那行老远。 */
const PULL = 200;

/**
 * 右边的卡各自对着左边的一行；挤了就错开，但不换先后：
 * 先从上往下推开，再从下往上收回到 `limit`（内容底边）以内——最后那张大卡往上长，不掉到视野外面。
 */
export function placeCards(cards: CardBox[], limit: number): { at: Map<string, number>; extra: number } {
  const order = cards.map((c, i) => ({ ...c, i })).sort((a, b) => a.want - b.want || a.i - b.i);
  const top: number[] = [];
  let bottom = 0;
  for (const c of order) {
    const y = Math.max(c.want, bottom);
    top.push(y);
    bottom = y + c.h + CARD_GAP;
  }
  const extra = Math.max(0, Math.round(bottom - CARD_GAP - limit - PULL));
  let floor = limit + extra;
  for (let i = order.length - 1; i >= 0; i--) {
    const y = Math.max(0, Math.min(top[i], floor - order[i].h));
    // 前面的没被压到就不用再往上收。
    if (y === top[i]) break;
    top[i] = y;
    floor = y - CARD_GAP;
  }
  // 顶到头了还放不下（一屏塞不进的卡）：保住先后和不重叠，底下超出去也认。
  bottom = 0;
  const at = new Map(
    order.map((c, i) => {
      const y = Math.max(top[i], bottom);
      bottom = y + c.h + CARD_GAP;
      return [c.id, y] as const;
    }),
  );
  return { at, extra };
}

/** 头的右边到云朵右边：半个头，加上往云朵冒的两颗小泡。 */
export const headGap = (l: StageLayout): number => 40 * l.figure.k + 24;

/** 小人左边放不放得下一个气泡（「能跑吗？」）；放不下就只在头顶画问号，话写在卡上。 */
export const bubbleFits = (l: StageLayout): boolean => l.mode === "full" && l.left >= 230;

/** 小人左边的云朵能多宽；放不下是 0（思考就照旧写在正文列里）。 */
export function cloudWidth(l: StageLayout): number {
  if (l.mode !== "full") return 0;
  const room = l.left + l.figure.x - headGap(l) - 8;
  return room < 150 ? 0 : Math.min(214, room);
}
