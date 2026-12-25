// 浏览器、桌面的一次调用 → 他做了哪几个动作。只看调用参数（脚本、坐标、元素编号），名字从上一次读界面的结果里查。
// 认不出位置就不给位置，不猜；密码一类的字不露。纯函数。
import type { Pt } from "dock-core/sketch";

export type Do = "open" | "click" | "type" | "key" | "scroll" | "drag" | "pick" | "hover" | "look" | "read" | "launch" | "back";
export interface Move {
  do: Do;
  /** 对着什么：按钮上的字、网站、应用名。认不出是空的。 */
  target: string;
  /** 填的字、按的键。 */
  text: string;
  /** 落在画面的哪（0–1）；不知道是 null。 */
  at: Pt | null;
  /** 在循环里：同样的动作做好几次。 */
  many: boolean;
}
/** 上一次读界面留下的：元素编号 → 上面的字；画面多大。 */
export interface Seen { labels: Map<string, string>; size: { w: number; h: number } | null; window: string }
export const nothing = (): Seen => ({ labels: new Map(), size: null, window: "" });

const move = (d: Do, o: Partial<Move> = {}): Move => ({ do: d, target: "", text: "", at: null, many: false, ...o });
const str = (v: unknown): string => (typeof v === "string" ? v : "");
const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) ? v : null);
const SECRET = /pass(word|wd|code)?|密码|口令|token|secret|验证码|\botp\b|api.?key/i;
const hide = (target: string, text: string): string => (text && SECRET.test(target) ? "••••••" : text);

