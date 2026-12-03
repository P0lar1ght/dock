// 派任务到项目（Dock `project_task`）：工具卡下面挂一行，显示开出来的那个项目会话在干嘛，
// 点「打开」切过去。只在这里往宿主登记，宿主不 import 本目录。

import { createElement } from "react";
import { calledTool } from "../../components/toolCall";
import { registerToolCard } from "../registry";
import { parseResult, ProjectTaskChip } from "./ProjectTaskChip";

const TOOL = "project_task";

registerToolCard({
  Attachment: ({ toolName, args, status, output }) => {
    const called = calledTool({ name: toolName, arguments: args });
    if (called.name !== TOOL || status !== "completed") return null;
    const result = parseResult(output ?? "");
    if (!result) return null;
    const title = typeof called.args.title === "string" ? called.args.title : "";
    return createElement(ProjectTaskChip, { ...result, fallbackTitle: title });
  },
  // 派出去的会话是这一轮的产物：轮次结束后不折进过程，回头还点得到。
  isArtifact: (name, args) => calledTool({ name, arguments: args }).name === TOOL,
});
