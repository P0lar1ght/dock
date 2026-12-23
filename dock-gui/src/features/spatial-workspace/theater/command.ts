// 动画：一条 shell 命令里做了哪几件事（看、改、跑、提交……）。按命令名认，认不出的算「跑」。
// 纯函数，不执行也不联网。测试在 dock-gui/test/theater.test.ts。

export type ShellCls = "look" | "edit" | "run" | "branch" | "commit" | "send" | "web" | "desk" | "wait";

const LOOK = /^(rg|grep|egrep|find|fd|ls|tree|cat|bat|sed|head|tail|wc|nl|awk|stat|du|df|jq|file|diff|less|which|pwd|ps|lsof|strings|xxd|sort|uniq|cut|test|\[|date|uname|env|printenv|id|whoami|sqlite3|ag|realpath|readlink|basename|dirname|shasum|md5)$/;
const EDIT = /^(tee|cp|mv|mkdir|rm|touch|patch|apply_patch|chmod|ln|rsync|unzip|tar|zip|rmdir)$/;
/** 只是铺垫，不算一件事。 */
const SKIP = /^(cd|export|set|source|\.|echo|printf|true|false|:|unset|then|fi|do|done|else|if|for|while|local|trap|wait|read|break|continue|esac|case|exit|return|shopt|ulimit|umask|\}|\{|\))$/;
/** 写在前面的 `FOO=1`、`sudo`、`timeout 5`。 */
const ASSIGN = /^([A-Za-z_]\w*=("[^"]*"|'[^']*'|\$\([^)]*\)|\S*)\s*)+/;
const WRAP = /^(sudo|time|env|nohup|command|exec|timeout\s+\S+|gtimeout\s+\S+)\s+/;

/** 一小段命令是哪一类；铺垫（`cd`、`echo`）是 `null`。 */
export function classify(segment: string): ShellCls | null {
  const s = segment.trim().replace(/^[({]\s*/, "").replace(ASSIGN, "").replace(WRAP, "").replace(/^(if|then|do|else|while|!)\s+/, "");
  if (!s || s.startsWith("#")) return null;
  const word = (s.split(/[\s(|<>&]+/)[0].split("/").pop() ?? "").replace(/["']/g, "");
  if (SKIP.test(word)) return /^(echo|printf)/.test(word) && />\s*\S+\.\w+/.test(s) ? "edit" : null;
  if (word === "git") {
    if (/\b(commit|stash|tag)\b/.test(s)) return "commit";
    if (/\bpush\b/.test(s)) return "send";
    if (/\b(checkout -b|switch -c|branch \w|worktree|merge|rebase|checkout|switch|reset|cherry-pick|restore|pull|fetch|clone)\b/.test(s)) return "branch";
    return /\b(add|rm|mv)\b/.test(s) ? "commit" : "look";
  }
  if (word === "gh") return /pr (create|merge|edit|comment|ready)|issue (create|comment|close)|release create/.test(s) ? "send" : "look";
  if (/^(sed|perl)$/.test(word) && /\s-i/.test(s)) return "edit";
  if (word === "cat" && /^cat\s*(<<|>)/.test(s)) return "edit";
  if (LOOK.test(word)) return "look";
  if (EDIT.test(word)) return "edit";
  if (/^(curl|wget|http|ping|dig|nslookup|nc|telnet|ssh|scp|sftp)$/.test(word)) return "web";
  if (word === "sleep") return "wait";
  if (/^(cua-driver|osascript|open|screencapture)$/.test(word)) return "desk";
  return "run";
}

export interface Segment {
  cls: ShellCls;
  text: string;
}

/** 一条命令拆成几件事（连着的同一类并成一件）；heredoc 的正文单独拿出来。 */
export function parseCommand(command: string): { segments: Segment[]; docs: string[] } {
  const docs: string[] = [];
  const flat = command
    .replace(/<<-?\s*(['"]?)(\w+)\1([^\n]*)\n([\s\S]*?)\n\s*\2\b/g, (_, _quote, _tag, rest: string, body: string) => {
      docs.push(body);
      return `<<DOC ${rest}`;
    })
    .replace(/\\\n/g, " ")
    // 引号里的 `;`、`&&` 不是分隔。
    .replace(/"(?:[^"\\]|\\.)*"|'[^']*'/g, (q) => q.replace(/[;&|\n]/g, " "));
  const writes = /\.write\(|write_text|writeFile/.test(docs.join("\n"));
  const segments: Segment[] = [];
  for (const part of flat.split(/&&|\|\||;|\n/)) {
    let cls = classify(part);
    if (!cls) continue;
    // 用一段脚本改文件。
    if (cls === "run" && writes && /^\s*(python3?|node|ruby|perl)\b/.test(part) && part.includes("<<DOC")) cls = "edit";
    const last = segments[segments.length - 1];
    if (last?.cls === cls) last.text += `\n${part.trim()}`;
    else segments.push({ cls, text: part.trim() });
  }
  return { segments, docs };
}
