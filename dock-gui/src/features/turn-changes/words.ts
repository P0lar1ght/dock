// 改动卡上的几句话：文件是怎么改的、git 换掉了多少文件。两套画法（经典、1D 舞台）共用。

import type { TurnChanges, TurnFileChange, TurnGitMove } from "dock-core";

/** 不是编辑工具改的，说一声是怎么改的；编辑工具改过的（和旧版 Dock 没说的）是空的。 */
export function viaText(file: TurnFileChange): string {
  if (file.unsure) return "可能是别的会话改的";
  if (!file.calls.length || file.calls.some((c) => c.via === "edit")) return "";
  if (file.calls.some((c) => c.via === "background")) return "后台任务改的";
  return file.calls.every((c) => c.toolName === "bash") ? "命令改的" : `${file.calls[0].toolName.replace(/^mcp_/, "").replace(/__/, " · ")} 改的`;
}

const OPS: Record<string, string> = { checkout: "切换分支", pull: "拉取", merge: "合并", rebase: "变基", reset: "重置" };
/** 整个仓库来了、没了。 */
const REPOS: Record<string, string> = { clone: "克隆了", worktree: "新建了工作树", add: "挪进来一个仓库", remove: "删掉了整个仓库" };

export function gitMoveText({ op, files, dir }: TurnGitMove): string {
  const where = dir ? ` ${dir}` : "";
  if (REPOS[op]) return `${REPOS[op]}${where}（${files} 个文件）`;
  return `git ${OPS[op] ?? op}，换了 ${files} 个文件${dir ? `（在 ${dir}）` : ""}`;
}

/** 卡的标题。一个文件都没改、只有 git 换了一批的，不说「改了 0 个」。 */
export function changesTitle(changes: TurnChanges, verb: string): string {
  const n = changes.files.length;
  return n > 0 ? `${verb} ${n} 个文件` : "整批换了文件";
}
