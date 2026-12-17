// 记忆笔记相关工具输出的解析（Dock 侧格式见 dock-spine tools/memory）。
//
// memory_get：「**File:** …\n**Lines:** …\n\n」+ 带 `N→` 行号的正文；笔记记了来源会话时末尾多一段
//   \n\n**Sessions:** 这篇笔记出自下面的会话（第一个是最初的）。……
//   - `<会话写法>` → <日志路径>
//   - `<会话写法>` → 找不到日志（……）
// 写文件 / 改文件写的是记忆笔记时，结果后面可能接 frontmatter 的说明：
//   \n\n记忆笔记写进去了，但 frontmatter 有问题，改了再写一次：\n- …
//   \n\n记忆笔记的建议（可以不改）：\n- …

export interface MemorySource {
  /** 会话的写法：`<会话 id>` 或 `<会话 id>/subagents/<agent id>`。 */
  ref: string;
  /** 会话 id（子代理的写法取它所在的会话）。 */
  sessionId: string;
  agentId: string | null;
  /** 日志找得到（会话还在）。 */
  exists: boolean;
}

export interface MemoryGetOutput {
  /** 去掉 `**Sessions:**` 段之后的部分（交给原来的读文件视图）。 */
  body: string;
  sources: MemorySource[];
}

const SESSIONS_AT = "\n\n**Sessions:** ";

export function splitMemoryGet(out: string): MemoryGetOutput {
  const at = out.lastIndexOf(SESSIONS_AT);
  if (at < 0) return { body: out, sources: [] };
  const sources = out
    .slice(at + SESSIONS_AT.length)
    .split("\n")
    .map((line) => line.match(/^- `([^`]+)` → (.*)$/))
    .filter((m): m is RegExpMatchArray => !!m)
    .map((m) => {
      const parts = m[1].split("/");
      return {
        ref: m[1],
        sessionId: parts[0],
        agentId: parts[1] === "subagents" && parts[2] ? parts[2] : null,
        exists: !m[2].startsWith("找不到"),
      };
    });
  return { body: out.slice(0, at), sources };
}

/** `N→` 行号去掉，还原笔记原文（只读了一截时就是那一截）。 */
export function unnumbered(body: string): string {
  return body
    .split("\n")
    .map((row) => row.replace(/^\d+→/, ""))
    .join("\n");
}

export interface MemoryWriteFeedback {
  /** frontmatter 写错了（模型要改了再写）。 */
  problems: string[];
  /** 只是建议（可以不改）。 */
  hints: string[];
}

const PROBLEMS = "记忆笔记写进去了，但 frontmatter 有问题，改了再写一次：";
const HINTS = "记忆笔记的建议（可以不改）：";

/** 写记忆笔记的结果里 Dock 接上的 frontmatter 说明；没有就是两个空数组。 */
export function memoryWriteFeedback(out: string): MemoryWriteFeedback {
  const items = (head: string) => {
    const at = out.indexOf(head);
    if (at < 0) return [];
    const rest = out.slice(at + head.length).split("\n\n")[0];
    return rest
      .split("\n")
      .map((l) => l.match(/^- (.+)$/)?.[1])
      .filter((l): l is string => !!l);
  };
  return { problems: items(PROBLEMS), hints: items(HINTS) };
}
