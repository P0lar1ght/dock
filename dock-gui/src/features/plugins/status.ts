// 插件状态项的数据（`status/list`）。摆在哪见 place.ts。

import { useEffect, useState } from "react";
import type { StatusItem } from "dock-core";
import type { DockClient } from "../../dock/client";
import { onPluginPush, statusList } from "./api";

const NONE: StatusItem[] = [];

/**
 * 一个会话看到的状态项：拉一次，`status/changed` 时重拉。`null` = 没有会话（只看共用的）。
 * `client` 不给 = 前台那台。换会话后、新的到之前先空着，不拿上一个会话的顶。
 */
export function useStatusItems(threadId: string | null, client?: DockClient): StatusItem[] {
  const [got, setGot] = useState<{ threadId: string | null; items: StatusItem[] }>({ threadId, items: NONE });
  useEffect(() => {
    let alive = true;
    const load = () =>
      statusList(threadId, client).then(
        (items) => alive && setGot({ threadId, items }),
        () => alive && setGot({ threadId, items: NONE }),
      );
    void load();
    const off = onPluginPush((p) => p.kind === "status" && void load(), client);
    return () => {
      alive = false;
      off();
    };
  }, [threadId, client]);
  return got.threadId === threadId ? got.items : NONE;
}
