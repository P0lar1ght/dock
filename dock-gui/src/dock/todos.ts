// `todo_write` 的结果 → 整张清单（参数可能只写了改动的那几条，完整的在输出里）。纯函数。

export type TodoStatus = "pending" | "in_progress" | "completed" | "cancelled" | "awaiting_user";

/** todo_write 输出里的「- [状态] id: 内容」行；后面给模型的提示不要。 */
export function todoItems(output: string): { status: TodoStatus; text: string }[] {
  return output
    .split("\n")
    .map((l) => l.match(/^- \[(\w+)\] [^:]+: (.*)$/))
    .filter((m): m is RegExpMatchArray => !!m)
    .map((m) => ({ status: m[1] as TodoStatus, text: m[2] }));
}

/** 整份都关了（做完 / 取消）：收成一句「4/4 做完」；还有没关的回 null。 */
export function finishedLabel(items: readonly { status: TodoStatus }[]): string | null {
  const done = items.filter((t) => t.status === "completed").length;
  const dropped = items.filter((t) => t.status === "cancelled").length;
  if (!items.length || done + dropped < items.length) return null;
  if (!done) return `${dropped} 项都取消了`;
  return `${done}/${items.length} 做完${dropped ? ` · ${dropped} 项取消` : ""}`;
}
