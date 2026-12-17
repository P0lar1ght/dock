// CUA 悬浮画中画：agent 用 cua-driver 操作桌面时，屏幕一角浮出它正在操作的窗口的实时画面。
// 只在这里往宿主登记，宿主不 import 本目录。
// - 独立窗口 `index.html?session=<id>&pip=desktop`（窗口由 src-tauri/src/cua_pip.rs 建）。
// - 主窗口后台：看哪个会话开始调 cua-driver，就把画中画开给它。

import { createElement } from "react";
import { registerAppWatcher, registerWindowRoute } from "../registry";
import { CuaPip } from "./CuaPip";
import { watchCuaPip } from "./watch";

registerWindowRoute({
  match: (q) => q.get("pip") === "desktop" && !!q.get("session"),
  Window: ({ query }) => createElement(CuaPip, { sessionId: query.get("session")! }),
  overlay: true,
});
registerAppWatcher(watchCuaPip);
