// 一轮停着等用户时，等的是哪一次工具调用：那一行写「等你批准」，不再转圈计时。

import type { TurnItem } from "dock-core";

export interface WaitingTool {
  id: string;
  label: string;
}

/**
 * 网关的权限 / 提问请求不带工具调用 id，只能按工具名对：同名的正好一条在跑才认，
 * 认不准（并行跑着几条同名的）就都照常转圈，不乱标。子代理发起的请求不在这一页的工具里。
 */
export function waitingTool(items: readonly TurnItem[]): WaitingTool | null {
  for (const p of items) {
    let name: string;
    let label: string;
    if (p.kind === "permission" && p.decision === null && p.agentId === null) {
      name = p.toolName;
      label = "等你批准";
    } else if (p.kind === "question" && !p.resolved) {
      name = "ask_user_question";
      label = "等你回答";
    } else continue;
    const running = items.filter((i) => i.kind === "tool" && i.status === "running" && i.name === name);
    return running.length === 1 ? { id: running[0].id, label } : null;
  }
  return null;
}
