// web_search / x_search 的输出（dock-spine `tools/web.rs` 的 `render`）：
//   Search results for "rust" (source: Exa):
//   1. https://doc.rust-lang.org/releases.html
//      Rust Release Notes · 2025-06-26      ← 标题 · 日期，可能没有
//      摘要一行                               ← 可能没有
// 以前的会话里只有编号行，地址还是百分号编码过的跳转地址。

export interface WebHit {
  url: URL;
  title: string;
  date: string;
  snippet: string;
}

export function parseWebSearch(lines: string[]): { hits: WebHit[]; source: string } {
  // 「Exa（免 key）」里的括号是给排查的人看的，界面上不写。
  const source = (lines[0]?.match(/\(source: (.+)\)[:.]$/)?.[1] ?? "").replace(/（.*）$/, "");
  const hits: WebHit[] = [];
  let details: string[] | null = null;
  const close = () => {
    const hit = hits[hits.length - 1];
    if (!hit || !details) return;
    const head = details[0]?.match(/^(?:(.*) · )?(\d{4}-\d{2}-\d{2})$/);
    hit.title = head ? (head[1] ?? "") : (details[0] ?? "");
    hit.date = head?.[2] ?? "";
    hit.snippet = details.slice(1).join(" ");
  };
  for (const line of lines) {
    const row = line.match(/^\d+\.\s+(\S+)/);
    if (!row) {
      if (details && line.startsWith("   ")) details.push(line.trim());
      continue;
    }
    close();
    details = null;
    const url = address(row[1]);
    if (!url) continue;
    hits.push({ url, title: "", date: "", snippet: "" });
    details = [];
  }
  close();
  return { hits, source };
}

function address(raw: string): URL | null {
  let text = raw;
  // 只有旧格式要解码：正常地址里的 %26 之类解开就变成另一个地址了。
  if (!/^https?:\/\//i.test(text)) {
    try {
      text = decodeURIComponent(text.replace(/\)$/, ""));
    } catch {
      // 不是编码过的就原样。
    }
    text = text.replace(/&rut=[0-9a-f]+$/i, "");
  }
  try {
    const url = new URL(text);
    return /^https?:$/.test(url.protocol) ? url : null;
  } catch {
    return null;
  }
}

// ---- 画卡片用的 ----

const list = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === "string" && x.trim() !== "").map((x) => x.trim()) : []);
const at = (handle: string) => `@${handle.replace(/^@/, "")}`;

/** `2026-12-01` → `12-01`；不是今年的带上年份。 */
const shortDay = (day: string, year: number) => (day.startsWith(`${year}-`) ? day.slice(5) : day);

/** X 搜索的日期范围。`to_date` 那天不含在内，写给人看时退一天。 */
function daysText(from: string, to: string, year: number): string {
  const valid = (d: string) => /^\d{4}-\d{2}-\d{2}$/.test(d);
  const first = valid(from) ? from : "";
  const last = valid(to) ? new Date(Date.parse(`${to}T00:00:00Z`) - 86_400_000).toISOString().slice(0, 10) : "";
  if (first && last) return first === last ? shortDay(first, year) : `${shortDay(first, year)} 到 ${shortDay(last, year)}`;
  if (first) return `${shortDay(first, year)} 起`;
  return last ? `${shortDay(last, year)} 为止` : "";
}

/** 这次搜索限定了什么：账号、站点、日期。没限定是空的。 */
export function searchLimits(args: Record<string, unknown>, year = new Date().getFullYear()): string[] {
  const text = (v: unknown) => (typeof v === "string" ? v.trim() : "");
  return [
    list(args.allowed_x_handles).map(at).join(" "),
    list(args.excluded_x_handles).length ? `不看 ${list(args.excluded_x_handles).map(at).join(" ")}` : "",
    list(args.allowed_domains).join(" "),
    daysText(text(args.from_date), text(args.to_date), year),
  ].filter(Boolean);
}

export interface Post {
  name: string;
  handle: string;
}

/** 帖子的作者：账号以地址里的为准，标题里剩下的是名字。 */
export function postAuthor(hit: WebHit): Post {
  const first = hit.url.pathname.split("/")[1] ?? "";
  const handle = first && first !== "i" ? first : (hit.title.match(/@(\w+)/)?.[1] ?? "");
  const name = hit.title
    .replace(new RegExp(`\\(?@${handle || "\\w+"}\\)?`, "i"), "")
    .replace(/[\s\-–—·|,(]+$/, "")
    .trim();
  return { name: name || handle || "X", handle };
}

/** 网页摘要是压成一行的 Markdown：去掉标题号、代码围栏、链接地址、表格线这些符号。 */
export function plainSnippet(text: string): string {
  // 有表格线才是表格，那时的竖线才换掉。
  const table = /\|\s*:?-{3,}:?\s*\|/.test(text);
  return (table ? text.replace(/\|(?:\s*:?-{3,}:?\s*\|)+/g, " | ").replace(/\s*\|(?:\s*\|)*\s*/g, " · ").replace(/(?: · )$/, "") : text)
    .replace(/!\[[^\]]*\]\([^)]*\)/g, " ")
    .replace(/\[([^\]]+)\]\([^)\s]*\)/g, "$1")
    .replace(/`{3,}\w*/g, " ")
    .replace(/`([^`]*)`/g, "$1")
    .replace(/(^|\s)#{1,6}(?=\s)/g, " ")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .replace(/\s+/g, " ")
    .trim();
}

/** 失败时的说明：一句话，加上每个来源的原因。 */
export function searchFailure(output: string): { message: string; sources: { name: string; why: string }[] } {
  const lines = output.trim().split("\n");
  const sources = lines.flatMap((line) => {
    const m = line.match(/^- (.+?)：(.*)$/);
    return m ? [{ name: m[1].replace(/（.*）$/, ""), why: m[2] }] : [];
  });
  const message = lines.filter((line) => !line.startsWith("- ")).join("\n").replace(/^Error:\s*/, "");
  return { message: sources.length ? "没搜成，不代表没有结果" : message, sources };
}

/** 来源明确说了没有。别的认不出的输出（报错、旧会话）不能算「没搜到」。 */
export const foundNothing = (output: string): boolean => output.startsWith("No results");

/** 一句话的结果：`8 条 · Exa`、`没搜到`；认不出的给原文第一行。 */
export function searchResult(output: string): string {
  const { hits, source } = parseWebSearch(output.split("\n"));
  if (hits.length) return `${hits.length} 条${source ? ` · ${source}` : ""}`;
  return foundNothing(output) ? "没搜到" : (output.trim().split("\n")[0] ?? "");
}
