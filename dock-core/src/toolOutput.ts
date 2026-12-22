// 前台命令跑着时的输出：dock.1 推送 `item/tool_output_delta`（能力 `toolOutputStream`）。
//
// - 只推不记：同一个 `toolCallId` 按 `chunk`（从 0 起）接起来，给人看它跑到哪了；
// - 随后的 `item/tool_completed` 才是结果，和这里拼出来的不保证逐字相同（最后一小段不推）；
// - 中途接入、或者命令刷屏时网关丢掉了一段（`skipped`），前面的就不接了：只留断点之后的，标上 `gap`。

import type { DockEvent } from './events.ts';

export type ToolOutputDelta = Extract<DockEvent, { method: 'item/tool_output_delta' }>;

/** 界面上最多留这么多字符：只看它跑到哪，不是完整日志。 */
export const TOOL_OUTPUT_LIMIT = 64 * 1024;

export interface ToolOutputStream {
  threadId: string;
  toolCallId: string;
  toolName: string;
  /** 留着的输出（原样，带 ANSI 转义）。 */
  text: string;
  /** 下一段该是第几段。 */
  next: number;
  /** `text` 前面还有没显示的（漏了段、被丢掉、或者超过了上限）。 */
  gap: boolean;
}

/** 收一段。重复的旧段忽略；断开了就从断点之后重新开始。 */
export function feedToolOutput(prev: ToolOutputStream | undefined, event: ToolOutputDelta, limit: number = TOOL_OUTPUT_LIMIT): ToolOutputStream {
  const next = prev?.next ?? 0;
  if (prev && event.chunk < next) return prev;
  const broken = event.chunk > next || event.skipped > 0;
  let text = broken ? event.delta : (prev?.text ?? '') + event.delta;
  let gap = broken || (prev?.gap ?? false);
  if (text.length > limit) {
    // 从一行开头起留：截在半行、半个转义序列里都不好看。
    const cut = text.length - limit;
    const line = text.indexOf('\n', cut);
    text = text.slice(line >= 0 && line + 1 < text.length ? line + 1 : cut);
    gap = true;
  }
  return { threadId: event.threadId, toolCallId: event.toolCallId, toolName: event.toolName, text, next: event.chunk + 1, gap };
}
