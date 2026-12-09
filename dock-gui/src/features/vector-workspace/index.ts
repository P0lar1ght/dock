// 矢量工作台：侧栏品牌行多一个开关，点了把「会话列 + 右栏」换成一张画布——
// 每台 Dock 一个主机框，开着 / 在跑 / 在等你的会话是框里的卡片。经典界面照旧挂着。
// 只在这里往宿主登记，宿主不 import 本目录。

import { Waypoints } from "lucide-react";
import { deferred } from "../deferred";
import { registerWorkspaceMode, type WorkspaceModeProps } from "../registry";

// 画布连同 React Flow、roughjs 按需加载：启动路径上不带，第一次切过去才取。
const mode = deferred<WorkspaceModeProps>(() => import("./VectorWorkspace").then((m) => m.VectorWorkspace));

registerWorkspaceMode({ id: "vector", label: "矢量工作台", icon: Waypoints, Mode: mode.Viewer });
