// 插件目录里的源码：按绝对路径走 fs/read、fs/write。不绑会话。
// 受信连接能读、改进程自己打得开的文件。配对来的网页不行。
// .dock 在 gitignore 里，fs/list 列不出来，所以按已知文件名直接读。

import { dock } from "../../dock/client";
import { canEditFiles, isConflict, saveFileAt, type SavedFile } from "../../dock/fsEdit";

export interface PluginFile {
  name: string;
  /** 绝对路径。 */
  path: string;
  text: string;
  modifiedMs?: number;
  truncated: boolean;
  binary: boolean;
}

export interface PluginWorkspace {
  files: PluginFile[];
}

interface FileView {
  path: string;
  size: number;
  modifiedMs?: number;
  kind: "text" | "image" | "binary";
  text?: string;
  truncated?: boolean;
}

const KNOWN = ["source.rhai", "plugin.toml", "panel.html", "README.md"];

function joinAbs(dir: string, name: string): string {
  return `${dir.replace(/[\\/]+$/, "")}/${name}`;
}

async function readOne(path: string): Promise<FileView | null> {
  try {
    return await dock.call<FileView>("fs/read", { path });
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    if (msg.includes("没有这个路径") || msg.includes("不是文件") || msg.includes("No such file")) return null;
    throw e;
  }
}

function webNames(source: string): string[] {
  const out: string[] = [];
  for (const m of source.matchAll(/web:\s*"([^"]+)"/g)) {
    const name = m[1];
    if (!name || name.includes("..") || name.startsWith("/") || name.includes("\\")) continue;
    if (!out.includes(name)) out.push(name);
  }
  return out;
}

/** 按绝对路径读插件目录里能看到的文本。文件不存在就跳过；没权限的错往上抛。 */
export async function loadPluginFiles(pluginPath: string): Promise<PluginWorkspace> {
  const names = [...KNOWN];
  const files: PluginFile[] = [];
  for (const name of names) {
    const view = await readOne(joinAbs(pluginPath, name));
    if (!view) continue;
    const file = toFile(name, view);
    files.push(file);
    if (name === "source.rhai" && file.text) {
      for (const extra of webNames(file.text)) {
        if (names.includes(extra)) continue;
        names.push(extra);
      }
    }
  }
  return { files };
}

function toFile(name: string, view: FileView): PluginFile {
  const binary = view.kind !== "text";
  return {
    name,
    path: view.path,
    text: binary ? "" : (view.text ?? ""),
    modifiedMs: view.modifiedMs,
    truncated: !!view.truncated,
    binary,
  };
}

export function canSavePluginFiles(): boolean {
  return canEditFiles();
}

export function savePluginFile(path: string, text: string, baseModifiedMs?: number): Promise<SavedFile> {
  return saveFileAt(path, text, baseModifiedMs);
}

export { isConflict };

/** 源码里 `host.on("…")` 的字面量，和 plugin.toml 的 `[permissions] http`。说明用，不是安全边界。 */
export function declaredGrants(files: PluginFile[]): { hooks: string[]; http: string[] } {
  const source = files.find((f) => f.name === "source.rhai")?.text ?? "";
  const toml = files.find((f) => f.name === "plugin.toml")?.text ?? "";
  const hooks: string[] = [];
  for (const m of source.matchAll(/host\.on\(\s*"([^"]+)"/g)) {
    if (m[1] && !hooks.includes(m[1])) hooks.push(m[1]);
  }
  const http: string[] = [];
  const block = toml.match(/\[permissions\][\s\S]*?(?=\n\[|$)/);
  const body = block?.[0] ?? "";
  const list = body.match(/http\s*=\s*\[([^\]]*)\]/);
  if (list) {
    for (const m of list[1].matchAll(/"([^"]+)"/g)) {
      if (m[1] && !http.includes(m[1])) http.push(m[1]);
    }
  }
  return { hooks, http };
}
