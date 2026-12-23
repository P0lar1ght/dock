// 一次画布调用在画什么、讲什么：1D 的动作卡、经典工具卡、小人头顶的气泡都照这一份写，不把参数原样摊给人看。
// 参数可能还在一个个字往外写（少字段、半句话都算正常）。纯函数。测试在 dock-gui/test/drawing.test.ts。

export interface DrawnStep {
  /** 第几步，从 1 数。 */
  n: number;
  /** 从这一步起换到哪一场；没换是空串。 */
  scene: string;
  /** 这一步说的话。 */
  say: string;
  /** 这一步画上去的东西（没有话的步骤靠它说明白）。 */
  things: string[];
}

export interface Drawing {
  /** 手写的那个动词。 */
  verb: string;
  /** 对着什么：片名、第一场、几样东西。 */
  about: string;
  /** 分步讲的每一步；不是分步的是空数组。 */
  steps: DrawnStep[];
  /** 一次画完的：画了、改了、擦了什么。 */
  things: string[];
}

type Obj = Record<string, unknown>;
const str = (v: unknown): string => (typeof v === "string" ? v.replace(/\s+/g, " ").trim() : "");
const obj = (v: unknown): Obj => (v && typeof v === "object" && !Array.isArray(v) ? (v as Obj) : {});
const list = (v: unknown): Obj[] => (Array.isArray(v) ? v.map(obj) : []);

/** 一样东西叫什么：有写给人看的字用字，没有就没有（id、布景的英文名不拿出来）。 */
const nameOf = (o: Obj): string => str(o.label) || str(o.title) || str(o.text) || str(o.bubble);
const named = (items: Obj[]): string[] => [...new Set(items.map(nameOf).filter(Boolean))];

function stepOf(o: Obj, i: number): DrawnStep {
  const scene = typeof o.scene === "string" ? "" : str(obj(o.scene).title);
  return { n: i + 1, scene, say: str(o.say), things: named(list(o.do)) };
}

const count = (n: number, unit: string): string => (n > 0 ? `${n} ${unit}` : "");
const joined = (parts: string[]): string => parts.filter(Boolean).join(" · ");
const size = (v: unknown): number => (Array.isArray(v) ? v.length : v ? 1 : 0);

/** 不是画布的工具回 null。 */
export function drawingOf(name: string, args: Obj): Drawing | null {
  const tool = name.match(/^(?:mcp_canvas__|app_canvas__)(.+)$/)?.[1];
  if (!tool) return null;
  const make = (verb: string, about = "", more: Partial<Drawing> = {}): Drawing => ({ verb, about, steps: [], things: [], ...more });
  switch (tool) {
    case "canvas_run_steps": {
      const steps = list(args.steps).map(stepOf);
      const scenes = steps.map((s) => s.scene).filter(Boolean);
      return make("边画边讲", scenes[0] || count(steps.length, "步"), { steps });
    }
    case "canvas_film":
      return make(args.preview === true ? "看分镜" : "出片", str(args.title));
    case "canvas_edit": {
      const add = list(args.add);
      return make("画", joined([args.clear === true ? "先擦干净" : "", count(add.length, "样"), size(args.update) ? `改 ${size(args.update)} 样` : "", size(args.delete) ? `擦 ${size(args.delete)} 样` : "", !add.length && size(args.ops) ? "排整齐" : ""]), { things: named(add) });
    }
    case "canvas_graph": {
      const nodes = list(args.nodes);
      return make("画图", count(nodes.length, "个框"), { things: named(nodes) });
    }
    case "canvas_html":
      return make(args.html === undefined && args.old_string === undefined && args.data === undefined && args.open ? "打开卡片" : "做卡片", str(args.title) || str(args.note));
    case "canvas_read":
      return make("看画板");
    case "canvas_library":
      return make("找素材", str(args.query));
    case "canvas_guide":
      return make("翻画法");
    case "canvas_pages":
      return make("翻页", str(args.title));
    case "snapshot":
      return make("看一眼画面");
    default:
      return make("看画板");
  }
}

/** 正画到哪：最后一步的话（没有话就是它画的东西）。小人头顶、画布小搭档的气泡用。 */
export function drawingNow(d: Drawing): string {
  const last = d.steps[d.steps.length - 1];
  if (last) return last.say || last.scene || last.things[last.things.length - 1] || "";
  return d.things[d.things.length - 1] || d.about;
}
