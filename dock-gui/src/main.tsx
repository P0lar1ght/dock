import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { ChatWindow } from "./components/ChatWindow";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { PanelWindow } from "./components/PanelWindow";
import type { SidePanel } from "./components/ToolPanel";
import { panelFor, windowRouteFor } from "./features/registry";
import "./styles.css";
// 深色主题下组件里手写色值的换法（scripts/dark-colors.mjs 扫 src/ 生成）。
import "virtual:dark-colors.css";
import "./features";
import { bootGateways } from "./dock/gateways";
import { applyAppearance } from "./dock/prefs";

// 功能登记的独立窗口（registry 的 WindowRoute，如 CUA 画中画）先认领。浮窗要在套外观之前标上，
// 原生玻璃材质才不会套到透明窗上。
const route = windowRouteFor(new URLSearchParams(location.search));
if (route?.overlay) document.documentElement.dataset.overlay = "";

// 主题、强调色、界面字号（设置 › 外观）：第一帧之前就套上。
applyAppearance();
// 每台网关一份连接。要等 store 模块求值完再建，否则 DockStore 还没初始化。
bootGateways();

// `index.html?session=<id>` = 从工作台拖出来的独立聊天窗，只画那一个会话；
// 再带 `panel=<种类>` = 拖出来的独立面板窗。插件面板（`panel=plugin:<id>`）不属于会话，不带 session。
const query = new URLSearchParams(location.search);
const detached = query.get("session");
const panel = query.get("panel") as SidePanel | null;

/** 功能登记的面板（插件面板）：独立窗不需要会话。 */
const isFeaturePanel = (kind: string) => !!panelFor(kind);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    {/* 整窗兜底：哪块漏了自己的边界，抛错也不至于整窗白屏。 */}
    <ErrorBoundary label="界面" variant="page">
      {route ? (
        <route.Window query={query} />
      ) : panel && (detached || isFeaturePanel(panel)) ? (
        <PanelWindow kind={panel} sessionId={detached} />
      ) : detached ? (
        <ChatWindow sessionId={detached} />
      ) : (
        <App />
      )}
    </ErrorBoundary>
  </StrictMode>,
);
