// 自带插件 `diagnostics` 塞进对话的那条提醒（改完代码多出来的错误）。写法见
// dock-spine 的 `dynamic_runner/builtin/diagnostics/source.rhai`；认不出来就按普通提醒画。

export interface CodeCheck {
  /** 一共多出几个；列出来的可能更少。 */
  total: number;
  /** 收尾前那次：错在别的文件里，把这一轮拦下来接着改。 */
  closing: boolean;
  problems: { path: string; line: number; message: string }[];
}

export function parseCodeCheck(text: string): CodeCheck | null {
  const [head, summary, ...rest] = text
    .replace(/^\s*<system-reminder>\s*/, "")
    .replace(/\s*<\/system-reminder>\s*$/, "")
    .split("\n");
  const total = Number(summary?.match(/多出 (\d+) 个错误/)?.[1]);
  if (head !== "# 代码检查" || !total) return null;
  const problems = rest.flatMap((line) => {
    const m = line.match(/^(.+?):(\d+) (.+)$/);
    return m ? [{ path: m[1], line: Number(m[2]), message: m[3] }] : [];
  });
  return problems.length ? { total, closing: summary.startsWith("收尾前"), problems } : null;
}
