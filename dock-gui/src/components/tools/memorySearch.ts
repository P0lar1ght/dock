// memory_search 的输出（dock-memory `format_search_results`）：
// 「Found N memory result(s):」+ 每条
//   ### Result i (score: x, source: s)
//   **File:** p (lines a-b)
//   **Meta:** 负向 · 已推翻 · 锚点 `…` · 已被替代   ← 可选，笔记 frontmatter 有标注才有
//   ```
//   摘录（笔记里自己也可能有 ``` 代码块）
//   ```

export interface MemoryHit {
  score: number;
  source: string;
  path: string;
  start: number;
  end: number;
  /** 类型 / 状态标签：负向、认领、已确认、已推翻、已被替代。 */
  labels: string[];
  anchor: string | null;
  text: string;
}

const HEAD = /^\(score: ([\d.]+), source: ([^)]*)\)\n\*\*File:\*\* (.+?) \(lines (\d+)-(\d+)\)\n(?:\*\*Meta:\*\* (.*)\n)?```\n([\s\S]*)\n```\s*$/;

/** 按「### Result」切段再逐段认；认不出的段丢掉（调用方看条数为 0 就退回原文）。 */
export function parseMemoryHits(out: string): MemoryHit[] {
  return out
    .split(/\n### Result \d+ /)
    .slice(1)
    .flatMap((section) => {
      const m = section.match(HEAD);
      if (!m) return [];
      const parts = (m[6] ?? "").split(" · ").filter(Boolean);
      const anchor = parts.find((p) => p.startsWith("锚点 "));
      return [
        {
          score: Number(m[1]),
          source: m[2],
          path: m[3],
          start: Number(m[4]),
          end: Number(m[5]),
          labels: parts.filter((p) => p !== anchor),
          anchor: anchor ? anchor.slice(3).replace(/^`|`$/g, "") : null,
          text: m[7],
        },
      ];
    });
}

/** 标签配色（和记忆页笔记抽屉一致）：负向红、认领琥珀、已确认绿，别的（已推翻、已被替代）灰。 */
export function memoryLabelTone(label: string): "red" | "amber" | "green" | "gray" {
  return label === "负向" ? "red" : label === "认领" ? "amber" : label === "已确认" ? "green" : "gray";
}