/** 网址露出人认得的那一截。 */
export function site(url: string): string {
  const m = /^[a-z]+:\/\/([^/?#:]+)(?::(\d+))?([^?#]*)/i.exec(url);
  if (!m) return url.split(/[?#]/)[0].slice(0, 40);
  const file = m[3].split("/").filter(Boolean).pop() ?? "";
  if (/^(localhost|127\.0\.0\.1|0\.0\.0\.0)$/.test(m[1])) return file ? decode(file) : "本机网页";
  return m[1].replace(/^www\./, "");
}
const decode = (s: string): string => { try { return decodeURIComponent(s); } catch { return s; } };

// ---- 读界面的结果 ----

/** 桌面：`[13] AXButton (1)`；浏览器快照：`- button "查询" [ref=e12]`。 */
export function look(output: string, had: Seen): Seen {
  const labels = new Map(had.labels);
  for (const m of output.matchAll(/\[(\d+)\]\s+AX(\w+)\s*(?:\(([^)]*)\)|"([^"]*)")?([^\n]{0,160})/g)) {
    const name = (m[3] ?? m[4] ?? /help="([^"]+)"/.exec(m[5])?.[1] ?? /\bid=(\w+)/.exec(m[5])?.[1] ?? "").trim();
    if (name) labels.set(m[1], name.slice(0, 24)); else labels.delete(m[1]);
  }
  for (const m of output.matchAll(/-\s+(\w+)(?:\s+"([^"]*)")?[^\n]*?\[ref=(\w+)\]/g)) if (m[2]) labels.set(m[3], m[2].slice(0, 24));
  const size = /\bsize=(\d+)x(\d+)/.exec(output);
  return { labels, size: size ? { w: +size[1], h: +size[2] } : had.size, window: /AXWindow "([^"]+)"/.exec(output)?.[1] ?? had.window };
}

// ---- 桌面 ----

const KEYS: Record<string, string> = { cmd: "⌘", command: "⌘", meta: "⌘", shift: "⇧", option: "⌥", alt: "⌥", ctrl: "⌃", control: "⌃", return: "↩", enter: "↩", tab: "⇥", escape: "esc", backspace: "⌫", delete: "⌫", space: "空格", up: "↑", down: "↓", left: "←", right: "→", arrowup: "↑", arrowdown: "↓", arrowleft: "←", arrowright: "→", controlormeta: "⌘" };
const key = (k: string): string => KEYS[k.toLowerCase()] ?? (k.length === 1 ? k.toUpperCase() : k);
const combo = (v: unknown): string => (Array.isArray(v) ? v.map(String) : str(v).split("+")).filter(Boolean).map(key).join(" ");

function where(a: Record<string, unknown>, seen: Seen): Pt | null {
  const x = num(a.x) ?? num(a.from_x) ?? num(a.start_x), y = num(a.y) ?? num(a.from_y) ?? num(a.start_y);
  if (x === null || y === null || !seen.size) return null;
  const at: Pt = [x / seen.size.w, y / seen.size.h];
  return at[0] >= 0 && at[0] <= 1 && at[1] >= 0 && at[1] <= 1 ? at : null;
}
function named(a: Record<string, unknown>, seen: Seen): string {
  const id = str(a.element_token).split(":").pop() || (num(a.element_index) ?? num(a.index) ?? "").toString() || str(a.ref);
  return (id && seen.labels.get(id)) || str(a.label) || str(a.element) || str(a.name);
}
export function deskMoves(tool: string, args: Record<string, unknown>, seen: Seen): Move[] {
  if (tool === "run_steps") return (Array.isArray(args.steps) ? args.steps : []).flatMap((s: { tool?: string; args?: Record<string, unknown>; arguments?: Record<string, unknown> }) => deskMoves(str(s?.tool), s?.args ?? s?.arguments ?? {}, seen));
  const target = named(args, seen), at = where(args, seen);
  switch (tool) {
    case "click": case "double_click": case "right_click": case "bring_to_front": return tool === "bring_to_front" ? [move("look")] : [move("click", { target, at })];
    case "drag": return [move("drag", { target, at })];
    case "scroll": return [move("scroll", { text: str(args.direction) === "up" ? "上" : "下", at })];
    case "type_text": case "set_value": return [move("type", { target, text: hide(target, str(args.text) || str(args.value)), at })];
    case "press_key": case "hotkey": return [move("key", { text: combo(args.keys ?? args.key) })];
    case "launch_app": return [move("launch", { target: str(args.name) || str(args.app) || (str(args.bundle_id).split(".").pop() ?? "") })];
    case "invoke_menu": return [move("click", { target: Array.isArray(args.path) ? args.path.map(String).join(" › ") : str(args.path) })];
    case "run_script": return scriptSteps(str(args.script) || str(args.code), seen);
    default: return [move("look")];
  }
}
/** `run_script`：脚本里一次次调的是同一批工具。 */
function scriptSteps(code: string, seen: Seen): Move[] {
  const out: Move[] = [];
  for (const m of code.matchAll(/\b(click|double_click|right_click|type_text|set_value|press_key|hotkey|scroll|drag|launch_app)\b["']?\s*[,(]\s*(\{[^{}]*\})?/g)) {
    const a: Record<string, unknown> = {};
    for (const q of (m[2] ?? "").matchAll(/["']?(\w+)["']?\s*:\s*(?:"([^"]*)"|'([^']*)'|(-?\d+(?:\.\d+)?))/g)) a[q[1]] = q[4] !== undefined ? Number(q[4]) : (q[2] ?? q[3]);
    out.push(...deskMoves(m[1], a, seen));
  }
  return out.length ? out : [move("look")];
}

// ---- 浏览器 ----

const VERBS: Record<string, Do> = { click: "click", dblclick: "click", tap: "click", check: "click", uncheck: "click", fill: "type", type: "type", pressSequentially: "type", press: "key", hover: "hover", selectOption: "pick", dragTo: "drag", goto: "open", goBack: "back", reload: "open", wheel: "scroll", scrollBy: "scroll", scrollTo: "scroll", scrollIntoView: "scroll", scrollIntoViewIfNeeded: "scroll", readPages: "read", innerText: "read", textContent: "read", allTextContents: "read", allInnerTexts: "read", snapshot: "read", ariaSnapshot: "read", screenshot: "look", new: "open" };
const QUOTED = /^\s*(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|`((?:[^`\\]|\\.)*)`|\/((?:[^/\\\n]|\\.)+)\/\w*)/;
const quoted = (s: string): string | null => { const m = QUOTED.exec(s); return m ? (m[1] ?? m[2] ?? m[3] ?? m[4] ?? "").replace(/\\(.)/g, "$1") : null; };

/** `.click(` 前面那一整串：`page.getByRole('button', { name: '查询' }).first()`。 */
function chain(code: string, end: number): string {
  let i = end - 1;
  for (;;) {
    while (i >= 0 && /\s/.test(code[i])) i--;
    if (code[i] === ")" || code[i] === "]") {
      let depth = 0;
      for (; i >= 0; i--) { if (code[i] === ")" || code[i] === "]" || code[i] === "}") depth++; else if (code[i] === "(" || code[i] === "[" || code[i] === "{") { depth--; if (!depth) break; } }
      i--;
    } else if (/[\w$]/.test(code[i] ?? "")) while (i >= 0 && /[\w$]/.test(code[i])) i--;
    else break;
    let j = i;
    while (j >= 0 && /[\s?]/.test(code[j])) j--;
    if (code[j] !== ".") { if (/[\w$)\]]/.test(code[i] ?? "")) continue; break; }
    i = j - 1;
  }
  return code.slice(i + 1, end).trim();
}
/** 定位的写法里露出来的名字。 */
function nameIn(c: string): string {
  const found: [number, string][] = [];
  const take = (re: RegExp) => { for (const m of c.matchAll(re)) { const q = quoted(c.slice(m.index + m[0].length)); if (q) found.push([m.index, q]); } };
  take(/\bname\s*:\s*/g); take(/getBy(?:Text|Label|Placeholder|Title|AltText)\(\s*/g); take(/hasText\s*:\s*/g); take(/has-text\(\s*/g);
  for (const m of c.matchAll(/(?:placeholder|aria-label|title|alt)\s*[*^$~|]?=\s*\\?["']?([^"'\]\\]+)/g)) found.push([m.index, m[1]]);
  for (const m of c.matchAll(/["'`]text=([^"'`]+)/g)) found.push([m.index, m[1]]);
  // 正则写的名字：去掉锚点和转义，多选只留头一个。
  return (found.sort((a, b) => b[0] - a[0])[0]?.[1] ?? "").replace(/^\^|\$$|\\[bs]\*?/g, "").split("|")[0].trim().slice(0, 24);
}
const inLoop = (code: string, at: number): boolean => { let depth = 0; for (let i = at; i >= 0; i--) { if (code[i] === "}") depth++; else if (code[i] === "{") { if (depth) depth--; else if (/(for|while)\s*\([^{]*$|\.(forEach|map)\([^{]*$/.test(code.slice(Math.max(0, i - 120), i))) return true; } } return false; };

export function scriptMoves(raw: string): Move[] {
  const code = raw.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:"'`\\])\/\/[^\n]*/g, "$1");
  const vars = new Map<string, string>();
  for (const m of code.matchAll(/(?:const|let|var)\s+(\w+)\s*=\s*(?:await\s+)?([^\n]+)/g)) vars.set(m[1], m[2]);
  const whole = (c: string): string => { const head = /^\w+/.exec(c)?.[0]; const v = head && vars.get(head); return v ? v + c : c; };
  const literal = (s: string): string => { const q = quoted(s); if (q !== null) return q.replace(/\$\{[^}]*\}/g, "…"); const v = /^\s*(\w+)/.exec(s)?.[1]; return v && vars.has(v) ? (quoted(vars.get(v)!) ?? "") : ""; };
  const out: Move[] = [];
  for (const m of code.matchAll(/(?:\.\s*|\b(?=readPages|snapshot|screenshot))(\w+)\s*\(/g)) {
    const d = VERBS[m[1]]; if (!d) continue;
    const c = m[0].startsWith(".") ? chain(code, m.index) : "", rest = code.slice(m.index + m[0].length), many = inLoop(code, m.index);
    if (m[1] === "new" && !/\btabs$/.test(c)) continue;
    if (d === "open") { out.push(move("open", { target: m[1] === "reload" ? "刷新" : site(literal(rest)), many })); continue; }
    if (/\bmouse$/.test(c)) { if (d === "scroll") { const v = /^\s*-?\d+\s*,\s*(-?\d+)/.exec(rest); out.push(move("scroll", { text: v && +v[1] < 0 ? "上" : "下", many })); } else if (d === "click") out.push(move("click", { many })); continue; }
    if (d === "key") { out.push(move("key", { text: combo(literal(rest)), many })); continue; }
    const target = nameIn(whole(c));
    if (d === "type") { if (/\bkeyboard$/.test(c) || !/^(console|JSON|Object)/.test(c)) out.push(move("type", { target, text: hide(`${target} ${c}`, literal(rest)), many })); continue; }
    if (d === "scroll") { out.push(move("scroll", { text: "下", many })); continue; }
    if (d === "read" && m[1] === "readPages") { out.push(move("read", { target: `${Math.max(1, (rest.slice(0, rest.indexOf("]") + 1 || 0).match(/https?:/g) ?? []).length)} 个网页`, many })); continue; }
    out.push(move(d, { target: d === "read" || d === "look" ? "" : target, text: d === "pick" ? literal(rest) : "", many }));
  }
  for (const m of code.matchAll(/\.value\s*=\s*(?!=)/g)) { const t = literal(code.slice(m.index + m[0].length)); if (t) out.push(move("type", { target: nameIn(whole(chain(code, m.index))), text: hide(chain(code, m.index), t) })); }
  // 挨着的一样的看、读合成一下。
  const tidy = out.filter((x, i) => !(i && x.do === out[i - 1].do && (x.do === "look" || x.do === "read") && x.target === out[i - 1].target));
  // 真动了手的，看和读就不单说了。
  const acted = tidy.filter((x) => x.do !== "look" && x.do !== "read");
  return acted.length ? acted : tidy.length ? tidy : [move("look")];
}
export function webMoves(tool: string, args: Record<string, unknown>, seen: Seen): Move[] {
  const target = named(args, seen), t = tool.replace(/^browser_/, "");
  switch (t) {
    case "js": case "evaluate": return scriptMoves(str(args.code) || str(args.expression) || str(args.script) || str(args.function) || str(args.js) || str(args.source));
    case "open": case "navigate": return [move("open", { target: site(str(args.url)) })];
    case "navigate_back": return [move("back")];
    case "click": return [move("click", { target: target || str(args.text) })];
    case "type": return [move("type", { target, text: hide(`${target} ${str(args.selector)}`, str(args.text)) })];
    case "fill_form": return (Array.isArray(args.fields) ? args.fields : []).map((f: Record<string, unknown>) => { const n = named(f, seen); return move("type", { target: n, text: hide(`${n} ${str(f.selector)}`, str(f.value)) }); });
    case "press_key": return [move("key", { text: combo(args.key) })];
    case "hover": return [move("hover", { target })];
    case "drag": return [move("drag", { target })];
    case "select_option": return [move("pick", { target, text: str(args.value) })];
    case "snapshot": case "console_messages": case "network_requests": return [move("read")];
    default: return [move("look")];
  }
}

// ---- 说成一句人话 ----

const clip = (s: string, n: number): string => ([...s].length > n ? `${[...s].slice(0, n - 1).join("")}…` : s);
export function say(m: Move): string {
  const t = clip(m.target.replace(/\s+/g, " "), 14), x = clip(m.text.replace(/\s+/g, " "), 14), all = m.many ? "，一个个来" : "";
  switch (m.do) {
    case "open": return t === "刷新" ? "刷新一下" : t ? `打开 ${clip(m.target, 22)}` : "打开网页";
    case "launch": return `打开${t ? ` ${t}` : "应用"}`;
    case "back": return "退回上一页";
    case "click": return (t ? `点「${t}」` : "点一下") + all;
    case "type": return (x ? `填「${x}」` : t ? `填${t}` : "填字") + all;
    case "key": return x ? `按 ${x}` : "按键";
    case "scroll": return `往${m.text || "下"}翻`;
    case "drag": return t ? `拖「${t}」` : "拖一下";
    case "pick": return x ? `选「${x}」` : "选一项";
    case "hover": return t ? `停在「${t}」上` : "停一下";
    case "read": return t ? `读 ${t}` : "读读上面写了什么";
    case "look": return "看一眼画面";
  }
}
