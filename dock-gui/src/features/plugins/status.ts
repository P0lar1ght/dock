// 插件状态项的数据（`status/list`）。摆在哪见 place.ts。

import { useEffect, useState } from "react";
import type { StatusItem } from "dock-core";
import type { DockClient } from "../../dock/client";
import { onPluginPush, statusList } from "./api";

/** 状态项是全局的（不分会话）：拉一次，`status/changed` 时重拉。`client` 不给 = 前台那台。 */
export function useStatusItems(client?: DockClient): StatusItem[] {
  const [items, setItems] = useState<StatusItem[]>([]);
  useEffect(() => {
    let alive = true;
    const load = () =>
      statusList(client).then(
        (list) => alive && setItems(list),
        () => alive && setItems([]),
      );
    void load();
    const off = onPluginPush((p) => p.kind === "status" && void load(), client);
    return () => {
      alive = false;
      off();
    };
  }, [client]);
  return items;
}
