// 笔记开头的 frontmatter（Dock 记忆的类型 / 状态 / 锚点 / 替代，见 dock-memory record.rs）。
// 拆法照 record.rs 的 split_frontmatter：开头（可以先有 BOM、空行）是 `---` 行、后面还有一行 `---`
// 才算；没收尾的不算，整篇当正文。

export interface Frontmatter {
  /** `---` 之间的原文（YAML），不含围栏。 */
  yaml: string;
  /** 去掉 frontmatter 后的正文。 */
  body: string;
  /** 类型 / 状态的标签：负向、认领、已确认、已推翻（默认值不标）。 */
  labels: string[];
}

export function splitFrontmatter(text: string): Frontmatter | null {
  let offset = 0;
  let opened: number | null = null;
  for (const line of text.split(/(?<=\n)/)) {
    const bare = line.replace(/^\uFEFF/, "").trimEnd();
    if (opened === null) {
      if (bare === "") {
        offset += line.length;
        continue;
      }
      if (bare !== "---") return null;
      opened = offset + line.length;
    } else if (bare === "---") {
      const yaml = text.slice(opened, offset);
      return { yaml, body: text.slice(offset + line.length), labels: labelsOf(yaml) };
    }
    offset += line.length;
  }
  return null;
}

const KIND: Record<string, string> = { negative: "负向", claim: "认领" };
const STATUS: Record<string, string> = { confirmed: "已确认", refuted: "已推翻" };

/** 只认顶层的 `kind:` / `status:` 标量；写错的值不标（Dock 写完会在工具结果里提示）。 */
function labelsOf(yaml: string): string[] {
  const scalar = (key: string) =>
    yaml
      .match(new RegExp(`^${key}:[ \\t]*["']?([A-Za-z]+)["']?[ \\t]*(?:#.*)?$`, "m"))?.[1]
      ?.toLowerCase();
  return [KIND[scalar("kind") ?? ""], STATUS[scalar("status") ?? ""]].filter((l): l is string => !!l);
}

export const labelPill = (label: string): "red" | "orange" | "green" | "gray" =>
  label === "负向" ? "red" : label === "认领" ? "orange" : label === "已确认" ? "green" : "gray";
