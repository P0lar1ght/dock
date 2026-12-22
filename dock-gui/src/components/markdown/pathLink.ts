// 回复里行内代码写的文件路径（`src/app.ts:42`）点了在文件面板里打开。
// 只认像路径的：带 `/` 且末段有扩展名，或不带 `/` 但扩展名是常见文件类型（`store.ts`、`README.md`），
// 免得 `self.db`、`console.log` 这种也变成链接。会话目录里的换成相对路径；
// 绝对路径 / `~/` 落在目录外也认，文件面板按绝对路径打开（受信连接能读进程有权限的文件）。

import { createContext } from "react";

export interface PathTarget {
  /** 相对会话目录，或工作区外的绝对路径。 */
  path: string;
  line: number | null;
}

/** 对话流给 Markdown 的「打开文件」：`resolve` 判断这串能不能开（渲染时调），`open` 去开。 */
export interface PathLinker {
  /** 路径属于哪个会话（读文件用）。 */
  threadId: string;
  /** 回复里 `![说明](路径)` 写的路径换成能读的：会话目录里的给相对的，外面的给绝对的。 */
  locate: (path: string) => string | null;
  resolve: (code: string) => PathTarget | null;
  open: (target: PathTarget) => void;
}

export const PathLinkContext = createContext<PathLinker | null>(null);

/** 不带 `/` 时只认这些扩展名。 */
const FILE_EXT = new Set(
  (
    "rs ts tsx js jsx mjs cjs json jsonl md mdx toml yaml yml py go java kt kts swift c h cc cpp hpp cs rb php " +
    "sh zsh bash fish css scss less html htm vue svelte sql txt lock xml ini cfg conf gradle proto graphql " +
    "lua dart ex exs zig r mm plist csv tsv svg png jpg jpeg gif webp pdf ipynb dockerfile " +
    "mp4 m4v mov webm mp3 m4a wav aac ogg flac opus avif"
  ).split(" "),
);
/** 没有扩展名、但一眼是文件的名字。 */
const BARE_FILES = new Set(["Makefile", "Dockerfile", "LICENSE", "Justfile", "Gemfile", "Rakefile", "Procfile"]);

/** 拆出路径和行号；不像路径返回 `null`。 */
export function parsePath(code: string): { path: string; line: number | null } | null {
  const raw = code.trim();
  if (!raw || raw.length > 260 || /\s/.test(raw) || raw.includes("://")) return null;
  if (/[*?<>|"'(){}[\]$`,;=]/.test(raw) || raw.startsWith("-")) return null;
  // `a.ts:42`、`a.ts:42:7`、`a.ts#L42`
  const m = raw.match(/^(.+?)(?::(\d+)(?::\d+)?|#L(\d+)(?:-L?\d+)?)?$/);
  if (!m) return null;
  const path = m[1];
  const line = m[2] ?? m[3];
  const name = path.slice(path.lastIndexOf("/") + 1);
  if (!name || name === "." || name === "..") return null;
  const dot = name.lastIndexOf(".");
  const ext = dot > 0 ? name.slice(dot + 1) : "";
  const hasExt = /^[A-Za-z][A-Za-z0-9]{0,9}$/.test(ext);
  const dotfile = dot === 0 && /^\.[A-Za-z][\w.-]*$/.test(name);
  if (path.includes("/")) {
    if (!(hasExt || dotfile || BARE_FILES.has(name))) return null;
    if (!/[A-Za-z]/.test(path.replace(/\.[^.]*$/, ""))) return null;
  } else if (!((hasExt && FILE_EXT.has(ext.toLowerCase())) || dotfile || BARE_FILES.has(name))) {
    return null;
  }
  return { path, line: line ? Number(line) : null };
}

/** macOS 上 `/var` 与 `/private/var` 是同一处。只用来比较。 */
function norm(p: string): string {
  const s = p.replace(/\/+$/, "");
  return s.startsWith("/private/") ? s.slice("/private".length) : s;
}

/**
 * 换成文件面板认的路径：相对路径去掉 `./`；绝对路径 / `~/` 在 `cwd` 下面就收成相对的，
 * 否则原样留着（工作区外，按绝对路径打开）。
 */
export function relativeTo(path: string, cwd: string): string | null {
  let p = path;
  if (p.startsWith("~/")) {
    // 主目录从会话目录推（远程 Dock 的主目录不是本机的）。
    const home = cwd.match(/^(\/Users\/[^/]+|\/home\/[^/]+|\/root)(?=\/|$)/)?.[1];
    if (!home) return null;
    p = home + p.slice(1);
  }
  if (p.startsWith("/")) {
    if (p.split("/").some((part) => part === "..")) return null;
    const root = norm(cwd);
    const abs = norm(p);
    if (abs === root || abs.startsWith(`${root}/`)) {
      p = abs.slice(root.length).replace(/^\//, "");
    } else {
      return p;
    }
  }
  p = p.replace(/^(\.\/)+/, "");
  if (!p || p.split("/").some((part) => part === "..")) return null;
  return p;
}

/** 去掉 `.` / `..`；相对路径翻出头了回 `null`。 */
function collapse(path: string): string | null {
  const abs = path.startsWith("/");
  const out: string[] = [];
  for (const part of path.split("/")) {
    if (!part || part === ".") continue;
    if (part !== "..") out.push(part);
    else if (out.length) out.pop();
    else if (!abs) return null;
  }
  return (abs ? "/" : "") + out.join("/");
}

/**
 * 回复里的媒体路径换成 `fs/read` 认的：在 `cwd` 里的给相对路径，外面的给绝对路径。
 * 和 {@link relativeTo} 不同：`..` 照样算（文档里引 `../assets/a.png` 很常见），`base` 是
 * 相对路径从哪算起（看一份文档时是它所在的目录）。
 */
export function locatePath(path: string, cwd: string | null, base = ""): string | null {
  if (path.startsWith("~/") && !cwd) return null;
  if (path.startsWith("~/")) return relativeTo(collapse(path.slice(2)) === null ? "" : `~/${collapse(path.slice(2))}`, cwd!);
  if (path.startsWith("/")) return cwd ? relativeTo(collapse(path)!, cwd) : collapse(path);
  if (base.startsWith("/")) return locatePath(`${base}/${path}`, cwd);
  const inside = collapse(`${base}/${path}`.replace(/^\/+/, ""));
  if (inside !== null) return inside || null;
  return cwd ? collapse(`${cwd}/${base}/${path}`) : null;
}
