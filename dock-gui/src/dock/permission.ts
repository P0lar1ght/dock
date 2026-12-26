// 权限请求的 `summary`（Dock spine 的 permission_summary）：首行是要放行的东西，
// 命令工具（bash / monitor）是 `$ 完整命令`；有 `description` 时另起一行。

/** 拆成首行（要放行的东西）和说明（命令工具的 `description`，可能没有）。 */
export function permissionParts(summary: string): { main: string; note: string } {
  const [main = "", ...rest] = summary.split("\n");
  return { main, note: rest.join(" ").trim() };
}

export interface TrustPrompt {
  title: string;
  /** 逐行：`act` 是它要做的一件事（起什么命令、连哪里），写全、不截。 */
  lines: { text: string; act: boolean }[];
}

/**
 * 项目自带的东西（配置、hooks、插件）第一次用之前的确认，不是某次工具调用。
 * 它要跑什么、连哪里必须看得全，也没有「始终允许」——点一次头就记住了。
 * 写法见 dock-spine 的 `host/project_trust.rs`、`host/hooks_bridge`、`dynamic_runner/persist.rs`。
 */
export function trustPrompt(tool: string, summary: string): TrustPrompt | null {
  const [head = "", ...rest] = summary.split("\n");
  const title = tool.startsWith("project ")
    ? "要用这个项目自带的配置吗？"
    : tool.startsWith("hooks ")
      ? "要运行这个项目自带的 hooks 吗？"
      : tool.startsWith("cordis_plugin ") && head.startsWith("加载项目自带的插件")
        ? "要加载这个项目自带的插件吗？"
        : null;
  if (!title) return null;
  const hooks = tool.startsWith("hooks ");
  const lines = [head, ...rest].filter(Boolean).map((line, i) => {
    if (line.startsWith("- ")) return { text: line.slice(2), act: true };
    // hooks 那份：第一行说是哪个文件，第二行是引子，后面每行一条命令。
    return { text: line, act: hooks && i > 1 };
  });
  return { title, lines };
}
