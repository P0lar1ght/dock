// 给一个会话的对话流造「打开文件」：路径按会话目录换算，点了交给 App 开文件面板。

import { useMemo } from "react";
import { useDockStore } from "../../dock/store";
import { locatePath, parsePath, relativeTo, type PathLinker } from "./pathLink";

/**
 * `threadId` 为空（或不是名册里的会话）时路径不变成链接。
 * `docDir`：看的是一份文档（文件面板预览 Markdown），图的相对路径从它所在的目录算，行内代码不变链接。
 */
export function usePathLinker(threadId: string | null, docDir?: string): PathLinker | null {
  const store = useDockStore();
  return useMemo(
    () =>
      threadId
        ? {
            threadId,
            locate: (path) => locatePath(path, store.sessionCwd(threadId), docDir),
            resolve: (code) => {
              if (docDir !== undefined) return null;
              const cwd = store.sessionCwd(threadId);
              const parsed = cwd ? parsePath(code) : null;
              const path = parsed && cwd ? relativeTo(parsed.path, cwd) : null;
              return path ? { path, line: parsed!.line } : null;
            },
            open: (target) => store.openFile(threadId, target),
          }
        : null,
    [threadId, docDir],
  );
}
