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
