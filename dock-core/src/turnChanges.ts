// 一个线程每轮改了哪些文件（`turn/changes/list` / `turn/changes/updated`，能力 `turnChanges`）。
// 编辑工具改的、命令和别的工具跑的时候盘上变了的都在里面，每个文件写明是哪几次调用改的。
// 纯函数、不可变更新。

import type { DockEvent, TurnChanges, TurnFileChange, TurnGitMove } from './events.ts';
import { parseTurnChanges } from './events.ts';

export interface TurnChangesState {
  /** 按 `turnId`（同 `item/user_message` 的 `turnId`）。 */
  byTurn: Record<string, TurnChanges>;
}

export const EMPTY_TURN_CHANGES: TurnChangesState = { byTurn: {} };

/** `turn/changes/list` 的结果铺底（整份换掉：撤回过的轮次不在里面了）。 */
export function seedTurnChanges(turns: readonly Record<string, unknown>[]): TurnChangesState {
  const byTurn: Record<string, TurnChanges> = {};
  for (const raw of turns) {
    const changes = parseTurnChanges(raw);
    if (changes) byTurn[changes.turnId] = changes;
  }
  return { byTurn };
}

/** 实时推送。别的事件原样返回。 */
export function reduceTurnChanges(state: TurnChangesState, event: DockEvent): TurnChangesState {
  if (event.method !== 'turn/changes/updated') return state;
  return { byTurn: { ...state.byTurn, [event.changes.turnId]: event.changes } };
}

/** 这一轮有没有要给人看的改动（全改回原样的不算；只有 git 换了一批的也要说）。 */
export function turnChangesOf(state: TurnChangesState, turnId: string): TurnChanges | null {
  const changes = state.byTurn[turnId];
  return changes && (changes.files.length > 0 || changes.git.length > 0) ? changes : null;
}

/** 一次调用（或一个子代理）改了哪些文件；行数只算它自己那几笔。 */
export interface CallChanges {
  files: { file: TurnFileChange; added: number; removed: number }[];
  added: number;
  removed: number;
  git: TurnGitMove[];
}

/** 主对话里 `itemId` 那次调用改了什么；什么都没改是 `null`。 */
export function changesOfCall(state: TurnChangesState, itemId: string): CallChanges | null {
  return pick(state, (c) => c.itemId === itemId && !c.agentId, (g) => g.itemId === itemId);
}

/** 子代理 `agentId` 前前后后改了什么。 */
export function changesOfAgent(state: TurnChangesState, agentId: string): CallChanges | null {
  return pick(state, (c) => c.agentId === agentId, () => false);
}

function pick(
  state: TurnChangesState,
  mine: (call: TurnFileChange['calls'][number]) => boolean,
  moved: (git: TurnGitMove) => boolean,
): CallChanges | null {
  const out: CallChanges = { files: [], added: 0, removed: 0, git: [] };
  for (const turn of Object.values(state.byTurn)) {
    out.git.push(...turn.git.filter(moved));
    for (const file of turn.files) {
      const calls = file.calls.filter(mine);
      if (calls.length === 0) continue;
      const added = calls.reduce((n, c) => n + c.added, 0);
      const removed = calls.reduce((n, c) => n + c.removed, 0);
      out.files.push({ file, added, removed });
      out.added += added;
      out.removed += removed;
    }
  }
  return out.files.length > 0 || out.git.length > 0 ? out : null;
}
