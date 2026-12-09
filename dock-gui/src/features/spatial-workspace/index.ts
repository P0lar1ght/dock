// Spatial Workspace：窗口右上角的模式开关多一项，点了把整个窗口换成一张 Excalidraw 风格的画布——
// 会话是手绘卡片（标着 `@本机:s1`），点开是 1D 聊天。经典界面照旧挂着。
// 只在这里往宿主登记，宿主不 import 本目录。

import { Shapes } from "lucide-react";
import { deferred } from "../deferred";
import { registerWorkspaceMode, type WorkspaceModeProps } from "../registry";

// 画布连同 React Flow、roughjs、手写字体按需加载：启动路径上不带，第一次切过去才取。
const mode = deferred<WorkspaceModeProps>(() => import("./SpatialWorkspace").then((m) => m.SpatialWorkspace));

registerWorkspaceMode({ id: "spatial", label: "Spatial Workspace", short: "Spatial", icon: Shapes, Mode: mode.Viewer });
