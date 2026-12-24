// 输入框里敲的「/…」归谁管：桌面端自己的命令、Dock 的扩展命令，还是只有终端才有的。
// 纯函数，测试在 test/commands.test.ts。命令在 features/registry.ts 登记，基本的一套在 features/commands。
import type { CommandTable, SlashCommand } from "../model";

/** 登记的命令里判断归属要用的那部分。 */
export interface OwnCommand {
  name: string;
  aliases?: string[];
}

export type Route<T extends OwnCommand> =
  | { to: "own"; command: T; args: string }
  /** 技能、工作流、插件登记的：整行交给 Dock。 */
  | { to: "extension" }
  /** 只有终端认的命令。 */
  | { to: "terminal"; name: string }
  /** 不是命令，当普通消息发。 */
  | { to: "message" };

/** `/名字 参数`。路径（`/Users/x`）、单独一个「/」不算。 */
export function parseCommand(text: string): { name: string; args: string } | null {
  const m = /^\/([^\s/]+)(?:\s+([\s\S]*))?$/.exec(text.trim());
  return m ? { name: m[1].toLowerCase(), args: (m[2] ?? "").trim() } : null;
}

const named = (command: OwnCommand, name: string) => command.name === name || !!command.aliases?.includes(name);

export function findOwn<T extends OwnCommand>(own: readonly T[], name: string): T | null {
  return own.find((c) => named(c, name)) ?? null;
}

/** 同名时桌面端自己的优先：它知道该开哪个面板，Dock 那份多半是给终端看的一段字。 */
export function routeCommand<T extends OwnCommand>(text: string, own: readonly T[], table: CommandTable): Route<T> {
  const typed = parseCommand(text);
  if (!typed) return { to: "message" };
  const command = findOwn(own, typed.name);
  if (command) return { to: "own", command, args: typed.args };
  if (table.extensions.some((c) => c.name === typed.name || c.aliases.includes(typed.name))) return { to: "extension" };
  if (table.terminal.includes(typed.name)) return { to: "terminal", name: typed.name };
  return { to: "message" };
}

/** 技能的别名，Dock 报上来时说明以「= /正名：」开头。 */
const ALIAS = /^= \/([^\s：]+)：/;

/** Dock 报的 `slash/list` → 扩展命令 + 只归终端的名字。技能的别名并到正名那一行（菜单里不列两遍）。 */
export function splitCommands(listed: readonly (Omit<SlashCommand, "aliases"> & { aliases?: string[] })[]): CommandTable {
  const terminal = new Set<string>();
  const extensions: SlashCommand[] = [];
  const aliases: [name: string, of: string][] = [];
  for (const c of listed) {
    if (c.surface === "embed") continue;
    const of = ALIAS.exec(c.description)?.[1];
    // 子命令提示（`goal pause`）只取命令名。
    if (c.kind === "command") for (const name of [c.name.split(" ")[0], ...(c.aliases ?? [])]) terminal.add(name);
    else if (of && listed.some((o) => o.name === of)) aliases.push([c.name, of]);
    else extensions.push({ ...c, aliases: [...(c.aliases ?? [])] });
  }
  for (const [name, of] of aliases) extensions.find((c) => c.name === of)?.aliases.push(name);
  return { extensions, terminal: [...terminal] };
}

/** 菜单里按敲的字筛：名字开头的在前，名字 / 别名里含着的在后。 */
export function filterCommands<T extends OwnCommand>(commands: readonly T[], query: string): T[] {
  const q = query.toLowerCase();
  const starts = commands.filter((c) => c.name.startsWith(q));
  const rest = commands.filter((c) => !c.name.startsWith(q) && [c.name, ...(c.aliases ?? [])].some((n) => n.includes(q)));
  return [...starts, ...rest];
}
